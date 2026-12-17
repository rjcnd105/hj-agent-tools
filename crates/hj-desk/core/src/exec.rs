//! Carries out a plan. Steps run in order and stop at the first failure, so a
//! half-finished plan leaves a clear last step that ran.

use crate::action::{AutoWork, AutoWorkLaunch, ForgeOp, StartAgent, Step, TicketOp, ViewOp, WORKTREE, starts_with_commit_prefix};
use crate::auto_work::WorkMode;
use crate::forge::{Forge, PullRequest};
use crate::run::{Cancelled, Cmd, Runner};
use crate::ticket::{TrackerSource, Trackers};
use crate::workitem::WorkItem;
use crate::{diff, git, herdr, packet, review, time};
use anyhow::{Context, Result, anyhow, bail, ensure};
use serde::Deserialize;
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, btree_map::Entry};
use std::{fs, path::Path};

pub struct Services<'a> {
    pub runner: &'a dyn Runner,
    pub tickets: &'a Trackers,
    /// By repository id.
    pub forges: &'a BTreeMap<String, Box<dyn Forge>>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Report {
    /// One line per step that finished, as `describe` words it.
    pub done: Vec<String>,
    /// The step that failed and why. Steps after it did not run.
    pub failed: Option<(String, String)>,
    /// A user stop is not a failed step and must not trigger failure recovery.
    pub cancelled: bool,
    /// Nonfatal problems after a step has already made progress.
    pub warnings: Vec<String>,
    /// Tracker connections written to, even if a later step failed.
    pub written_trackers: BTreeSet<TrackerSource>,
    /// View changes for the desk to apply.
    pub views: Vec<ViewOp>,
    pub created: Vec<PullRequest>,
    /// What the last command printed, for commands whose output is the result.
    pub output: String,
    pub history: Option<Box<crate::undo::Plan>>,
}

impl Report {
    pub fn ok(&self) -> bool {
        !self.cancelled && self.failed.is_none()
    }
}

/// One line that says what a step does, for previews, confirmations and the log.
pub fn describe(step: &Step) -> String {
    match step {
        Step::Run(cmd) | Step::GenerateMessage { cmd, .. } => cmd.display(),
        Step::ApplyHunk(hunk) => format!("{} · {}", hunk.action().1, hunk.path()),
        Step::Index { edit, .. } => edit.describe(),
        Step::History(plan) => plan.effect(),
        Step::FinishOperation { operation, how, .. } => format!("{how:?} {}", operation.kind.name()),
        Step::InWorktree { branch, cmd, .. } => {
            format!("in the worktree of {branch}: {}", cmd.display())
        }
        Step::StartInHerdr(start) => format!("start {} in Herdr for {}", start.agent.name(), start.item.branch),
        Step::GitAgent(work) => format!("start {} in Herdr for git on {}", work.agent.name, work.item.branch),
        Step::StartAuto(work) => format!("start {} Herdr {}", work.launches.len(), if work.launches.len() == 1 { "run" } else { "runs" }),
        Step::Ticket { op, .. } => match op {
            TicketOp::Transition { key, id } => format!("move {key} through transition {id}"),
            TicketOp::TransitionTo { key, status } => format!("move {key} to {status}"),
            TicketOp::Comment { key, .. } => format!("comment on {key}"),
            TicketOp::AssignToMe { key } => format!("assign {key} to me"),
        },
        Step::Forge { repo, op } => match op {
            ForgeOp::Create(new) => format!("open a pull request in {repo}: {} -> {}", new.source, new.target),
            ForgeOp::Merge { id, strategy } => {
                format!("merge pull request #{id} in {repo} ({strategy:?})")
            }
            ForgeOp::Approve { id } => format!("approve pull request #{id} in {repo}"),
            ForgeOp::Decline { id } => format!("decline pull request #{id} in {repo}"),
            ForgeOp::Comment { id, .. } => format!("comment on pull request #{id} in {repo}"),
        },
        Step::View(ViewOp::Hide(rev)) => format!("hide {rev} in the graph"),
        Step::View(ViewOp::Solo(rev)) => format!("show only {rev} in the graph"),
        Step::View(ViewOp::Reveal(rev)) => format!("go to {rev} in the graph"),
        Step::View(ViewOp::Diff { .. }) => "open Changes".into(),
        Step::View(ViewOp::EditorDiff(diff)) => format!("compare {} → {} in {}", diff.old, diff.new, diff.editor.name),
        Step::View(ViewOp::CopyImage(_)) => "copy image".into(),
        Step::View(ViewOp::SaveImage(_)) => "save image".into(),
        Step::View(ViewOp::ShowPr { repo, id }) => format!("view pull request #{id} in {repo}"),
        Step::View(ViewOp::ShowTicket(key)) => format!("view ticket {key}"),
        Step::View(ViewOp::StartWithAgent(start)) => format!("open Start with Agent on {}", start.branch),
        Step::View(ViewOp::Review(op)) => match op {
            crate::action::ReviewView::Start { agent, .. } => format!("start review with {}", agent.name),
            crate::action::ReviewView::StartBatch { subjects, agent } => format!("start {} reviews with {}", subjects.len(), agent.name),
            crate::action::ReviewView::Open(_) => "show review".into(),
            crate::action::ReviewView::Dismiss(_) => "dismiss review".into(),
            crate::action::ReviewView::Focus(_) => "go to review agent".into(),
        },
    }
}

