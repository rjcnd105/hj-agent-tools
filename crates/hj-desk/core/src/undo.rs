//! Undo and redo for one checkout, read from git's own HEAD reflog the way
//! GitKraken does it. The newest entry says what the last change was. An undo
//! or a redo writes an entry marked `undo: ` or `redo: ` in front of the
//! change it reverses, so nothing is kept outside git, the buttons survive a
//! restart, and a commit an agent made can be undone like one the desk made.
//!
//! Only changes git can reverse without losing work are offered: a checkout,
//! a commit that has a parent, and a reset. A moved branch goes back with
//! `git update-ref` naming the commit it must still be on, so an undo that
//! went stale (someone committed since) fails instead of dropping that commit.

use crate::git::git;
use crate::run::Runner;
use anyhow::{Result, bail, ensure};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Offer {
    /// `label` is what the button's tooltip says, such as `Undo commit "Fix login"`.
    Ready { label: String, plan: Box<Plan> },
    /// Why the button is off.
    Not(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Offers {
    pub undo: Offer,
    pub redo: Offer,
}

impl Default for Offers {
    fn default() -> Self {
        Self { undo: Offer::Not("Nothing to undo".into()), redo: Offer::Not("No recent undo to redo".into()) }
    }
}

/// What git can reverse, from the newest change it recorded.
enum Change<'a> {
    Checkout {
        from: &'a str,
        to: &'a str,
    },
    /// HEAD moved from one commit to another: a commit or a reset.
    Moved,
    Other,
}

fn change(message: &str) -> Change<'_> {
    if let Some(moving) = message.strip_prefix("checkout: moving from ")
        && let Some((from, to)) = moving.split_once(" to ")
    {
        return Change::Checkout { from, to };
    }
    let kind = message.split(':').next().unwrap_or_default();
    let reversible = matches!(kind, "commit" | "reset") || (kind.starts_with("commit (") && kind != "commit (initial)");
    if reversible { Change::Moved } else { Change::Other }
}

/// How the change reads on a button: `commit "Fix login"`, `checkout main`.
fn describe(message: &str) -> String {
    match change(message) {
        Change::Checkout { to, .. } => format!("checkout {to}"),
        _ => match message.split_once(": ") {
            Some((kind, rest)) if kind.starts_with("commit") => format!("{kind} \"{rest}\""),
            Some((kind, _)) => kind.to_owned(),
            None => message.to_owned(),
        },
    }
}

/// The exact reflog change shown to the user, not a request to reverse
/// whichever entry happens to be newest when the queue reaches this job.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Plan {
    worktree: PathBuf,
    original: String,
    from: String,
    to: String,
    redo: bool,
}

impl Plan {
    fn checkout(&self) -> Option<&str> {
        match change(&self.original) {
            Change::Checkout { from, to } => Some(if self.redo { to } else { from }),
            _ => None,
        }
    }

    pub fn effect(&self) -> String {
        match self.checkout() {
            Some(name) => format!("Switch to {name}"),
            None => format!("Local HEAD → {} · index and files unchanged", self.to.get(..8).unwrap_or(&self.to)),
        }
    }

    pub fn inverse_matches(&self, offer: &Offer) -> bool {
        let Offer::Ready { plan, .. } = offer else { return false };
        self.worktree == plan.worktree && self.redo != plan.redo && self.original == plan.original && self.from == plan.to && self.to == plan.from
    }

    pub fn apply(&self, runner: &dyn Runner) -> Result<()> {
        let live = offers(runner, &self.worktree)?;
        let active = if self.redo { live.redo } else { live.undo };
        ensure!(matches!(active, Offer::Ready { plan, .. } if *plan == *self), "Git history changed. Review the latest Undo or Redo first.");
        let note = format!("{}: {}", if self.redo { "redo" } else { "undo" }, self.original);
        let git = || git(&self.worktree);
        let cmd = if let Some(name) = self.checkout() {
            // checkout <name> can overwrite a file if the branch disappeared.
            let branch = format!("refs/heads/{name}");
            let tip = runner.run(&git().args(["rev-parse", "--verify", "--quiet", "--end-of-options", &branch]))?;
            let switch = git().env("GIT_REFLOG_ACTION", &note).args(["switch", "--no-guess"]);
            if tip.code == 0 {
                ensure!(tip.stdout.trim_end() == self.to, "{name} moved. Check its latest commit before switching.");
                switch.args(["--", name])
            } else if name == self.to {
                switch.args(["--detach", "--", &self.to])
            } else {
                bail!("Branch {name} is no longer available. Your checkout was not changed.");
            }
        } else {
            git().args(["update-ref", "-m", &note, "HEAD", &self.to, &self.from])
        };
        runner.run_action(&cmd)?.ok()?;
        Ok(())
    }
}

pub fn offers(runner: &dyn Runner, worktree: &Path) -> Result<Offers> {
    if let Some(operation) = crate::git::operation::in_progress(worktree)? {
        let off = Offer::Not(format!("Finish or abort the {} first", operation.name()));
        return Ok(Offers { undo: off.clone(), redo: off });
    }
    let out = runner.run(&git(worktree).args(["--no-optional-locks", "log", "-g", "-n2", "--format=%H%x1f%gs", "HEAD"]))?.ok()?;
    let entries: Vec<(&str, &str)> = out.lines().filter_map(|line| line.split_once('\x1f')).collect();
    let (after, newest, before) = match entries[..] {
        [(after, newest), (before, _), ..] => (after, newest, before),
        // The first entry made the branch, so there is nothing before it to go back to.
        [(_, newest)] => return Ok(Offers { undo: Offer::Not(format!("Cannot undo {}", describe(newest))), ..Offers::default() }),
        [] => return Ok(Offers::default()),
    };
    let plan = |original: &str, redo| {
        Box::new(Plan { worktree: worktree.to_owned(), original: original.to_owned(), from: after.to_owned(), to: before.to_owned(), redo })
    };
    if let Some(undone) = newest.strip_prefix("undo: ") {
        let redo = if matches!(change(undone), Change::Other) {
            Offer::Not("No recent undo to redo".into())
        } else {
            Offer::Ready { label: format!("Redo {}", describe(undone)), plan: plan(undone, true) }
        };
        return Ok(Offers { undo: Offer::Not(format!("The last change undid {}. Redo puts it back.", describe(undone))), redo });
    }
    let original = newest.strip_prefix("redo: ").unwrap_or(newest);
    let undo = match change(original) {
        Change::Moved if before == after => Offer::Not("HEAD did not move. Reflog cannot restore unstaged edits.".into()),
        Change::Other => Offer::Not(format!("Cannot undo {}. Only a checkout, a commit with a parent and a reset can be undone.", describe(original))),
        _ => Offer::Ready { label: format!("Undo {}", describe(original)), plan: plan(original, false) },
    };
    Ok(Offers { undo, redo: Offer::Not("No recent undo to redo".into()) })
}
