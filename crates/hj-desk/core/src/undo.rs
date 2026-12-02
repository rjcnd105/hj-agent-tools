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
use crate::run::{Cmd, Runner};
use anyhow::Result;
use std::path::Path;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Offer {
    /// `label` is what the button's tooltip says, such as `Undo commit "Fix login"`.
    Ready { label: String, cmd: Cmd },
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

/// The command that reverses `message`, which moved HEAD from `before` to
/// `after`, and marks the entry it writes with `mark` (`undo` or `redo`).
fn reverse(worktree: &Path, message: &str, before: &str, after: &str, mark: &str) -> Option<Cmd> {
    let note = format!("{mark}: {message}");
    match change(message) {
        // git names the entry after GIT_REFLOG_ACTION when it is set.
        Change::Checkout { from, to } => {
            let back_to = if mark == "undo" { from } else { to };
            Some(git(worktree).env("GIT_REFLOG_ACTION", note).args(["checkout", back_to]))
        }
        Change::Moved => Some(git(worktree).args(["update-ref", "-m", &note, "HEAD", before, after])),
        Change::Other => None,
    }
}

pub fn offers(runner: &dyn Runner, worktree: &Path) -> Result<Offers> {
    let out = runner.run(&git(worktree).args(["--no-optional-locks", "log", "-g", "-n2", "--format=%H%x1f%gs", "HEAD"]))?.ok()?;
    let entries: Vec<(&str, &str)> = out.lines().filter_map(|line| line.split_once('\x1f')).collect();
    let (after, newest, before) = match entries[..] {
        [(after, newest), (before, _), ..] => (after, newest, before),
        // The first entry made the branch, so there is nothing before it to go back to.
        [(_, newest)] => return Ok(Offers { undo: Offer::Not(format!("Cannot undo {}", describe(newest))), ..Offers::default() }),
        [] => return Ok(Offers::default()),
    };
    if let Some(undone) = newest.strip_prefix("undo: ") {
        let redo = match reverse(worktree, undone, before, after, "redo") {
            Some(cmd) => Offer::Ready { label: format!("Redo {}", describe(undone)), cmd },
            None => Offer::Not("No recent undo to redo".into()),
        };
        return Ok(Offers { undo: Offer::Not(format!("The last change undid {}. Redo puts it back.", describe(undone))), redo });
    }
    let original = newest.strip_prefix("redo: ").unwrap_or(newest);
    let undo = match reverse(worktree, original, before, after, "undo") {
        Some(cmd) => Offer::Ready { label: format!("Undo {}", describe(original)), cmd },
        None => Offer::Not(format!("Cannot undo {}. Only a checkout, a commit with a parent and a reset can be undone.", describe(original))),
    };
    Ok(Offers { undo, redo: Offer::Not("No recent undo to redo".into()) })
}