/// A short running label. Unlike a preview, it must never include a command,
/// its arguments, a commit message, comment body or Agent instructions.
pub fn phase(step: &Step) -> Cow<'static, str> {
    use git::operation::{Finish, IndexEdit};
    let label = match step {
        Step::Run(cmd) | Step::InWorktree { cmd, .. } => command_phase(cmd),
        Step::GenerateMessage { .. } => "Generating commit message",
        Step::ApplyHunk(_) => "Applying hunk",
        Step::History(_) => "Updating local history",
        Step::Index { edit, .. } => match edit {
            IndexEdit::Stage(_) => "Staging changes",
            IndexEdit::Unstage(_) => "Unstaging changes",
            IndexEdit::MarkResolved(_) | IndexEdit::Resolve(_) | IndexEdit::TakeOurs(_) | IndexEdit::TakeTheirs(_) => "Resolving conflict",
        },
        Step::FinishOperation { operation, how, .. } => {
            let verb = match how {
                Finish::Abort => "Aborting",
                Finish::Continue => "Continuing",
            };
            return format!("{verb} {}", operation.kind.name()).into();
        }
        Step::StartInHerdr(_) | Step::GitAgent(_) => "Starting Agent",
        Step::StartAuto(_) => "Starting work",
        Step::Ticket { op, .. } => {
            return match op {
                TicketOp::TransitionTo { key, status } => format!("Moving {key} to {status}"),
                TicketOp::Transition { key, .. } => format!("Moving {key}"),
                TicketOp::Comment { key, .. } => format!("Commenting on {key}"),
                TicketOp::AssignToMe { key } => format!("Assigning {key}"),
            }
            .into();
        }
        Step::Forge { op, .. } => match op {
            ForgeOp::Create(_) => "Opening pull request",
            ForgeOp::Merge { .. } => "Merging pull request",
            ForgeOp::Approve { .. } => "Approving pull request",
            ForgeOp::Decline { .. } => "Declining pull request",
            ForgeOp::Comment { .. } => "Commenting on pull request",
        },
        Step::View(_) => "Updating view",
    };
    Cow::Borrowed(label)
}

// Only recognize verbs in the positions used by the planner. In particular,
// never search the argument list: a branch or message can itself be a verb.
fn command_phase(cmd: &Cmd) -> &'static str {
    let args = match cmd.args.as_slice() {
        [flag, _, rest @ ..] if flag == "-C" => rest,
        args => args,
    };
    let verb = args.first().map_or("", String::as_str);
    let sub = args.get(1).map_or("", String::as_str);
    match (cmd.program.as_str(), verb, sub) {
        ("git", "commit", _) => "Committing",
        ("git", "push", _) => "Pushing",
        ("git", "fetch", _) => "Fetching",
        ("git", "pull", _) => "Pulling",
        ("git", "merge", _) => "Merging",
        ("git", "rebase", _) => "Rebasing",
        ("git", "cherry-pick", _) => "Cherry-picking",
        ("git", "checkout" | "switch", _) => "Checking out branch",
        ("git", "branch", "-D" | "-d") => "Deleting branch",
        ("git", "branch", _) => "Updating branch",
        ("git", "reset", _) => "Resetting",
        ("git", "clean", _) => "Removing untracked files",
        ("git", "remote", "add") => "Adding remote",
        ("git", "stash", _) => "Updating stash",
        ("git", "worktree", "add") | ("wt", "switch", _) => "Creating Worktree",
        ("git", "worktree", "remove") | ("wt", "remove", _) => "Removing Worktree",
        ("git", _, _) => "Running Git",
        ("hc", "run", _) => "Starting Server",
        ("hc", "send", _) => "Sending message",
        ("hc", "kill", _) => "Stopping Terminal",
        ("hj-team", "launch", _) => "Starting Agent",
        ("hc" | "herdr-app", _, _) => "Opening Herdr",
        ("pbcopy", _, _) => "Copying",
        ("open", _, _) => "Opening",
        _ => "Running command",
    }
}

pub fn run(steps: &[Step], services: &Services) -> Report {
    run_observed(steps, services, &|_| {})
}

/// Notify the caller immediately before each attempted step, including the one that fails.
pub fn run_observed(steps: &[Step], services: &Services, on_step: &dyn Fn(usize)) -> Report {
    let mut report = Report::default();
    let mut worktrees = StartWorktrees::default();
    for (index, step) in steps.iter().enumerate() {
        if services.runner.cancellation().is_some_and(|stop| stop.is_cancelled()) {
            report.cancelled = true;
            break;
        }
        // Share listings only across the uninterrupted Server/Agent phase. An earlier
        // or intervening step may create, move, or remove a Worktree.
        if !matches!(step, Step::InWorktree { .. } | Step::StartInHerdr(_)) {
            worktrees.0.clear();
        }
        on_step(index);
        match run_one(step, services, &mut report, &mut worktrees) {
            Ok(()) => report.done.push(describe(step)),
            Err(err) if err.is::<Cancelled>() || services.runner.cancellation().is_some_and(|stop| stop.is_cancelled()) => {
                report.cancelled = true;
                break;
            }
            Err(err) => {
                report.failed = Some((describe(step), format!("{err:#}")));
                break;
            }
        }
    }
    report
}

#[derive(Default)]
struct StartWorktrees<'step>(BTreeMap<&'step Path, Vec<git::Worktree>>);

impl<'step> StartWorktrees<'step> {
    fn at(&mut self, runner: &dyn Runner, repo: &'step Path) -> Result<&[git::Worktree]> {
        let trees = match self.0.entry(repo) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) => entry.insert(git::worktrees(runner, repo)?),
        };
        Ok(trees)
    }
}

fn run_one<'step>(step: &'step Step, services: &Services, report: &mut Report, worktrees: &mut StartWorktrees<'step>) -> Result<()> {
    match step {
        Step::ApplyHunk(hunk) => hunk.apply(services.runner)?,
        Step::Index { dir, edit } => edit.apply(services.runner, dir)?,
        Step::History(plan) => {
            plan.apply(services.runner)?;
            report.history = Some(plan.clone());
        }
        Step::FinishOperation { dir, operation, how } => operation.finish(services.runner, dir, *how)?,
        Step::Run(cmd) => {
            report.output = cmd.run_for_report(services.runner)?;
        }
        Step::GenerateMessage { cmd, key_prefix } => {
            let output = services.runner.run_action(cmd)?.ok()?;
            let message = output.trim();
            report.output = if key_prefix.is_empty() || message.is_empty() || starts_with_commit_prefix(message, key_prefix) {
                output
            } else {
                format!("{key_prefix} {message}")
            };
        }
        Step::InWorktree { repo, branch, cmd } => {
            let trees = worktrees.at(services.runner, repo)?;
            let dir = trees
                .iter()
                .find(|tree| tree.branch.as_deref() == Some(branch))
                .map(|tree| tree.path.clone())
                .ok_or_else(|| anyhow!("{branch} is not checked out anywhere"))?;
            let dir_text = dir.to_string_lossy();
            let mut cmd: Cmd = cmd.clone();
            for arg in &mut cmd.args {
                *arg = arg.replace(WORKTREE, &dir_text);
            }
            // `hc` and `herdr-app` take the folder as an argument; anything else runs in it.
            cmd.cwd = Some(dir.clone());
            report.output = services.runner.run_action(&cmd)?.ok()?;
        }
        Step::StartInHerdr(start) => {
            let mut item = start.item.clone();
            let matches = |tree: &git::Worktree| {
                tree.branch.as_deref() == Some(&item.branch)
                    || (tree.branch.is_none() && item.worktree.as_ref().is_some_and(|previous| previous.path == tree.path))
            };
            let mut trees = worktrees.at(services.runner, &start.repo)?;
            if !trees.iter().any(matches)
                && let Some(create) = &start.create
            {
                services.runner.run_action(create)?.ok()?;
                report.done.push(create.display());
                worktrees.0.remove(start.repo.as_path());
                trees = worktrees.at(services.runner, &start.repo)?;
            }
            let main = trees.iter().find(|tree| tree.is_main).context("no main Worktree for the Repository")?.path.clone();
            item.worktree = Some(trees.iter().find(|tree| matches(tree)).cloned().ok_or_else(|| anyhow!("{} has no worktree", item.branch))?);
            let siblings = start
                .siblings
                .iter()
                .map(|(repo, path)| {
                    let tree = worktrees
                        .at(services.runner, path)?
                        .iter()
                        .find(|tree| tree.branch.as_deref() == Some(&item.branch))
                        .with_context(|| format!("{} has no Worktree in sibling Repository {repo}", item.branch))?;
                    Ok((repo.as_str(), tree.path.clone()))
                })
                .collect::<Result<Vec<_>>>()?;
            let required = start.task.start_context(&item, &siblings)?;
            let task = || {
                let mut tickets = Vec::new();
                let mut comments = start.comments.clone();
                for key in &item.tickets {
                    let snapshot = start.tickets.iter().find(|ticket| &ticket.key == key);
                    let tracker = services.tickets.for_ticket(key, snapshot.and_then(|ticket| ticket.source.as_ref())).ok();
                    let mut ticket = snapshot.cloned();
                    if let Some(tracker) = tracker {
                        if ticket.is_none() {
                            ticket = tracker.ticket(key).ok();
                        } else if !comments.contains_key(key)
                            && !tracker.search_has_description()
                            && let Some(ticket) = &mut ticket
                            && ticket.description.is_empty()
                            && let Ok(detail) = tracker.ticket(key)
                        {
                            ticket.description = detail.description;
                        }
                        if !comments.contains_key(key)
                            && !ticket.as_ref().is_some_and(|ticket| tracker.search_has_comment_count() && ticket.comment_count == 0)
                            && let Ok(thread) = tracker.comments(key)
                        {
                            comments.insert(key.clone(), thread);
                        }
                    }
                    tickets.extend(ticket);
                }
                start.task.with_context(&tickets, &comments, &item, &start.context, required)
            };
            let roots = herdr::RepositoryWorktrees { main: &main, trees: worktrees.at(services.runner, &start.repo)? };
            let mut choice = herdr::SpaceChoice::default();
            report.output = match &start.agent {
                StartAgent::Single(agent) => herdr::start(services.runner, agent, roots, &item, &mut choice, task)?,
                crate::action::StartAgent::Preset(preset) => start_preset(services.runner, preset, roots, &item, &mut choice, task(), &mut report.warnings)?,
            };
        }
        Step::StartAuto(work) => start_auto(services.runner, work, report)?,
        Step::GitAgent(work) => report.output = work.launch(services.runner)?,
        Step::Ticket { source, op } => {
            let (TicketOp::Transition { key, .. } | TicketOp::TransitionTo { key, .. } | TicketOp::Comment { key, .. } | TicketOp::AssignToMe { key }) = op;
            let source = services.tickets.source_for_ticket(key, source.as_ref())?;
            let tickets = services.tickets.in_tracker(&source.desk, &source.id)?;
            match op {
                TicketOp::Transition { key, id } => tickets.transition(key, id)?,
                TicketOp::TransitionTo { key, status } => {
                    if !tickets.transition_to(key, status)? {
                        // Already there, or the workflow has no way there from here.
                        let now = tickets.ticket(key)?.status.name;
                        if !now.eq_ignore_ascii_case(status) {
                            return Err(anyhow!("{key} is {now} and has no transition to {status}"));
                        }
                        return Ok(());
                    }
                }
                TicketOp::Comment { key, body, extras } => tickets.add_comment_draft(key, body, extras)?,
                TicketOp::AssignToMe { key } => tickets.assign_to_me(key)?,
            }
            report.written_trackers.insert(source);
        }
        Step::Forge { repo, op } => {
            let forge = services.forges.get(repo).ok_or_else(|| anyhow!("{repo} has no pull request host connected"))?;
            match op {
                ForgeOp::Create(new) => report.created.push(forge.create(new).context("could not open the pull request")?),
                ForgeOp::Merge { id, strategy } => forge.merge(*id, *strategy)?,
                ForgeOp::Approve { id } => forge.approve(*id)?,
                ForgeOp::Decline { id } => forge.decline(*id)?,
                ForgeOp::Comment { id, body } => forge.comment(*id, body)?,
            }
        }
        Step::View(op) => report.views.push(op.clone()),
    }
    Ok(())
}

/// Removal is irreversible even when the following prune is stopped. Save
/// ownership before cleanup so retry cannot remove a replacement at this path.
pub fn dismiss_review(runner: &dyn Runner, root: Option<&Path>, state_dir: &Path, record: &mut review::Review, others: &[review::Review]) -> Result<()> {
    if let Some(root) = root {
        let commands = review::remove_worktree_cmds(root, state_dir, record, others);
        if let Some((remove, cleanup)) = commands.split_first() {
            runner.run_action(remove)?.ok()?;
            record.owns_worktree = false;
            record.folder = None;
            record.save(state_dir)?;
            for command in cleanup {
                runner.run_action(command)?.ok()?;
            }
        }
    }
    match fs::remove_dir_all(review::record_dir(state_dir, &record.id)?) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
}

/// A resolved Repository and a user-selected scope. Execution takes only a
/// Runner, so a review cannot invoke Forge or Tracker writes.
#[derive(Debug)]
pub struct ReviewLaunch<'a> {
    pub root: &'a Path,
    pub state_dir: &'a Path,
    pub scope: &'a diff::Scope,
    pub fetch: Option<(&'a str, &'a str, &'a str)>,
    pub agent: &'a herdr::AgentSpec,
    pub item: Option<&'a WorkItem>,
    pub tickets: &'a [crate::ticket::Ticket],
    pub context: &'a packet::RepoContext,
    pub commit_after_review: bool,
}

/// The caller serializes launches and Dismiss within a Repository's action lane.
/// The returned review owns any checkout made here, including on a failed launch.
pub fn launch_review(runner: &dyn Runner, record: &mut review::Review, request: ReviewLaunch<'_>) -> Result<Option<String>> {
    let changes = match diff::changes(runner, request.root, request.scope) {
        Err(_) if let Some((remote, source, target)) = request.fetch => {
            runner.run_action(&git::git(request.root).args(["fetch", "--", remote, source, target]))?.ok()?;
            let scope = diff::Scope::Pr { source: format!("{remote}/{source}"), target: format!("{remote}/{target}") };
            diff::changes(runner, request.root, &scope)?
        }
        result => result?,
    };
    let sha = |rev: &diff::Rev| match rev {
        diff::Rev::Sha(value) => Some(value.clone()),
        _ => None,
    };
    let base_sha = sha(&changes.old);
    let head_sha = sha(&changes.new);
    let draft = match &changes.new {
        diff::Rev::Worktree(dir) => Some(diff::draft_stat(runner, dir)?),
        _ => None,
    };
    ensure!(!request.commit_after_review || draft.as_ref().is_some_and(|stat| stat.files != 0), "no uncommitted changes");
    let digest = diff::worktree_review_digest(runner, request.root, &changes)?;
    record.revision = review::Revision { base_sha, head_sha, draft_digest: digest.clone() };

    let record_dir = review::record_dir(request.state_dir, &record.id)?;
    let patch_path = record_dir.join(review::PATCH_FILE);
    let result_path = record_dir.join(review::RESULT_FILE);
    let old = record.revision.base_sha.as_deref().map(short_review_sha);
    let new = record.revision.head_sha.as_deref().map(short_review_sha);
    let worktree_script = match &changes.new {
        diff::Rev::Worktree(dir) => Some(worktree_patch_script(dir, record.revision.base_sha.as_deref())?),
        _ => None,
    };
    let fallback = match (record.revision.base_sha.as_deref(), record.revision.head_sha.as_deref()) {
        (_, None) => format!("sh ./{}", review::WORKTREE_PATCH_SCRIPT),
        (None, Some(new)) => format!("git show --no-ext-diff {new}"),
        (Some(old), Some(new)) => format!("git diff --no-ext-diff {old} {new} --"),
    };
    let task = packet::review_task(&record.label, old, new, &patch_path, &fallback, &result_path)?;
    let message = packet::review_packet(request.tickets, request.item, &record.subject.repo, request.context, &task)?;
    let patch = diff::full_patch(runner, request.root, &changes, 2_000_000)?;
    ensure!(digest == diff::worktree_review_digest(runner, request.root, &changes)?, "Worktree changed while preparing the review; try again");
    fs::create_dir_all(&record_dir)?;
    fs::write(patch_path, patch)?;
    if let Some(script) = worktree_script {
        fs::write(record_dir.join(review::WORKTREE_PATCH_SCRIPT), script)?;
    }

    let trees = git::worktrees(runner, request.root)?;
    let main = trees.iter().find(|tree| tree.is_main).context("no main Worktree for the Repository")?;
    let folder = match &changes.new {
        diff::Rev::Worktree(dir) => {
            ensure!(trees.iter().any(|tree| !tree.prunable && tree.path == *dir), "the Draft Worktree is no longer available");
            dir.clone()
        }
        diff::Rev::Sha(sha) => {
            let existing =
                request.item.and_then(WorkItem::worktree_path).filter(|dir| trees.iter().any(|tree| !tree.prunable && tree.path == **dir && tree.sha == *sha));
            if let Some(dir) = existing {
                dir.clone()
            } else {
                let folder = review::worktree_path(request.state_dir, &record.subject.repo, sha)?;
                let canonical = folder.canonicalize().ok();
                if let Some(tree) = trees.iter().find(|tree| tree.path == folder || canonical.as_ref() == Some(&tree.path)) {
                    ensure!(!tree.prunable && tree.branch.is_none() && tree.sha == *sha, "the review Worktree is occupied by another checkout");
                } else {
                    runner.run_action(&review::add_worktree_cmd(request.root, request.state_dir, &record.subject.repo, sha)?)?.ok()?;
                }
                record.owns_worktree = true;
                folder
            }
        }
        diff::Rev::Index(_) | diff::Rev::EmptyTree => bail!("there is no new side to review"),
    };
    record.folder = Some(folder.clone());
    review::apply_event(record, review::Event::Starting, time::now());
    record.save(request.state_dir)?;
    let roots = herdr::RepositoryWorktrees { main: &main.path, trees: &trees };
    let launched = herdr::start_review(runner, request.agent, roots, request.item, &folder, &record.id, &message)?;
    review::apply_event(record, review::Event::TerminalAppeared(&launched.address), time::now());
    let mut warning = launched.label_error.map(|error| format!("Could not label review terminal: {error:#}"));
    if let Err(error) = record.save(request.state_dir) {
        // It is live; keep the in-memory record and address even if storage fails.
        warning = Some(format!("Could not save review terminal: {error:#}"));
    }
    Ok(warning)
}

// Keep the complete fallback outside the Agent task's 511-character
// budget. The task names it relative to the same directory as changes.patch.
fn worktree_patch_script(dir: &Path, base: Option<&str>) -> Result<String> {
    let dir = dir.to_str().context("The review Worktree path is not UTF-8")?.replace('\'', "'\\''");
    let base = base.unwrap_or("$(git hash-object -t tree --stdin </dev/null)");
    Ok(format!(
        "set -e\nunset CDPATH\ncd '{dir}'\ngit diff --no-ext-diff --no-textconv --no-renames {base} --\n\
        git ls-files --others --exclude-standard -z | xargs -0 -n1 sh -c 'if [ \"$#\" -gt 0 ]; then git diff --no-ext-diff --no-index -- /dev/null \"$1\"; test \"$?\" -le 1; fi' patch\n"
    ))
}

fn short_review_sha(sha: &str) -> &str {
    sha.get(..12).unwrap_or(sha)
}

#[derive(Deserialize)]
struct PresetLaunch {
    #[serde(rename = "runId")]
    run_id: String,
    roles: Vec<PresetRole>,
}

#[derive(Deserialize)]
struct PresetRole {
    id: String,
    address: Option<String>,
    sent: bool,
    started: Option<bool>,
    reason: Option<String>,
}

impl PresetRole {
    fn address(&self) -> Option<&str> {
        self.address.as_deref().filter(|address| !address.is_empty())
    }

    fn delivery_error(&self) -> Option<&str> {
        self.reason.as_deref().filter(|reason| !reason.is_empty()).or_else(|| {
            if !self.sent {
                Some("task was not delivered")
            } else if self.started == Some(false) {
                Some("task did not start")
            } else if self.address().is_none() {
                Some("no terminal address returned")
            } else {
                None
            }
        })
    }
}

fn start_auto(runner: &dyn Runner, work: &AutoWork, report: &mut Report) -> Result<()> {
    let mut started = 0;
    let mut failures = Vec::new();
    let mut space = herdr::SpaceChoice::default();
    for launch in &work.launches {
        let result = start_auto_launch(runner, work, launch, &mut space, &mut report.warnings);
        match result {
            Ok(output) => {
                report.output = output;
                started += 1;
            }
            Err(error) if error.is::<Cancelled>() => return Err(error),
            Err(error) if work.mode == WorkMode::Parallel => failures.push(format!("{}: {error:#}", launch.item.branch)),
            Err(error) => return Err(error),
        }
        // Git and Herdr space creation are serialized in the Repository lane.
        // Each launched job runs independently; there is no wait for its work to finish.
    }
    if started == 0 && !failures.is_empty() {
        bail!("{}", failures.join("\n"));
    }
    report.warnings.extend(failures);
    Ok(())
}

fn start_auto_launch(
    runner: &dyn Runner,
    work: &AutoWork,
    launch: &AutoWorkLaunch,
    space: &mut herdr::SpaceChoice,
    warnings: &mut Vec<String>,
) -> Result<String> {
    let mut item = launch.item.clone();
    let trees = if let Some(create) = &launch.create {
        create.run_for_report(runner)?;
        let trees = git::worktrees(runner, &work.repo)?;
        item.worktree = trees.iter().find(|tree| tree.branch.as_deref() == Some(&item.branch)).cloned();
        trees
    } else {
        // Current branch and Branch modes both run in the checkout that already holds the branch.
        let checkout = item.worktree_path().map_or(work.repo.as_path(), |path| path.as_path());
        let live = runner.run(&git::git(checkout).args(["symbolic-ref", "--quiet", "HEAD"]))?.ok().context("The current branch is no longer available")?;
        ensure!(live.trim().strip_prefix("refs/heads/") == Some(item.branch.as_str()), "The current branch changed; reopen Start with Agent");
        git::worktrees(runner, &work.repo).unwrap_or_default()
    };
    let roots = herdr::RepositoryWorktrees { main: &work.main, trees: &trees };
    let output = match &launch.agent {
        StartAgent::Single(agent) => herdr::start(runner, agent, roots, &item, space, || launch.prompt.clone()),
        StartAgent::Preset(preset) => {
            let cwd = item.worktree_path().context("No Worktree for the team")?;
            start_preset_in(runner, preset, roots, &item.repo, cwd, Some(&item), space, &launch.prompt, warnings)
        }
    };
    // A launch may echo its task on failure. Do not copy it into the activity log.
    let output = output.map_err(|_| anyhow!("Could not start {} in Herdr; check Herdr before retrying", launch.agent.name()))?;
    if let Some(server) = &launch.server
        && let Err(error) = server.run_for_report(runner)
    {
        warnings.push(format!("Could not start the local dev server for {}: {error:#}", item.branch));
    }
    Ok(output)
}

fn start_preset(
    runner: &dyn Runner,
    preset: &str,
    repo: herdr::RepositoryWorktrees<'_>,
    item: &WorkItem,
    space: &mut herdr::SpaceChoice,
    task: String,
    warnings: &mut Vec<String>,
) -> Result<String> {
    start_preset_in(runner, preset, repo, &item.repo, item.worktree_path().context("no Worktree for the preset")?, Some(item), space, &task, warnings)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn start_preset_in(
    runner: &dyn Runner,
    preset: &str,
    repo: herdr::RepositoryWorktrees<'_>,
    repo_name: &str,
    cwd: &Path,
    item: Option<&WorkItem>,
    space: &mut herdr::SpaceChoice,
    task: &str,
    warnings: &mut Vec<String>,
) -> Result<String> {
    let cmd = Cmd::new("hj-team")
        .args(["launch", preset, "--no-parent", "--json"])
        .arg(format!("--task={task}"))
        .cwd(cwd)
        .display_as(format!("start hj-team preset {preset}"))
        .private_output();
    let output = runner.run_action(&cmd)?;
    // The launcher may return exit 0 with only some tasks delivered, or exit 1
    // with role details. Label the terminals it created even in a partial run.
    let launch: PresetLaunch = match serde_json::from_str(&output.stdout) {
        Ok(launch) => launch,
        Err(_) if output.code != 0 => return output.ok(),
        Err(error) => return Err(error).context("Could not read the hj-team launch result; roles may already be running"),
    };
    let PresetLaunch { run_id, roles } = launch;
    ensure!(!roles.is_empty(), "hj-team run {run_id} returned no roles");
    let herdr_space = match space.resolve(runner, repo, repo_name, cwd) {
        Ok(space) => space,
        Err(error) => {
            warnings.push(format!("Could not resolve Herdr space for {repo_name}: {error:#}"));
            None
        }
    };
    let mut failures = Vec::new();
    for role in &roles {
        if let Some(address) = role.address()
            && let Err(error) = herdr::label_preset_terminal(runner, address, item, herdr_space)
        {
            warnings.push(format!("Could not label hj-team role {} ({address}): {error:#}", role.id));
        }
        if let Some(error) = role.delivery_error() {
            failures.push(format!("{}: {error}", role.id));
        }
    }
    if !failures.is_empty() {
        bail!("hj-team run {run_id}: task started in {}/{} roles\n{}", roles.len() - failures.len(), roles.len(), failures.join("\n"));
    }
    output.ok()
}
