//! Every action the desk offers, as data. `menu` lists what applies to the thing
//! under the pointer (or to one thing dragged onto another), and `plan` turns a
//! chosen item into the steps that carry it out. Right-click menus, drag and
//! drop, buttons and the GitKraken parity check all read the same two functions.

mod auto_start;
mod git_agent;
mod groups;

pub use auto_start::{AutoWork, AutoWorkInput, AutoWorkLaunch, BranchStart, ExistingBranch, MAX_PARALLEL_STARTS, auto_work_item, plan_auto_work};
pub use git_agent::GitAgent;
use groups::{ASK_AGENT_BLOCKED, Opened, agent_launch_items, drop_pr_agent_items, open_with_items, running_agent_items};
pub use groups::{DROP_PR_AGENT, GIT_AGENT, START_WITH_AGENT};

use crate::config::{Config, ServerSpec};
use crate::diff::{BranchTip, Rev, Scope};
use crate::forge::{ForgeRef, MergeStrategy, NewPullRequest, PrState, PullRequest};
use crate::git::{Branch, Change, RefKind, Remote, Worktree, git};
use crate::herdr::{self, AgentSpec, Terminal};
use crate::packet::{RepoContext, Task};
use crate::review::{self, ScopeKey, Subject};
use crate::run::Cmd;
use crate::ticket::{Attachment, COMMENT_ATTACHMENT_COUNT, Comment, CommentExtras, Status, Ticket, TicketKey, TrackerSource, Transition};
use crate::undo;
use crate::workitem::{WorkItem, branch_name_problem, terminal_home};
use anyhow::{Result, anyhow, bail, ensure};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// What the desk knows about one repository right now.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RepoEnv {
    pub id: String,
    pub path: PathBuf,
    /// The branch new work starts from and pull requests target.
    pub base: String,
    pub forge: Option<ForgeRef>,
    pub worktrees: Vec<Worktree>,
    /// Git reports physical Worktree paths even when the configured path is a symlink.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub physical_path: Option<PathBuf>,
    pub server: Option<ServerSpec>,
    /// Undo/Redo hold executable commands built from the current reflog; never cache them.
    #[serde(skip)]
    pub undo: undo::Offers,
    /// Where the repository's own checkout pulls from and pushes to.
    pub tracking: Tracking,
}

/// Where the branch checked out in a repository's own folder pulls from and pushes to.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Tracking {
    NoRemote,
    Detached,
    /// The branch has no upstream yet. Push sets one.
    Untracked(String),
    Tracking {
        branch: String,
        upstream: String,
    },
}

impl Tracking {
    /// Reads it from the refs of the repository's own folder, where `is_head` marks its checkout.
    pub fn of(branches: &[Branch], remotes: &[Remote]) -> Self {
        if remotes.is_empty() {
            return Self::NoRemote;
        }
        match branches.iter().find(|branch| branch.is_head && branch.kind == RefKind::Local) {
            None => Self::Detached,
            Some(Branch { name, upstream: None, .. }) => Self::Untracked(name.clone()),
            Some(Branch { name, upstream: Some(upstream), .. }) => Self::Tracking { branch: name.clone(), upstream: upstream.clone() },
        }
    }

    /// Why Pull cannot run.
    fn pull_problem(&self) -> Option<String> {
        match self {
            Self::NoRemote => Some("no remote".into()),
            Self::Detached => Some("HEAD is detached".into()),
            Self::Untracked(branch) => Some(format!("{branch} has no upstream")),
            Self::Tracking { .. } => None,
        }
    }

    /// Why Push cannot run.
    fn push_problem(&self) -> Option<&'static str> {
        match self {
            Self::NoRemote => Some("no remote"),
            Self::Detached => Some("HEAD is detached"),
            Self::Untracked(_) | Self::Tracking { .. } => None,
        }
    }
}

impl RepoEnv {
    /// The folder where this branch is checked out, if it is.
    pub fn dir_of(&self, branch: &str) -> Option<&Path> {
        self.worktrees.iter().find(|tree| tree.branch.as_deref() == Some(branch)).map(|tree| tree.path.as_path())
    }

    /// Index the local branches that cannot be checked out here, for pickers listing many refs.
    pub fn local_checkout_blockers(&self) -> HashMap<&str, &'static str> {
        let mut blockers = HashMap::with_capacity(self.worktrees.len());
        for tree in &self.worktrees {
            if let Some(name) = tree.branch.as_deref() {
                blockers.entry(name).or_insert_with(|| local_checkout_blocker(self.checkout_path(), &tree.path));
            }
        }
        blockers
    }

    pub fn checkout_path(&self) -> &Path {
        self.physical_path.as_deref().unwrap_or(&self.path)
    }

    /// The configured checkout can itself be a linked Worktree.
    pub fn configured_worktree(&self) -> Option<&Worktree> {
        self.worktrees.iter().find(|tree| tree.path == self.checkout_path())
    }

    fn protects_checkout(&self, path: &Path) -> bool {
        path == self.path || path == self.checkout_path() || self.worktrees.iter().any(|tree| tree.is_main && tree.path == path)
    }

    /// The branch checked out in the repository's own checkout.
    pub fn head(&self) -> Option<&str> {
        self.configured_worktree().and_then(|tree| tree.branch.as_deref())
    }

    pub fn compare_head_label(&self) -> &'static str {
        if self.head().is_some() { "Compare with current branch" } else { "Compare with HEAD" }
    }

    fn comparison_head(&self, name: &str, kind: &RefKind) -> Result<&Worktree, &'static str> {
        let tree = self.configured_worktree().ok_or("No checkout found for this repository")?;
        if tree.sha.bytes().all(|b| b == b'0') {
            return Err("HEAD has no commits yet");
        }
        if *kind == RefKind::Local && tree.branch.as_deref() == Some(name) {
            return Err("This is the current branch");
        }
        Ok(tree)
    }
}

fn local_checkout_blocker(repo: &Path, checkout: &Path) -> &'static str {
    if repo == checkout { "already checked out" } else { "checked out in its own worktree" }
}

pub struct Env<'a> {
    pub config: &'a Config,
    pub repos: &'a [RepoEnv],
    pub terminals: &'a [Terminal],
    pub herdr_spaces: &'a [herdr::Space],
    pub items: &'a [WorkItem],
    /// Each project's workflow statuses, as far as its tracker has answered.
    pub statuses: &'a BTreeMap<String, Vec<Status>>,
    /// Create and remove worktrees with worktrunk, so its hooks run.
    pub use_wt: bool,
}

impl Env<'_> {
    fn repo(&self, id: &str) -> Result<&RepoEnv> {
        self.repos.iter().find(|repo| repo.id == id).ok_or_else(|| anyhow!("no repository {id:?}"))
    }
}

/// A ref that can be dragged or dropped on: a branch (local or remote) or a commit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RefTarget {
    Branch { name: String, kind: RefKind },
    Commit { sha: String },
}

impl RefTarget {
    fn rev(&self) -> &str {
        match self {
            Self::Branch { name, .. } => name,
            Self::Commit { sha } => sha,
        }
    }

    fn label(&self) -> String {
        match self {
            Self::Branch { name, .. } => name.clone(),
            Self::Commit { sha } => short(sha).to_owned(),
        }
    }
}

/// The thing an action applies to.
#[derive(Clone, Debug)]
pub enum Target {
    Ticket {
        ticket: Ticket,
        transitions: Vec<Transition>,
    },
    Attachment {
        file: Attachment,
        image_ready: bool,
    },
    /// Several ticked tickets.
    Tickets {
        tickets: Vec<Ticket>,
    },
    Branch {
        repo: String,
        name: String,
        kind: RefKind,
        upstream: Option<String>,
        sha: String,
    },
    /// `is_head`: the commit the repository's own checkout is on.
    Commit {
        repo: String,
        sha: String,
        subject: String,
        is_head: bool,
    },
    /// Selected commits in Graph display order (children before parents).
    Commits {
        repo: String,
        shas: Arc<[String]>,
    },
    Tag {
        repo: String,
        name: String,
    },
    Stash {
        repo: String,
        name: String,
    },
    Worktree {
        repo: String,
        tree: Worktree,
    },
    /// A changed file in a worktree.
    File {
        dir: PathBuf,
        path: String,
        staged: Option<Change>,
        unstaged: Option<Change>,
    },
    /// The uncommitted changes of a worktree as a whole.
    Changes {
        dir: PathBuf,
    },
    PullRequest {
        repo: String,
        pr: PullRequest,
    },
    /// Pull requests checked for owner-local review, each with its Repository.
    PullRequests {
        prs: Vec<(String, PullRequest)>,
    },
    /// A scope already shown in Changes, with its observed Draft state.
    ReviewScope {
        subject: Subject,
        dirty: bool,
    },
    Review {
        record: Box<review::Review>,
    },
    Agent {
        terminal: Terminal,
    },
    Server {
        terminal: Terminal,
    },
    /// A repository as a whole: its toolbar and its own right-click.
    Repo {
        repo: String,
    },
    Remote {
        repo: String,
        name: String,
        url: String,
    },
    /// A file as one commit changed it.
    CommitFile {
        repo: String,
        sha: String,
        path: String,
    },
    /// `dragged` dropped onto `onto`.
    Drop {
        repo: String,
        dragged: RefTarget,
        onto: RefTarget,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FieldKind {
    Text,
    Multiline,
    Check,
    ReadOnlyCheck,
    Choice(Vec<String>),
    Branch { repo: String, scope: BranchScope },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BranchScope {
    All,
    Remote,
}

/// One thing to ask before an action runs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Field {
    pub key: String,
    pub label: String,
    pub kind: FieldKind,
    /// `true` / `false` for a check.
    pub initial: String,
}

fn text(key: impl Into<String>, label: &str, initial: impl Into<String>) -> Field {
    Field { key: key.into(), label: label.into(), kind: FieldKind::Text, initial: initial.into() }
}

fn branch_field(key: impl Into<String>, label: &str, repo: &str, scope: BranchScope, initial: impl Into<String>) -> Field {
    Field { key: key.into(), label: label.into(), kind: FieldKind::Branch { repo: repo.to_owned(), scope }, initial: initial.into() }
}

fn check(key: impl Into<String>, label: &str, initial: bool) -> Field {
    Field { key: key.into(), label: label.into(), kind: FieldKind::Check, initial: initial.to_string() }
}

fn choice(key: &str, label: &str, options: Vec<String>, initial: &str) -> Field {
    Field { key: key.into(), label: label.into(), kind: FieldKind::Choice(options), initial: initial.into() }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MenuItem {
    /// `name` or `name:parameter`.
    pub id: String,
    pub label: String,
    /// Items with the same submenu title fold under it.
    pub submenu: Option<&'static str>,
    /// A separator or heading is drawn where the section changes.
    pub section: u8,
    pub title: Option<&'static str>,
    /// Asked before the action runs; empty runs at once.
    pub form: Vec<Field>,
    /// Asked as a yes/no before anything that loses work.
    pub confirm: Option<String>,
    /// Why the item cannot run now. Shown greyed with this as its hint.
    pub disabled: Option<String>,
}

struct Menu {
    items: Vec<MenuItem>,
    section: u8,
    title: Option<&'static str>,
}

impl Menu {
    fn new() -> Self {
        Self { items: Vec::new(), section: 0, title: None }
    }

    fn sep(&mut self) {
        self.section += 1;
        self.title = None;
    }

    fn section(&mut self, title: &'static str) {
        self.sep();
        self.title = Some(title);
    }

    fn add(&mut self, id: impl Into<String>, label: impl Into<String>) -> &mut MenuItem {
        self.items.push(MenuItem {
            id: id.into(),
            label: label.into(),
            submenu: None,
            section: self.section,
            title: self.title,
            form: Vec::new(),
            confirm: None,
            disabled: None,
        });
        self.items.last_mut().unwrap()
    }
}

impl MenuItem {
    fn under(&mut self, submenu: &'static str) -> &mut Self {
        self.submenu = Some(submenu);
        self
    }

    fn ask(&mut self, fields: Vec<Field>) -> &mut Self {
        self.form = fields;
        self
    }

    fn confirm(&mut self, question: impl Into<String>) -> &mut Self {
        self.confirm = Some(question.into());
        self
    }

    fn disabled_if(&mut self, why: Option<&str>) -> &mut Self {
        self.disabled = why.map(str::to_owned);
        self
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TicketOp {
    Transition {
        key: TicketKey,
        id: String,
    },
    /// Move to the status with this name if a transition leads there.
    TransitionTo {
        key: TicketKey,
        status: String,
    },
    Comment {
        key: TicketKey,
        body: String,
        extras: CommentExtras,
    },
    AssignToMe {
        key: TicketKey,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ForgeOp {
    Create(NewPullRequest),
    Merge { id: u64, strategy: MergeStrategy },
    Approve { id: u64 },
    Decline { id: u64 },
    Comment { id: u64, body: String },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Step {
    Run(Cmd),
    GenerateMessage {
        cmd: Cmd,
        key_prefix: String,
    },
    /// Runs in the folder where `branch` is checked out, looked up when the
    /// step runs because an earlier step created it. `{worktree}` in the
    /// command's arguments becomes that folder.
    InWorktree {
        repo: PathBuf,
        branch: String,
        cmd: Cmd,
    },
    StartInHerdr(Box<HerdrStart>),
    StartAuto(Box<AutoWork>),
    GitAgent(Box<GitAgent>),
    Ticket {
        source: Option<TrackerSource>,
        op: TicketOp,
    },
    Forge {
        repo: String,
        op: ForgeOp,
    },
    View(ViewOp),
}

/// Feedback for a successful action. A failed action reports the error in every class.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SuccessClass {
    RemoteWrite,
    LastingChange,
    SmallLocalStep,
    ReadOrOpen,
}

impl SuccessClass {
    pub fn shows_toast(self) -> bool {
        matches!(self, Self::RemoteWrite | Self::LastingChange)
    }
}

/// Use the ID for intent (e.g. stage versus discard); inspect the plan only
/// to account for side effects such as Commit with Push or Start Work with a Status move.
/// `None` means an action was added without a feedback decision.
pub fn success_class(id: &str, steps: &[Step]) -> Option<SuccessClass> {
    use SuccessClass::{LastingChange, ReadOrOpen, RemoteWrite, SmallLocalStep};
    let name = id.split_once(':').map_or(id, |(name, _)| name);
    #[rustfmt::skip]
    let class = match name {
        "branch.push" | "branch.push-force" | "branch.delete-remote" | "branch.delete-both" | "drop.push" | "repo.push" | "tag.push"
        | "tag.delete-remote" | "worktree.remove-branch-remote" | "pr.start" | "drop.pr" | "pr.merge" | "pr.approve" | "pr.decline"
        | "pr.comment" | "pr.delete-branch" | "ticket.transition" | "ticket.assign-me" | "ticket.comment" | "tickets.status" => RemoteWrite,
        "attachment.save" | "branch.apply-patch" | "branch.create-here" | "branch.delete" | "branch.delete-force" | "branch.ff-head"
        | "branch.merge-into-head" | "branch.pull" | "branch.rebase-head-onto" | "branch.rename" | "branch.set-upstream" | "changes.commit"
        | "changes.discard-all" | "changes.stash" | "commit.cherry-pick" | "commit.patch" | "commit.rebase-head-onto" | "commit.reset"
        | "commit.revert" | "commit.reword" | "commit.worktree" | "commits.cherry-pick" | "drop.cherry-pick" | "drop.ff" | "drop.merge" | "drop.rebase" | "drop.reset"
        | "file.delete" | "file.discard" | "file.ignore" | "file.patch" | "file.restore" | "file.stash" | "pr.worktree" | "remote.add"
        | "remote.edit" | "remote.remove" | "repo.branch" | "repo.cleanup" | "repo.pull" | "repo.redo" | "repo.stash" | "repo.stash-pop"
        | "repo.undo" | "stash.branch" | "stash.drop" | "stash.pop" | "stash.rename" | "tag.annotate" | "tag.create-here" | "tag.delete"
        | "work.start" | START_AUTO | "worktree.create" | "worktree.lock" | "worktree.prune" | "worktree.remove" | "worktree.remove-branch"
        | "worktree.unlock" | "review.dismiss" => LastingChange,
        "agent.ask" | "agent.interrupt" | "agent.kill" | "agent.reply" | "agent.send" | "branch.checkout" | "changes.stage-all"
        | "changes.unstage-all" | "commit.checkout" | "file.mark-resolved" | "file.stage" | "file.take" | "file.unstage" | GIT_AGENT | DROP_PR_AGENT
        | "pr.checkout" | REVIEW_PULL_REQUESTS | "review.start" | "review.commit" | "repo.stash-apply" | "server.start" | "server.stop" | "server.stop-here" | "stash.apply" | "tag.checkout" | "work.checkout" => SmallLocalStep,
        "agent.focus" | "attachment.copy" | "attachment.open" | DIFF_HEAD | "branch.diff-wip" | "branch.open-forge" | "branch.rebase-head-interactive"
        | "changes.generate-message" | "commit.diff-wip" | "commit.open-forge" | "commit.rebase-head-interactive" | "copy.address" | "copy.link"
        | "copy.name" | "copy.path" | "copy.sha" | "copy.subject" | "copy.url" | "diff.open" | "diff.file" | "drop.compare" | "drop.rebase-interactive" | "file.blame" | "file.diff"
        | "file.discard-hunks" | "file.history" | "file.stage-hunks" | "file.unstage-hunks" | "herdr.open" | "open.default" | "open.editor"
        | "open.finder" | "open.herdr" | "open.url" | "pr.copy-link" | "remote.fetch" | "repo.fetch" | "ticket.copy-key" | "ticket.copy-link"
        | "ticket.open" | "ticket.unavailable" | "tickets.copy-keys" | "tickets.copy-links" | "view.hide" | "view.reveal" | "view.solo" | "view.pr" | "view.ticket"
        | "review.open" | "review.focus" | START_WITH_AGENT => ReadOrOpen,
        _ => return None,
    };
    Some(
        if steps.iter().any(|step| match step {
            Step::Ticket { .. } | Step::Forge { .. } => true,
            Step::Run(cmd) | Step::InWorktree { cmd, .. } if cmd.program == "git" => {
                // All repository commands use git::git(path), putting the verb after `-C <path>`.
                cmd.args.get(if cmd.args.first().is_some_and(|arg| arg == "-C") { 2 } else { 0 }).is_some_and(|verb| verb == "push")
            }
            _ => false,
        }) {
            RemoteWrite
        } else {
            class
        },
    )
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HerdrStart {
    pub repo: PathBuf,
    pub item: WorkItem,
    pub agent: StartAgent,
    pub context: RepoContext,
    pub tickets: Vec<Ticket>,
    pub comments: BTreeMap<TicketKey, Vec<Comment>>,
    pub(crate) siblings: Vec<(String, PathBuf)>,
    pub(crate) task: Task,
    /// Use the same worktree command as the explicit Git action, only if the
    /// worktree is still missing when this repository's lane runs the step.
    pub create: Option<Cmd>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StartAgent {
    Single(AgentSpec),
    Preset(String),
}

impl StartAgent {
    pub fn name(&self) -> &str {
        match self {
            Self::Single(agent) => &agent.name,
            Self::Preset(preset) => preset,
        }
    }
}

/// An operation performed by the window rather than the command runner.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ViewOp {
    /// Leave this ref out of the commit graph.
    Hide(String),
    /// Show only this ref in the commit graph.
    Solo(String),
    /// Scroll the commit graph to this ref.
    Reveal(String),
    Diff {
        scope: Scope,
        file: Option<String>,
    },
    CopyImage(Attachment),
    SaveImage(Attachment),
    ShowPr {
        repo: String,
        id: u64,
    },
    ShowTicket(TicketKey),
    Review(ReviewView),
    /// Open the Start with Agent dialog on this branch.
    StartWithAgent(BranchStart),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReviewView {
    Start { subject: Subject, agent: AgentSpec, commit: bool },
    StartBatch { subjects: Vec<Subject>, agent: AgentSpec },
    Open(String),
    Dismiss(String),
    Focus(String),
}

pub type Answers = BTreeMap<String, String>;

fn short(sha: &str) -> &str {
    &sha[..sha.len().min(7)]
}

fn copy(textual: impl Into<String>) -> Step {
    Step::Run(Cmd::new("pbcopy").stdin(textual))
}

const NO_TICKET_LINKS: &str = "No links for the selected tickets";

fn copyable_ticket_urls(tickets: &[Ticket]) -> impl Iterator<Item = &str> {
    tickets.iter().map(|ticket| ticket.url.trim()).filter(|url| !url.is_empty())
}

fn attachment_url(file: &Attachment) -> Option<&str> {
    file.browser_url.as_deref().filter(|url| url.starts_with("https://") || url.starts_with("http://"))
}

fn open_url(url: impl Into<String>) -> Step {
    Step::Run(Cmd::new("open").arg(url))
}

fn answer<'a>(answers: &'a Answers, key: &str) -> &'a str {
    answers.get(key).map_or("", |value| value.trim())
}

fn checked(answers: &Answers, key: &str) -> bool {
    answer(answers, key) == "true"
}

fn required<'a>(answers: &'a Answers, key: &str, what: &str) -> Result<&'a str> {
    match answer(answers, key) {
        "" => bail!("{what} is needed"),
        value => Ok(value),
    }
}

/// One tracker link per ticket key in `text`; a bare key can be ambiguous.
fn ticket_links(menu: &mut Menu, env: &Env, text: &str) {
    for key in TicketKey::find_all(text) {
        if let Some(url) = env.config.ticket_url(&key) {
            menu.add(format!("open.url:{url}"), format!("Open {} in Jira", key.as_str()));
        } else {
            menu.add(format!("ticket.unavailable:{key}"), format!("Open {key}")).disabled_if(Some("Configure this ticket’s project and tracker in Settings"));
        }
    }
}

/// Untitled folder actions for targets that still use the old menu layout.
fn folder_items(menu: &mut Menu, env: &Env, dir: &Path) {
    for terminal in env.terminals.iter().filter(|t| t.is_agent() && t.is_in(dir)) {
        let status = terminal.status.as_deref().unwrap_or("live");
        menu.add(
            format!("agent.focus:{}", terminal.address),
            format!("Go to {} ({}, {status})", terminal.agent.as_deref().unwrap_or("agent"), terminal.address),
        );
    }
    menu.sep();
    open_with_items(menu, env, "", Opened::Folder);
    menu.add("copy.path", "Copy path");
}

/// The agents that lead a Ticket's work: the root of each live chain. hc-team members can run
/// without a parent link; while an agent outside the team works there, it leads them.
fn ticket_parent_agents<'a>(agents: impl Iterator<Item = &'a Terminal> + Clone, all_terminals: &'a [Terminal]) -> Vec<&'a Terminal> {
    let mut roots = root_agents(agents, all_terminals);
    if roots.iter().any(|agent| !agent.is_team_member()) {
        roots.retain(|agent| !agent.is_team_member());
    }
    roots
}

fn root_agents<'a>(agents: impl Iterator<Item = &'a Terminal> + Clone, all_terminals: &'a [Terminal]) -> Vec<&'a Terminal> {
    let live_agents = agents.filter(|agent| agent.state == "live");
    if !live_agents.clone().any(|agent| agent.parent_address().is_some()) {
        // A Ticket usually links only a few direct agents. Deduplicate without a second allocation.
        let mut roots: Vec<&Terminal> = Vec::new();
        for agent in live_agents {
            if !roots.iter().any(|root| root.address == agent.address) {
                roots.push(agent);
            }
        }
        return roots;
    }

    // A lost terminal can have no agent status. It is still unavailable, not a shell.
    let by_address: HashMap<_, _> =
        all_terminals.iter().filter(|terminal| terminal.state == "live").map(|terminal| (terminal.address.as_str(), terminal)).collect();
    let mut resolved = HashMap::new();
    let mut path = Vec::new();
    let mut yielded = HashSet::new();
    live_agents
        .filter_map(|mut agent| {
            let root = loop {
                let Some(address) = agent.parent_address() else { break Some(agent) };
                if let Some(&root) = resolved.get(address) {
                    break root;
                }
                let Some(&parent) = by_address.get(address) else { break None };
                if !parent.is_agent() {
                    break Some(agent);
                }
                // Until this path is resolved, revisiting this address means there is a cycle.
                resolved.insert(address, None);
                path.push(address);
                agent = parent;
            };
            for address in path.drain(..) {
                resolved.insert(address, root);
            }
            root.filter(|agent| yielded.insert(agent.address.as_str()))
        })
        .collect()
}

fn server_items(menu: &mut Menu, item: Option<&WorkItem>, binding: Option<&str>, can_start: bool) {
    let mut servers = item.into_iter().flat_map(|item| &item.servers);
    if let Some(url) = servers.clone().find_map(|t| t.urls().into_iter().next()) {
        menu.add(format!("open.url:{url}"), "Open dev server");
    }
    if servers.any(|t| t.labels.contains_key("hj-desk.server")) {
        if binding.is_none() {
            menu.add("server.stop-here", "Stop dev server");
        }
    } else {
        menu.add(format!("server.start{}", binding.unwrap_or("")), "Start dev server").disabled_if((!can_start).then_some("no dev server command configured"));
    }
}

fn view_pr_item(menu: &mut Menu, pr: &PullRequest) {
    menu.add(format!("open.url:{}", pr.url), format!("View pull request #{}", pr.id));
}

fn branch_pr_item(menu: &mut Menu, repo: &RepoEnv, name: &str, kind: &RefKind, item: Option<&WorkItem>, binding: &str) {
    if let Some(pr) = item.and_then(|item| item.prs.iter().find(|pr| matches!(pr.state, PrState::Open | PrState::Draft))) {
        view_pr_item(menu, pr);
    } else {
        menu.add(format!("pr.start{binding}"), format!("Create pull request to {}…", repo.base))
            .ask(pr_form(&repo.id, name, kind, &repo.base, item))
            .disabled_if(repo.forge.is_none().then_some("no Bitbucket or GitHub remote"));
    }
}

fn ticket_binding(repo: &str, branch: &str) -> String {
    format!(":{}", serde_json::json!([repo, branch]))
}

fn open_in_herdr_item(menu: &mut Menu, env: &Env, binding: &str, folder: Option<&Path>, terminal: Option<&Terminal>, label: &str) {
    let available = match terminal {
        Some(terminal) => herdr::tab_for_terminal(env.herdr_spaces, &terminal.address).is_some(),
        None => folder.and_then(|folder| worktree_focus(env, folder)).is_some(),
    };
    menu.add(format!("herdr.open{binding}"), label).disabled_if((!available).then_some("no Herdr tab for this Worktree"));
}

fn worktree_focus(env: &Env, folder: &Path) -> Option<Cmd> {
    let (owned, _, terminal, tab) = env
        .terminals
        .iter()
        .filter(|terminal| terminal.is_in(folder))
        .filter_map(|terminal| {
            let (space, tab) = herdr::tab_for_terminal(env.herdr_spaces, &terminal.address)?;
            let item = terminal_home(env.items, terminal).map(|index| &env.items[index]);
            if item.and_then(WorkItem::worktree_path).is_some_and(|path| path != folder) {
                return None;
            }
            let owned = item.is_some_and(|item| item.launch_labels(terminal).0);
            Some((owned, (tab.active, space.active), terminal, tab))
        })
        .max_by_key(|(owned, active, _, _)| (*owned, *active))?;
    Some(if owned { herdr::select_tab_cmd(&tab.id) } else { herdr::focus_terminal_cmd(&terminal.address) })
}

fn work_item_of<'a>(target: &Target, env: &'a Env) -> Option<&'a WorkItem> {
    match target {
        Target::Branch { repo, name, kind, .. } => {
            let branch = bare_branch(name, kind);
            env.items.iter().find(|item| &item.repo == repo && item.branch == branch)
        }
        Target::Worktree { repo, tree } => worktree_item(env, repo, &tree.path),
        _ => None,
    }
}

fn worktree_item<'a>(env: &'a Env, repo: &str, dir: &Path) -> Option<&'a WorkItem> {
    env.items.iter().find(|item| item.repo == repo && item.worktree_path().is_some_and(|path| path == dir))
}

fn bare_branch<'a>(name: &'a str, kind: &RefKind) -> &'a str {
    match kind {
        RefKind::Remote { remote } => name.strip_prefix(remote).and_then(|name| name.strip_prefix('/')).unwrap_or(name),
        RefKind::Local => name,
    }
}

fn subject_for_review(target: &Target, env: &Env) -> Option<(Subject, bool)> {
    let (repo, scope) = match target {
        Target::ReviewScope { subject, dirty } => return env.repo(&subject.repo).ok().map(|_| (subject.clone(), *dirty)),
        Target::Changes { dir } => {
            (env.repos.iter().find(|repo| repo.worktrees.iter().any(|tree| tree.path == *dir))?.id.as_str(), ScopeKey::Draft(dir.clone()))
        }
        Target::Worktree { repo, tree } => (repo.as_str(), ScopeKey::Draft(tree.path.clone())),
        Target::Branch { repo, name, .. } => {
            let base = env.repo(repo).ok()?.base.as_str();
            let base = work_item_of(target, env).and_then(|item| item.prs.iter().find(|pr| pr.state == PrState::Open)).map_or(base, |pr| &pr.target);
            (repo.as_str(), ScopeKey::Branch { tip_ref: name.clone(), base_ref: base.to_owned() })
        }
        Target::Commit { repo, sha, .. } => (repo.as_str(), ScopeKey::Commit(sha.clone())),
        Target::PullRequest { repo, pr } => (repo.as_str(), ScopeKey::Pr(pr.id)),
        _ => return None,
    };
    env.repo(repo).ok().map(|_| (Subject { repo: repo.into(), scope }, false))
}

fn review_agent_items(menu: &mut Menu, env: &Env, id: &str, label: &'static str, problem: Option<&str>) {
    if env.config.agents.is_empty() {
        menu.add(id, label).disabled_if(Some("no agent command in settings"));
        return;
    }
    for agent in &env.config.agents {
        let id = format!("{id}:{}", agent.name);
        if env.config.agents.len() == 1 {
            let text = if label == "Review with agent" { format!("Review with {}", agent.name) } else { label.to_owned() };
            menu.add(id, text).disabled_if(problem);
        } else {
            menu.add(id, &agent.name).under(label).disabled_if(problem);
        }
    }
}

fn review_scope_items(menu: &mut Menu, target: &Target, env: &Env) {
    if let Some((subject, dirty)) = subject_for_review(target, env) {
        review_agent_items(menu, env, "review.start", "Review with agent", None);
        if matches!(subject.scope, ScopeKey::Draft(_)) {
            review_agent_items(menu, env, "review.commit", "Commit with review", (!dirty).then_some("no uncommitted changes"));
        }
    }
}

#[cfg(feature = "test-support")]
thread_local! {
    static CROSS_LINK_SCANS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Link searches on this thread, for tests that drive real UI frames.
#[cfg(feature = "test-support")]
pub fn cross_link_scans() -> usize {
    CROSS_LINK_SCANS.with(std::cell::Cell::get)
}

fn pr_navigation_tickets(pr: &PullRequest, item: Option<&WorkItem>) -> Vec<TicketKey> {
    #[cfg(feature = "test-support")]
    CROSS_LINK_SCANS.with(|scans| scans.set(scans.get() + 1));
    let mut keys = Vec::new();
    for key in item.into_iter().flat_map(|item| item.tickets.iter().cloned()).chain(TicketKey::find_all(&pr.source)).chain(TicketKey::find_all(&pr.title)) {
        if !keys.contains(&key) {
            keys.push(key);
        }
    }
    keys
}

/// The Detail buttons and menu use the same availability rule for merge and approve.
pub fn pr_closed_problem(pr: &PullRequest) -> Option<&'static str> {
    (!matches!(pr.state, PrState::Open | PrState::Draft)).then_some("not open")
}

fn pr_work_item<'a>(env: &Env<'a>, repo: &str, pr: &PullRequest) -> Option<&'a WorkItem> {
    env.items.iter().find(|item| item.repo == repo && item.branch == pr.source)
}

fn ticket_navigation_prs<'a>(key: &TicketKey, env: &Env<'a>) -> Vec<(&'a str, &'a PullRequest)> {
    #[cfg(feature = "test-support")]
    CROSS_LINK_SCANS.with(|scans| scans.set(scans.get() + 1));
    // WorkItem::build attaches Forge PRs even when their sources have no Git ref.
    let mut prs: Vec<_> = env
        .items
        .iter()
        .flat_map(|item| {
            let linked = item.tickets.contains(key);
            item.prs.iter().filter(move |pr| linked || pr_navigation_tickets(pr, None).contains(key)).map(move |pr| (item.repo.as_str(), pr))
        })
        .collect();
    prs.sort_by_key(|(_, pr)| !matches!(pr.state, PrState::Open | PrState::Draft));
    let mut seen = HashSet::new();
    prs.retain(|(repo, pr)| seen.insert((*repo, pr.id)));
    prs
}

/// What a right-click on `target` offers, or what a drop offers.
pub fn menu(target: &Target, env: &Env) -> Vec<MenuItem> {
    let mut m = Menu::new();
    match target {
        Target::Attachment { file, image_ready } => {
            if attachment_url(file).is_some() {
                m.add("attachment.open", "Open in browser");
            }
            if *image_ready && file.can_preview() {
                m.add("attachment.copy", "Copy image");
                m.add("attachment.save", "Save image…");
            }
        }
        Target::Ticket { ticket, transitions } => {
            let items: Vec<&WorkItem> = env.items.iter().filter(|item| item.tickets.contains(&ticket.key)).collect();
            m.section("Agent & Workspace");
            let agents = ticket_parent_agents(items.iter().flat_map(|item| &item.agents), env.terminals);
            running_agent_items(&mut m, &agents);
            let linked = ticket_navigation_prs(&ticket.key, env);
            for (repo, pr) in &linked {
                let number = if linked.len() == 1 { format!("#{}", pr.id) } else { format!("#{} ({repo})", pr.id) };
                let label = if linked.len() == 1 { "View PR".to_owned() } else { format!("View PR {number}") };
                m.add(format!("view.pr:{repo}:{}", pr.id), label);
                m.add(format!("open.url:{}", pr.url), format!("Open {number} in browser"));
            }
            for item in &items {
                if let Some(tree) = &item.worktree {
                    let binding = ticket_binding(&item.repo, &item.branch);
                    open_in_herdr_item(&mut m, env, &binding, Some(&tree.path), None, &format!("Open {} in Herdr", item.branch));
                } else {
                    m.add(format!("work.checkout:{}:{}", item.repo, item.branch), format!("Checkout {} in {}", item.branch, item.repo));
                }
            }
            if let [item] = items.as_slice() {
                let binding = ticket_binding(&item.repo, &item.branch);
                if let Some(branch) = item.local.as_ref().or(item.remote.as_ref())
                    && let Ok(repo) = env.repo(&item.repo)
                {
                    if item.worktree_path().is_some() {
                        open_with_items(&mut m, env, &binding, Opened::Folder);
                        if repo.server.is_some() && branch.kind == RefKind::Local {
                            server_items(&mut m, Some(item), Some(&binding), true);
                        }
                    }
                    if !item.prs.iter().any(|pr| matches!(pr.state, PrState::Open | PrState::Draft)) {
                        branch_pr_item(&mut m, repo, &branch.name, &branch.kind, Some(item), &binding);
                    }
                }
            }
            start_items(&mut m, env, std::slice::from_ref(ticket), false, || items.iter().map(|item| item.repo.as_str()).collect());
            m.section("Ticket");
            for transition in transitions {
                m.add(format!("ticket.transition:{}", transition.id), format!("Move to {}", transition.to.name)).under("Status");
            }
            m.add("ticket.assign-me", "Assign to me");
            m.add("ticket.comment", "Add comment…").ask(vec![Field {
                key: "body".into(),
                label: "Comment".into(),
                kind: FieldKind::Multiline,
                initial: String::new(),
            }]);
            m.section("Open and copy");
            m.add("ticket.open", "Open in browser");
            m.add("ticket.copy-key", "Copy key");
            m.add("ticket.copy-link", "Copy link");
        }
        Target::Tickets { tickets } => {
            start_items(&mut m, env, tickets, true, || started_repos(env.items, tickets));
            m.sep();
            // A status name belongs to one project's workflow, so one move covers one project.
            let first =
                tickets.first().filter(|first| tickets.iter().all(|ticket| ticket.key.project() == first.key.project() && ticket.source == first.source));
            match first {
                Some(ticket) => {
                    let project = ticket.key.project();
                    let configured = ticket_project(env.config, ticket);
                    let start = configured.and_then(|p| p.on_start.as_deref()).unwrap_or_default();
                    let field = match configured.and_then(|_| env.statuses.get(project)).filter(|statuses| !statuses.is_empty()) {
                        Some(statuses) => {
                            let mut statuses: Vec<&Status> = statuses.iter().collect();
                            statuses.sort_by_key(|status| status.category);
                            let options: Vec<String> = statuses.iter().map(|status| status.name.clone()).collect();
                            let initial = options.iter().find(|name| *name == start).unwrap_or(&options[0]).clone();
                            choice("status", &format!("{project} status"), options, &initial)
                        }
                        None => text("status", &format!("{project} status name"), start),
                    };
                    m.add("tickets.status", "Move all to status…").ask(vec![field]);
                }
                None => {
                    m.add("tickets.status", "Move all to status…").disabled_if(Some("tick tickets of one project"));
                }
            }
            m.section("Open and copy");
            m.add("tickets.copy-keys", "Copy keys");
            m.add("tickets.copy-links", "Copy links").disabled_if(copyable_ticket_urls(tickets).next().is_none().then_some(NO_TICKET_LINKS));
        }
        Target::Branch { repo, name, kind, upstream, .. } => {
            let Ok(repo_env) = env.repo(repo) else {
                return m.items;
            };
            let is_local = *kind == RefKind::Local;
            let dir = repo_env.dir_of(name);
            let head = repo_env.head();
            let item = work_item_of(target, env);
            let folder = item.and_then(WorkItem::worktree_path).map(PathBuf::as_path).or(dir);
            m.section("Agent & Workspace");
            let agents: Vec<_> = item.into_iter().flat_map(|item| &item.agents).collect();
            running_agent_items(&mut m, &agents);
            agent_launch_items(&mut m, env, Some(name));
            if is_local {
                if let Some(dir) = dir {
                    let owner = item.filter(|item| item.worktree_path().is_some_and(|path| path == dir));
                    server_items(&mut m, owner, None, repo_env.server.is_some());
                } else {
                    let reason = if repo_env.server.is_some() { "create a worktree first" } else { "no dev server command configured" };
                    m.add("server.start", "Start dev server").disabled_if(Some(reason));
                }
            }
            branch_pr_item(&mut m, repo_env, name, kind, item, "");
            if folder.is_some() || item.is_some() {
                open_in_herdr_item(&mut m, env, "", folder, None, "Open in Herdr");
            }
            if folder.is_some() {
                open_with_items(&mut m, env, "", Opened::Folder);
            }
            if is_local && dir.is_none() {
                m.add("worktree.create", "Create worktree");
            }
            m.add("copy.name", "Copy branch name");
            m.section("Links");
            m.add("branch.open-forge", "Open on the host").disabled_if(repo_env.forge.is_none().then_some("no Bitbucket or GitHub remote"));
            ticket_links(&mut m, env, name);
            m.section("Git");
            m.add(DIFF_HEAD, repo_env.compare_head_label()).disabled_if(repo_env.comparison_head(name, kind).err());
            m.add("branch.diff-wip", "Compare with working directory");
            if is_local {
                m.add("branch.checkout", format!("Checkout {name}")).disabled_if(dir.map(|dir| local_checkout_blocker(repo_env.checkout_path(), dir)));
                m.add("branch.pull", "Pull (fast-forward only)").disabled_if(upstream.is_none().then_some("no upstream"));
                m.add("branch.push", if upstream.is_some() { "Push".to_owned() } else { "Push and set upstream".to_owned() });
                m.add("branch.set-upstream", "Set upstream…").ask(vec![branch_field(
                    "upstream",
                    "Upstream",
                    repo,
                    BranchScope::Remote,
                    upstream.clone().unwrap_or_else(|| format!("origin/{name}")),
                )]);
            } else {
                m.add("branch.checkout", format!("Checkout {name} as a local branch"));
            }
            if let Some(head) = head.filter(|head| *head != name) {
                m.add("branch.merge-into-head", format!("Merge {name} into {head}"));
                m.add("branch.rebase-head-onto", format!("Rebase {head} onto {name}"));
                m.add("branch.rebase-head-interactive", format!("Interactive rebase {head} onto {name} (in Herdr)"));
                m.add("branch.ff-head", format!("Fast-forward {head} to {name}"));
            }
            m.add("branch.create-here", "Create branch here…").ask(vec![text("name", "Branch name", ""), check("checkout", "Check it out", true)]);
            m.add("tag.create-here", "Create tag here…").ask(vec![text("name", "Tag name", ""), text("message", "Message (annotated when filled)", "")]);
            if is_local {
                m.add("branch.rename", "Rename…").ask(vec![text("name", "New name", name.clone())]);
            }
            m.add("branch.apply-patch", "Apply patch…").ask(vec![text("path", "Patch file", "")]);
            m.section("View and copy");
            m.add("view.hide", "Hide in graph");
            m.add("view.solo", "Solo in graph");
            m.add("copy.sha", "Copy commit sha");
            m.add("copy.link", "Copy link to branch").disabled_if(repo_env.forge.is_none().then_some("no Bitbucket or GitHub remote"));
            if folder.is_some() {
                m.add("copy.path", "Copy path");
            }
            review_scope_items(&mut m, target, env);
            m.section("Destructive");
            if is_local {
                m.add("branch.push-force", "Force push (with lease)").confirm(format!("Overwrite {name} on the remote with your local branch?"));
                if let Some(d) = dir.filter(|d| !repo_env.protects_checkout(d)) {
                    m.add("worktree.remove", "Remove worktree").confirm(format!("Remove the worktree at {}? The branch stays.", d.display()));
                }
                m.add("branch.delete", format!("Delete {name}"))
                    .confirm(format!("Delete the local branch {name}?"))
                    .disabled_if(dir.is_some().then_some("checked out; remove its worktree or switch away first"));
                m.add("branch.delete-force", format!("Delete {name} even if unmerged"))
                    .confirm(format!("Delete {name} and lose any commits that are only on it?"))
                    .disabled_if(dir.is_some().then_some("checked out; remove its worktree or switch away first"));
                if let Some(upstream) = upstream {
                    m.add("branch.delete-remote", format!("Delete {upstream}")).confirm(format!("Delete {upstream} on the remote?"));
                    m.add("branch.delete-both", format!("Delete {name} and {upstream}"))
                        .confirm(format!("Delete {name} here and {upstream} on the remote?"))
                        .disabled_if(dir.is_some().then_some("checked out; remove its worktree or switch away first"));
                }
            } else {
                m.add("branch.delete-remote", format!("Delete {name}")).confirm(format!("Delete {name} on the remote?"));
            }
        }
        Target::Commit { repo, sha, is_head, subject } => {
            let Ok(repo_env) = env.repo(repo) else {
                return m.items;
            };
            let head = repo_env.head().unwrap_or("HEAD");
            m.add("commit.checkout", "Checkout this commit (detached)");
            m.add("branch.create-here", "Create branch here…").ask(vec![text("name", "Branch name", ""), check("checkout", "Check it out", true)]);
            m.add("tag.create-here", "Create tag here…").ask(vec![text("name", "Tag name", ""), text("message", "Message (annotated when filled)", "")]);
            m.add("commit.worktree", "Create worktree from this commit…").ask(vec![text("name", "Branch name", "")]);
            m.sep();
            if *is_head {
                m.add("commit.reword", "Edit commit message…").ask(vec![Field {
                    key: "message".into(),
                    label: "Message".into(),
                    kind: FieldKind::Multiline,
                    initial: String::new(),
                }]);
            } else {
                m.add("commit.rebase-head-interactive", "Edit, squash, drop or move commits from here (in Herdr)");
            }
            m.add("commit.cherry-pick", format!("Cherry-pick onto {head}"));
            m.add("commit.revert", "Revert commit");
            m.add("commit.reset:soft", "Soft: keep all changes staged").under("Reset to this commit");
            m.add("commit.reset:mixed", "Mixed: keep changes unstaged").under("Reset to this commit");
            m.add("commit.reset:hard", "Hard: discard all changes")
                .under("Reset to this commit")
                .confirm(format!("Reset {head} to {} and discard every uncommitted change?", short(sha)));
            m.add("commit.rebase-head-onto", format!("Rebase {head} onto this commit"));
            m.sep();
            m.add("diff.open", "Show changes");
            m.add("commit.diff-wip", "Compare with working directory");
            m.add("commit.patch", "Create patch from commit");
            m.add("commit.open-forge", "Open on the host").disabled_if(repo_env.forge.is_none().then_some("no Bitbucket or GitHub remote"));
            ticket_links(&mut m, env, subject);
            m.add("copy.sha", "Copy commit sha");
            m.add("copy.subject", "Copy commit message");
            m.add("copy.link", "Copy link to this commit").disabled_if(repo_env.forge.is_none().then_some("no Bitbucket or GitHub remote"));
        }
        Target::Commits { repo, shas } => {
            if let Ok(repo) = env.repo(repo)
                && shas.len() >= 2
            {
                let head = repo.head().unwrap_or("HEAD");
                let count = shas.len();
                if count == 2 {
                    m.add("diff.open", "Compare commits");
                }
                m.add("commits.cherry-pick", format!("Cherry-pick {count} commits onto {head}…"))
                    .confirm(format!("Cherry-pick {count} commits onto {head}, oldest first?"))
                    .disabled_if(multi_cherry_pick_problem(repo, shas));
            }
        }
        Target::Tag { repo, name } => {
            let head = env.repo(repo).ok().and_then(RepoEnv::head).unwrap_or("HEAD");
            m.add("tag.checkout", format!("Checkout {name} (detached)"));
            m.add("branch.create-here", "Create branch here…").ask(vec![text("name", "Branch name", ""), check("checkout", "Check it out", true)]);
            m.add("commit.worktree", "Create worktree from this tag…").ask(vec![text("name", "Branch name", "")]);
            m.sep();
            m.add("branch.merge-into-head", format!("Merge {name} into {head}"));
            m.add("branch.rebase-head-onto", format!("Rebase {head} onto {name}"));
            m.add("branch.ff-head", format!("Fast-forward {head} to {name}"));
            m.add("commit.reset:soft", "Soft: keep all changes staged").under("Reset to this tag");
            m.add("commit.reset:mixed", "Mixed: keep changes unstaged").under("Reset to this tag");
            m.add("commit.reset:hard", "Hard: discard all changes")
                .under("Reset to this tag")
                .confirm(format!("Reset {head} to {name} and discard every uncommitted change?"));
            m.sep();
            m.add("tag.push", "Push tag");
            m.add("tag.annotate", format!("Annotate {name}…")).ask(vec![text("message", "Message", "")]);
            m.sep();
            m.add("tag.delete", format!("Delete {name} locally")).confirm(format!("Delete the tag {name}?"));
            m.add("tag.delete-remote", format!("Delete {name} on the remote")).confirm(format!("Delete the tag {name} on the remote?"));
            m.sep();
            m.add("view.hide", "Hide in graph");
            m.add("view.solo", "Solo in graph");
            m.add("copy.name", "Copy tag name");
        }
        Target::Stash { name, .. } => {
            m.add("stash.apply", "Apply stash");
            m.add("stash.pop", "Pop stash");
            m.add("stash.branch", "Create branch from stash…").ask(vec![text("name", "Branch name", "")]);
            m.add("stash.rename", "Edit stash message…").ask(vec![text("message", "Message", "")]);
            m.add("stash.drop", "Delete stash").confirm(format!("Delete {name}? Its changes are lost."));
        }
        Target::Worktree { repo, tree } => {
            m.section("Agent & Workspace");
            let item = work_item_of(target, env);
            let agents: Vec<_> = item.into_iter().flat_map(|item| &item.agents).collect();
            running_agent_items(&mut m, &agents);
            agent_launch_items(&mut m, env, tree.branch.as_deref());
            if let Ok(repo) = env.repo(repo) {
                server_items(&mut m, item, None, repo.server.is_some());
                if let Some(branch) = &tree.branch {
                    branch_pr_item(&mut m, repo, branch, &RefKind::Local, item, "");
                }
            }
            open_in_herdr_item(&mut m, env, "", Some(&tree.path), None, "Open in Herdr");
            open_with_items(&mut m, env, "", Opened::Folder);
            if tree.branch.is_some() {
                m.add("copy.name", "Copy branch name");
            }
            m.sep();
            if tree.locked {
                m.add("worktree.unlock", "Unlock worktree");
            } else {
                m.add("worktree.lock", "Lock worktree");
            }
            m.add("worktree.prune", "Prune stale worktree records");
            m.add("copy.path", "Copy path");
            review_scope_items(&mut m, target, env);
            m.section("Destructive");
            let why = (tree.is_main || env.repo(repo).is_ok_and(|repo| repo.protects_checkout(&tree.path))).then_some("the repository's own checkout");
            m.add("worktree.remove", "Remove worktree").confirm(format!("Remove the worktree at {}? The branch stays.", tree.path.display())).disabled_if(why);
            if let Some(branch) = &tree.branch {
                m.add("worktree.remove-branch", "Remove worktree and delete branch")
                    .confirm(format!("Remove the worktree and delete {branch}?"))
                    .disabled_if(why);
                m.add("worktree.remove-branch-remote", "Remove worktree and delete branch (local and remote)")
                    .confirm(format!("Remove the worktree, delete {branch} here and delete it on the remote?"))
                    .disabled_if(why);
            }
        }
        Target::File { path, staged, unstaged, .. } => {
            let conflicted = *unstaged == Some(Change::Conflicted);
            if conflicted {
                m.add("file.take:ours", "Resolve with ours");
                m.add("file.take:theirs", "Resolve with theirs");
                m.add("file.mark-resolved", "Mark resolved");
            } else {
                if unstaged.is_some() {
                    m.add("file.stage", "Stage file");
                }
                if staged.is_some() {
                    m.add("file.unstage", "Unstage file");
                }
                if unstaged.is_some() {
                    m.add("file.discard", "Discard changes").confirm(format!("Discard your changes to {path}? This cannot be undone."));
                }
                m.add("file.stash", "Stash this file");
                if matches!(unstaged, Some(Change::Modified)) {
                    m.add("file.stage-hunks", "Stage hunks or lines… (in Herdr)");
                    m.add("file.discard-hunks", "Discard hunks… (in Herdr)");
                }
                if matches!(staged, Some(Change::Modified)) {
                    m.add("file.unstage-hunks", "Unstage hunks… (in Herdr)");
                }
            }
            m.sep();
            m.add("file.ignore:file", format!("Ignore {path}")).under("Ignore");
            if let Some((_, ext)) = path.rsplit('/').next().unwrap_or(path).rsplit_once('.') {
                m.add("file.ignore:ext", format!("All files with the extension .{ext}")).under("Ignore");
            }
            if let Some((folder, _)) = path.rsplit_once('/') {
                m.add("file.ignore:dir", format!("All files in {folder}/")).under("Ignore");
            }
            m.add("diff.file", "View file");
            m.add("file.diff", "Diff (in Herdr)");
            m.add("file.history", "File history (in Herdr)");
            m.add("file.blame", "Blame (in Herdr)");
            m.add("file.patch", "Create patch from file changes");
            m.sep();
            open_with_items(&mut m, env, "", Opened::File);
            m.add("copy.path", "Copy path");
            m.add("file.delete", "Delete file").confirm(format!("Delete {path} from disk?"));
        }
        Target::CommitFile { sha, path, .. } => {
            m.add("diff.file", "View file");
            m.add("file.restore", format!("Restore {path} from this commit")).confirm(format!("Replace your {path} with the one from {}?", short(sha)));
            m.add("file.diff", "Diff (in Herdr)");
            m.add("file.history", "File history (in Herdr)");
            m.add("file.blame", "Blame (in Herdr)");
            m.sep();
            open_with_items(&mut m, env, "", Opened::File);
            m.add("copy.path", "Copy path");
        }
        Target::Repo { repo } => {
            let Ok(repo_env) = env.repo(repo) else {
                return m.items;
            };
            for (id, word, offer) in [("repo.undo", "Undo", &repo_env.undo.undo), ("repo.redo", "Redo", &repo_env.undo.redo)] {
                match offer {
                    undo::Offer::Ready { label, .. } => m.add(id, label.clone()),
                    undo::Offer::Not(why) => m.add(id, word).disabled_if(Some(why)),
                };
            }
            m.sep();
            let tracking = &repo_env.tracking;
            let pull = tracking.pull_problem();
            m.add("repo.fetch", "Fetch all remotes").disabled_if((*tracking == Tracking::NoRemote).then_some("no remote"));
            m.add("repo.pull:ff", "Pull (fast-forward if possible)").under("Pull").disabled_if(pull.as_deref());
            m.add("repo.pull:ff-only", "Pull (fast-forward only)").under("Pull").disabled_if(pull.as_deref());
            m.add("repo.pull:rebase", "Pull (rebase)").under("Pull").disabled_if(pull.as_deref());
            let push = if matches!(tracking, Tracking::Untracked(_)) { "Push and set upstream" } else { "Push" };
            m.add("repo.push", push).disabled_if(tracking.push_problem());
            m.sep();
            m.add("repo.branch", "Create branch…").ask(vec![text("name", "Branch name", ""), check("checkout", "Check it out", true)]);
            m.add("repo.stash", "Stash changes…").ask(vec![text("message", "Stash message", "")]);
            m.add("repo.stash-pop", "Pop the latest stash");
            m.add("repo.stash-apply", "Apply the latest stash");
            m.sep();
            m.add("remote.add", "Add a remote…").ask(vec![text("name", "Name", ""), text("url", "URL", "")]);
            m.add("worktree.prune", "Prune stale worktree records");
            m.add("repo.cleanup", format!("Delete local branches merged into {}", repo_env.base))
                .confirm(format!("Delete every local branch that is fully merged into {} and not checked out anywhere?", repo_env.base));
            m.sep();
            folder_items(&mut m, env, &repo_env.path);
        }
        Target::Remote { name, url, .. } => {
            m.add("remote.fetch", format!("Fetch {name}"));
            if let Some(forge) = ForgeRef::from_remote_url(url) {
                m.add(format!("open.url:{}", forge.home_url()), format!("View {name} in browser"));
            }
            m.add("copy.url", "Copy URL");
            m.sep();
            m.add("remote.edit", format!("Edit {name}…")).ask(vec![text("url", "URL", url.clone())]);
            m.add("remote.remove", format!("Remove {name}")).confirm(format!("Remove the remote {name}? Its remote branches disappear from this repository."));
        }
        Target::Changes { dir } => {
            let branch = env.repos.iter().flat_map(|r| &r.worktrees).find(|t| &t.path == dir).and_then(|t| t.branch.clone()).unwrap_or_default();
            m.add("diff.open", "Open Draft in Changes");
            m.add("changes.stage-all", "Stage all changes");
            m.add("changes.unstage-all", "Unstage all changes");
            m.add("changes.stash", "Stash all changes…").ask(vec![text("message", "Stash message", "")]);
            m.add("changes.discard-all", "Discard all changes").confirm("Discard every uncommitted change in this worktree? This cannot be undone.");
            m.sep();
            m.add("changes.generate-message", "Generate commit message")
                .disabled_if(env.config.commit.generator.is_empty().then_some("no generator command in settings"));
            m.add("changes.commit", "Commit…").ask(vec![
                Field {
                    key: "message".into(),
                    label: "Message".into(),
                    kind: FieldKind::Multiline,
                    initial: commit_template(&env.config.commit.template, &branch),
                },
                check("amend", "Amend previous commit", false),
                check("push", "Push after commit", env.config.commit.push_after),
                check("no_verify", "Skip git hooks", env.config.commit.skip_hooks),
            ]);
        }
        Target::PullRequests { prs } => {
            let agents = &env.config.agents;
            let problem = if prs.is_empty() {
                Some("No pull requests selected")
            } else if agents.is_empty() {
                Some("No Agent command in settings")
            } else {
                None
            };
            let label = if prs.len() == 1 { "Review 1 pull request…".into() } else { format!("Review {} pull requests…", prs.len()) };
            let item = m.add(REVIEW_PULL_REQUESTS, label).disabled_if(problem);
            if let Some(first) = agents.first() {
                item.ask(vec![choice("agent", "Agent", agents.iter().map(|agent| agent.name.clone()).collect(), &first.name)]);
            }
        }
        Target::PullRequest { repo, pr } => {
            for key in pr_navigation_tickets(pr, pr_work_item(env, repo, pr)) {
                m.add(format!("view.ticket:{key}"), format!("View Ticket ({key})"));
            }
            m.add(format!("open.url:{}", pr.url), "Open in browser");
            m.add("pr.copy-link", "Copy link");
            m.sep();
            let why = pr_closed_problem(pr);
            let open = why.is_none();
            m.add("pr.merge:merge", "Merge commit").under("Merge pull request").confirm(format!("Merge #{} into {}?", pr.id, pr.target)).disabled_if(why);
            m.add("pr.merge:squash", "Squash").under("Merge pull request").confirm(format!("Squash-merge #{} into {}?", pr.id, pr.target)).disabled_if(why);
            m.add("pr.merge:ff", "Fast-forward").under("Merge pull request").confirm(format!("Fast-forward {} to #{}?", pr.target, pr.id)).disabled_if(why);
            m.add("pr.approve", "Approve").disabled_if(why);
            m.add("pr.comment", "Add comment…").ask(vec![Field {
                key: "body".into(),
                label: "Comment".into(),
                kind: FieldKind::Multiline,
                initial: String::new(),
            }]);
            m.add("pr.decline", "Decline").confirm(format!("Decline pull request #{}?", pr.id)).disabled_if(why);
            m.add("pr.delete-branch", format!("Delete {} on the remote", pr.source))
                .confirm(format!("Delete {} on the remote?", pr.source))
                .disabled_if(open.then_some("the pull request is still open"));
            m.sep();
            let has_worktree = env.repo(repo).ok().and_then(|r| r.dir_of(&pr.source)).is_some();
            m.add("pr.checkout", format!("Checkout {}", pr.source)).disabled_if(has_worktree.then_some("checked out in a worktree"));
            if !has_worktree {
                m.add("pr.worktree", format!("Create worktree for {}", pr.source));
            }
            m.add("view.reveal", format!("Go to {} in graph", pr.source));
        }
        Target::Agent { terminal } => {
            open_in_herdr_item(&mut m, env, "", terminal.cwd.as_deref(), Some(terminal), "Open in Herdr");
            m.add(format!("agent.focus:{}", terminal.address), "Go to agent in Herdr");
            if matches!(terminal.status.as_deref(), Some("blocked" | "done")) {
                m.add(format!("agent.reply:{}", terminal.address), "Reply in one line…").ask(vec![text("text", "Reply", "")]);
            }
            m.add("agent.send", "Send a message…").ask(vec![Field {
                key: "text".into(),
                label: "Message".into(),
                kind: FieldKind::Multiline,
                initial: String::new(),
            }]);
            m.add("agent.interrupt", "Interrupt");
            m.sep();
            m.add("copy.address", "Copy address");
            m.add("agent.kill", "End agent").confirm(format!("End the agent in {}?", terminal.address));
        }
        Target::Server { terminal } => {
            for url in terminal.urls() {
                m.add(format!("open.url:{url}"), format!("Open {url}"));
            }
            m.add(format!("agent.focus:{}", terminal.address), "Go to server terminal in Herdr");
            m.add("copy.url", "Copy URL");
            m.add("server.stop", "Stop server");
        }
        Target::ReviewScope { .. } => {}
        Target::Review { record } => {
            m.add("review.open", "Show review");
            m.add("review.focus", "Go to review agent in Herdr").disabled_if(record.terminal.is_none().then_some("the review agent has stopped"));
            m.add("review.dismiss", "Dismiss review").disabled_if(match &record.state {
                review::State::Running { .. } => Some("the review agent is still running"),
                _ if record.owns_worktree && record.terminal.is_some() => Some("the review agent is still in the Worktree"),
                _ => None,
            });
        }
        Target::Drop { repo, dragged, onto } => {
            let Ok(repo_env) = env.repo(repo) else {
                return m.items;
            };
            let (from, to) = (dragged.label(), onto.label());
            if dragged != onto {
                m.add("drop.compare", format!("Compare {from} with {to}"));
                m.sep();
            }
            match (dragged, onto) {
                (RefTarget::Branch { kind: from_kind, .. }, RefTarget::Branch { kind: to_kind, .. }) => {
                    if *to_kind == RefKind::Local {
                        m.add("drop.merge", format!("Merge {from} into {to}"));
                        m.add("drop.ff", format!("Fast-forward {to} to {from}"));
                    }
                    if *from_kind == RefKind::Local {
                        m.add("drop.rebase", format!("Rebase {from} onto {to}"));
                        m.add("drop.rebase-interactive", format!("Interactive rebase {from} onto {to} (in Herdr)"));
                    }
                    m.sep();
                    m.add("drop.pr", format!("Start a pull request from {from} to {to}…"))
                        .ask(pr_form(repo, &from, from_kind, bare(&to, to_kind), None))
                        .disabled_if(repo_env.forge.is_none().then_some("no Bitbucket or GitHub remote"));
                    drop_pr_agent_items(&mut m, env, repo_env, &from, &to, to_kind);
                    if *from_kind == RefKind::Local && *to_kind != RefKind::Local {
                        m.add("drop.push", format!("Push {from} to {to}"));
                    }
                }
                (RefTarget::Commit { .. }, RefTarget::Branch { kind: RefKind::Local, .. }) => {
                    m.add("drop.cherry-pick", format!("Cherry-pick {from} onto {to}"));
                    m.add("drop.reset", format!("Reset {to} to {from}"))
                        .confirm(format!("Move {to} to {from}? Commits only on {to} stay reachable through the reflog."));
                }
                (RefTarget::Branch { kind: RefKind::Local, .. }, RefTarget::Commit { .. }) => {
                    m.add("drop.rebase", format!("Rebase {from} onto {to}"));
                    m.add("drop.reset", format!("Reset {from} to {to}")).confirm(format!("Move {from} to {to}?"));
                }
                _ => {}
            }
        }
    }
    if !matches!(target, Target::Branch { .. } | Target::Worktree { .. }) {
        review_scope_items(&mut m, target, env);
    }
    m.items
}

fn open_diff(scope: Scope, file: Option<&str>) -> Result<Vec<Step>> {
    Ok(vec![Step::View(ViewOp::Diff { scope, file: file.map(str::to_owned) })])
}

fn compare(new: &str, old: &str) -> Scope {
    Scope::Compare { old: Rev::Sha(old.to_owned()), new: Rev::Sha(new.to_owned()) }
}

fn compare_draft(sha: &str, main: &Path) -> Scope {
    Scope::Compare { old: Rev::Sha(sha.to_owned()), new: Rev::Worktree(main.to_owned()) }
}

fn bare<'a>(name: &'a str, kind: &RefKind) -> &'a str {
    match kind {
        RefKind::Local => name,
        RefKind::Remote { remote } => name.strip_prefix(remote.as_str()).and_then(|rest| rest.strip_prefix('/')).unwrap_or(name),
    }
}

/// The same availability check is used by menu, plan, and the Graph selection summary.
pub fn multi_cherry_pick_problem(repo: &RepoEnv, shas: &[String]) -> Option<&'static str> {
    if shas.len() < 2 {
        return Some("select at least two commits");
    }
    let Some(tree) = repo.configured_worktree().filter(|tree| tree.branch.is_some()) else {
        return Some("HEAD is detached");
    };
    shas.contains(&tree.sha).then_some("the selection includes HEAD")
}

fn pr_ticket_keys(source: &str, item: Option<&WorkItem>) -> Vec<TicketKey> {
    item.map(|item| item.tickets.clone()).unwrap_or_else(|| TicketKey::find_all(source))
}

fn pr_form(repo: &str, source: &str, kind: &RefKind, target: &str, item: Option<&WorkItem>) -> Vec<Field> {
    let source = bare(source, kind);
    let keys = pr_ticket_keys(source, item);
    let keys = keys.iter().map(TicketKey::as_str).collect::<Vec<_>>().join(", ");
    vec![
        text("title", "Title", if keys.is_empty() { source.to_owned() } else { format!("{keys} ") }),
        Field { key: "body".into(), label: "Description".into(), kind: FieldKind::Multiline, initial: String::new() },
        branch_field("target", "Target branch", repo, BranchScope::All, target),
        check("draft", "Open as draft", false),
    ]
}

/// Inputs for prefilling a Create pull request form, resolved from the same
/// branch/Work Item as the action. The caller supplies cached or local text.
pub struct PrTitle {
    pub repo: String,
    pub revision: String,
    keys: Vec<TicketKey>,
}

impl PrTitle {
    pub fn for_action(id: &str, target: &Target, env: &Env<'_>) -> Option<Self> {
        let (name, binding) = id.split_once(':').unwrap_or((id, ""));
        if name != "pr.start" {
            return None;
        }
        let (repo, source, revision, item) = match target {
            Target::Branch { repo, name, kind, sha, .. } => (repo.as_str(), bare(name, kind), sha.clone(), work_item_of(target, env)),
            Target::Worktree { repo, tree } => {
                let branch = tree.branch.as_deref()?;
                (repo.as_str(), branch, format!("refs/heads/{branch}"), worktree_item(env, repo, &tree.path))
            }
            Target::Ticket { ticket, .. } => {
                let (item, branch) = ticket_work_ref(env, ticket, binding).ok()?;
                (item.repo.as_str(), item.branch.as_str(), branch.sha.clone(), Some(item))
            }
            _ => return None,
        };
        let keys = match target {
            // This action was opened from one specific Ticket, even when its Work Item serves others.
            Target::Ticket { ticket, .. } => vec![ticket.key.clone()],
            _ => pr_ticket_keys(source, item),
        };
        Some(Self { repo: repo.to_owned(), revision, keys })
    }

    pub fn ticket_title<'t>(&self, lookup: impl Fn(&TicketKey) -> Option<&'t str>) -> Option<String> {
        self.keys.iter().find_map(|key| prefixed_pr_title(Some(key), lookup(key)?))
    }

    pub fn commit_title(&self, subject: &str) -> Option<String> {
        prefixed_pr_title(self.keys.first(), subject)
    }
}

#[cfg(test)]
#[test]
fn create_pull_request_title_prefers_ticket_then_commit() {
    let config = Config::default();
    let statuses = BTreeMap::new();
    let env = Env { config: &config, repos: &[], terminals: &[], herdr_spaces: &[], items: &[], statuses: &statuses, use_wt: false };
    let source = |name: &str| Target::Branch { repo: "shop".into(), name: name.into(), kind: RefKind::Local, upstream: None, sha: "abc123".into() };
    let title = PrTitle::for_action("pr.start", &source("feature/ABC-136-password-reset"), &env).unwrap();
    assert_eq!(title.revision, "abc123");
    assert_eq!(title.ticket_title(|key| (key.as_str() == "ABC-136").then_some("Fix password reset")), Some("ABC-136 Fix password reset".into()));
    assert_eq!(title.ticket_title(|_| None), None);
    assert_eq!(title.commit_title("Fix generated links"), Some("ABC-136 Fix generated links".into()));
    assert_eq!(title.commit_title("ABC-136 Fix generated links"), Some("ABC-136 Fix generated links".into()));
    assert_eq!(title.commit_title("ABC-1361 is another ticket"), Some("ABC-136 ABC-1361 is another ticket".into()));
    let no_ticket = PrTitle::for_action("pr.start", &source("feature/password-reset"), &env).unwrap();
    assert_eq!(no_ticket.commit_title("Fix generated links"), Some("Fix generated links".into()));
    assert_eq!(no_ticket.commit_title("  "), None);
}

#[cfg(test)]
#[test]
fn pr_title_does_not_duplicate_an_exact_bracketed_ticket_key() {
    let key = TicketKey::parse("ABC-136").unwrap();
    let title = |subject| prefixed_pr_title(Some(&key), subject).unwrap();
    assert_eq!(title("[ABC-136] Repair links"), "[ABC-136] Repair links");
    assert_eq!(title("[ABC-12, ABC-136] Repair links"), "[ABC-12, ABC-136] Repair links");
    assert_eq!(title("[ABC-1361] Repair links"), "ABC-136 [ABC-1361] Repair links");
}

fn prefixed_pr_title(key: Option<&TicketKey>, summary: &str) -> Option<String> {
    let summary = summary.trim();
    if summary.is_empty() {
        return None;
    }
    let Some(key) = key.map(TicketKey::as_str) else { return Some(summary.to_owned()) };
    let bracketed =
        summary.strip_prefix('[').and_then(|rest| rest.split_once(']')).is_some_and(|(prefix, _)| prefix.split(',').any(|token| token.trim() == key));
    if starts_with_commit_prefix(summary, key) || bracketed { Some(summary.to_owned()) } else { Some(format!("{key} {summary}")) }
}

/// A configured workflow applies only to the Tracker that owns that Project.
fn ticket_project<'a>(config: &'a Config, ticket: &Ticket) -> Option<&'a crate::config::Project> {
    match &ticket.source {
        Some(source) => config.desk(&source.desk)?.project(ticket.key.project()).filter(|project| project.tracker == source.id),
        None => config.project(ticket.key.project()),
    }
}

fn ticket_step(ticket: &Ticket, op: TicketOp) -> Step {
    Step::Ticket { source: ticket.source.clone(), op }
}

/// What starting work does to the tickets' statuses: one status when every
/// ticket moves to the same one, otherwise each project with its own.
fn start_label(config: &Config, tickets: &[Ticket]) -> Option<String> {
    let starts: Vec<Option<&str>> = tickets.iter().map(|t| ticket_project(config, t)?.on_start.as_deref()).collect();
    let first = starts.iter().copied().flatten().next()?;
    if starts.iter().all(|start| *start == Some(first)) {
        return Some(format!("Move {} to {first}", if tickets.len() == 1 { "the ticket" } else { "the tickets" }));
    }
    let mut projects: Vec<String> = Vec::new();
    for (ticket, start) in tickets.iter().zip(&starts) {
        let line = format!("{} to {}", ticket.key.project(), start.unwrap_or("no change"));
        if !projects.contains(&line) {
            projects.push(line);
        }
    }
    Some(format!("Move the tickets: {}", projects.join(", ")))
}

pub const DIFF_HEAD: &str = "branch.diff-head";
pub const START_WORK: &str = "work.start";
pub const START_AUTO: &str = "work.start-auto";
pub const REVIEW_PULL_REQUESTS: &str = "prs.review";
pub const START_REPO_PREFIX: &str = "repo:";

pub fn is_start_work(id: &str) -> bool {
    id.split(':').next() == Some(START_WORK)
}

/// The inline Start button needs this form only, not a Ticket context menu.
pub fn start_work_item(target: &Target, env: &Env) -> Option<MenuItem> {
    let (tickets, bulk) = match target {
        Target::Ticket { ticket, .. } => (std::slice::from_ref(ticket), false),
        Target::Tickets { tickets } => (tickets.as_slice(), true),
        _ => return None,
    };
    let mut menu = Menu::new();
    start_items(&mut menu, env, tickets, bulk, || started_repos(env.items, tickets));
    menu.items.pop()
}

pub fn start_repos<'a>(env: &'a Env<'_>, tickets: &[Ticket]) -> Vec<&'a RepoEnv> {
    env.config
        .repos
        .iter()
        .filter(|repo| {
            tickets.iter().any(|ticket| {
                repo.in_project(ticket.key.project())
                    && ticket.source.as_ref().is_none_or(|source| env.config.desk(&source.desk).is_some_and(|desk| repo.in_desk(desk)))
            })
        })
        .filter_map(|repo| env.repo(&repo.id).ok())
        .collect()
}

fn started_repos<'a>(items: impl IntoIterator<Item = &'a WorkItem>, tickets: &[Ticket]) -> HashSet<&'a str> {
    let keys = tickets.iter().map(|ticket| &ticket.key).collect::<HashSet<_>>();
    items.into_iter().filter(|item| item.tickets.iter().any(|key| keys.contains(key))).map(|item| item.repo.as_str()).collect()
}

#[cfg(test)]
#[test]
fn started_repo_membership_visits_each_work_item_once() {
    let items = (0..10)
        .map(|index| WorkItem {
            repo: format!("repo-{index}"),
            branch: format!("feature/ABC-{index}"),
            tickets: vec![TicketKey::parse(&format!("ABC-{index}")).unwrap()],
            local: None,
            remote: None,
            worktree: None,
            prs: vec![],
            agents: vec![],
            servers: vec![],
        })
        .collect::<Vec<_>>();
    let tickets = [crate::fixture::ticket("ABC-2", "First", "To Do", None), crate::fixture::ticket("ABC-5", "Second", "To Do", None)];
    let mut visits = 0;
    let started = started_repos(items.iter().cycle().take(10_000).inspect(|_| visits += 1), &tickets);
    assert_eq!(visits, 10_000);
    assert_eq!(started, HashSet::from(["repo-2", "repo-5"]));
}

fn start_items<'a>(menu: &mut Menu, env: &Env, tickets: &[Ticket], bulk: bool, started: impl FnOnce() -> HashSet<&'a str>) {
    let repos = start_repos(env, tickets);
    match repos.as_slice() {
        [] => {}
        [repo] => {
            let label =
                if bulk { format!("Start one branch for {} tickets in {}…", tickets.len(), repo.id) } else { format!("Start work in {}…", repo.id) };
            menu.add(format!("{START_WORK}:{}", repo.id), label).ask(start_form(env, &repos, tickets, &HashSet::new()));
        }
        _ => {
            let label = if bulk { format!("Start one branch for {} tickets…", tickets.len()) } else { "Start work in repositories…".into() };
            let started = started();
            let entry = menu.add(START_WORK, label).ask(start_form(env, &repos, tickets, &started));
            if repos.iter().all(|repo| started.contains(repo.id.as_str())) {
                entry.disabled_if(Some("Every mapped Repository already holds a Work Item for these Tickets"));
            }
        }
    }
}

fn start_form(env: &Env, repos: &[&RepoEnv], tickets: &[Ticket], started: &HashSet<&str>) -> Vec<Field> {
    let config = env.config;
    let keys: Vec<TicketKey> = tickets.iter().map(|t| t.key.clone()).collect();
    let title = tickets.first().map_or("", |t| t.title.as_str());
    let mut agents: Vec<_> = config.agents.iter().map(|agent| agent.name.clone()).filter(|name| name != "none").collect();
    agents.push("none".into());
    let preferred = config.last_start_agent.as_deref().unwrap_or("claude");
    let initial = if agents.iter().any(|name| name == preferred) || preferred.starts_with("preset:") {
        preferred
    } else if agents.iter().any(|name| name == "claude") {
        "claude"
    } else {
        agents.first().map_or("none", String::as_str)
    };
    let initial = initial.to_owned();
    let mut fields = vec![text("branch", "Branch name", config.branch.name(&keys, title))];
    if let [repo] = repos {
        let settings = config.repo(&repo.id);
        fields.push(branch_field("base", "Start from", &repo.id, BranchScope::All, &repo.base));
        fields.push(check("worktree", "Create a worktree for it", settings.is_none_or(|r| r.worktree)));
        if settings.is_some_and(|r| r.server.is_some()) {
            fields.push(check("server", "Start the dev server in the worktree", settings.is_some_and(|r| r.start_server)));
        }
    } else {
        let mut preset_repo_available = true;
        for repo in repos {
            let id = &repo.id;
            let field = format!("{START_REPO_PREFIX}{id}");
            if started.contains(id.as_str()) {
                fields.push(Field { kind: FieldKind::ReadOnlyCheck, ..check(field, &format!("{id} — already started"), false) });
                continue;
            }
            let settings = config.repo(id);
            fields.push(check(field, &format!("Start in {id}"), true));
            fields.push(branch_field(format!("base:{id}"), &format!("{id} — Start from"), id, BranchScope::All, &repo.base));
            fields.push(check(format!("worktree:{id}"), &format!("{id} — Create a worktree"), settings.is_none_or(|r| r.worktree)));
            if settings.is_some_and(|r| r.server.is_some()) {
                fields.push(check(format!("server:{id}"), &format!("{id} — Start server"), settings.is_some_and(|r| r.start_server)));
            }
            let agent = !initial.starts_with("preset:") || std::mem::take(&mut preset_repo_available);
            fields.push(check(format!("agent:{id}"), &format!("{id} — Start agent"), agent));
        }
    }
    if let Some(label) = start_label(config, tickets) {
        fields.push(check("status", &label, true));
    }
    fields.push(choice("agent", "Start in Herdr", agents, &initial));
    fields.push(Field { key: "task".into(), label: "Task for the agent".into(), kind: FieldKind::Multiline, initial: String::new() });
    fields
}

fn herdr_tab(dir: &Path, argv: &[&str]) -> Step {
    let mut cmd = Cmd::new("herdr-app").args(["do", "tab.new", "--folder"]).arg(dir.to_string_lossy());
    if !argv.is_empty() {
        cmd = cmd.arg("--argv").arg(serde_json::to_string(argv).unwrap_or_default());
    }
    Step::Run(cmd)
}

fn raise_herdr() -> Step {
    Step::Run(herdr::raise_cmd())
}

fn create_worktree(env: &Env, repo: &RepoEnv, branch: &str, base: Option<&str>) -> Step {
    if env.use_wt {
        let mut cmd = Cmd::new("wt").arg("-C").arg(repo.path.to_string_lossy()).arg("switch");
        if let Some(base) = base {
            cmd = cmd.args(["--create", branch, "--base", base]);
        } else {
            cmd = cmd.arg(branch);
        }
        Step::Run(cmd.args(["--no-cd", "--yes"]))
    } else {
        let dir = worktree_dir(repo, branch);
        let mut cmd = git(&repo.path).args(["worktree", "add"]);
        cmd = match base {
            Some(base) => cmd.arg("-b").arg(branch).arg(dir.to_string_lossy()).arg(base),
            None => cmd.arg(dir.to_string_lossy()).arg(branch),
        };
        Step::Run(cmd)
    }
}

/// Where a worktree goes without worktrunk: beside the repository.
pub fn worktree_dir(repo: &RepoEnv, branch: &str) -> PathBuf {
    let name = repo.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    repo.path.with_file_name(format!("{name}.worktrees")).join(crate::workitem::slug(branch, 80))
}

/// The dev server for one worktree, on the next free port.
pub fn server_step(env: &Env, repo: &RepoEnv, dir: &Path, branch: &str) -> Result<Step> {
    let in_use: Vec<&str> = env.terminals.iter().flat_map(Terminal::urls).collect();
    server_command(repo, dir, branch, &in_use, &mut HashSet::new()).map(Step::Run)
}

fn server_command(repo: &RepoEnv, dir: &Path, branch: &str, in_use: &[&str], reserved_ports: &mut HashSet<u16>) -> Result<Cmd> {
    let spec = repo.server.as_ref().ok_or_else(|| anyhow!("no dev server is set for {}", repo.id))?;
    let port = spec.free_port(in_use, reserved_ports).ok_or_else(|| anyhow!("no dev server port is available for {} at or above {}", repo.id, spec.port))?;
    reserved_ports.insert(port);
    let argv: Vec<String> = spec.argv.iter().map(|part| spec.fill(part, port, branch)).collect();
    let url = spec.fill(&spec.url, port, branch);
    Ok(herdr::run_server_cmd(&argv, dir, &url, branch))
}

fn planned_work_item(repo: &RepoEnv, branch: &str, tickets: Vec<TicketKey>, tree: Option<Worktree>) -> WorkItem {
    WorkItem {
        repo: repo.id.clone(),
        branch: branch.to_owned(),
        tickets,
        local: None,
        remote: None,
        worktree: tree,
        prs: vec![],
        agents: vec![],
        servers: vec![],
    }
}

fn open_in_herdr(target: &Target, env: &Env, param: &str) -> Result<Vec<Step>> {
    let folder = match target {
        Target::Agent { terminal } => {
            herdr::tab_for_terminal(env.herdr_spaces, &terminal.address).ok_or_else(|| anyhow!("no Herdr tab for this agent"))?;
            return Ok(herdr::focus_cmds(&terminal.address).into_iter().map(Step::Run).collect());
        }
        Target::Ticket { ticket, .. } => {
            let (repo, branch): (String, String) = serde_json::from_str(param)?;
            env.items
                .iter()
                .find(|item| item.repo == repo && item.branch == branch && item.tickets.contains(&ticket.key))
                .and_then(WorkItem::worktree_path)
                .cloned()
        }
        _ => work_item_of(target, env).and_then(WorkItem::worktree_path).cloned().or_else(|| folder_of(target, env)),
    };
    let focus = folder.as_deref().and_then(|folder| worktree_focus(env, folder)).ok_or_else(|| anyhow!("no Herdr tab for this Worktree"))?;
    Ok(vec![Step::Run(focus), raise_herdr()])
}

/// Focusing an unattached terminal leaves Herdr on whichever space happens to be active.
/// When the terminal belongs to a Repository with a Herdr space, adopt it into that space
/// and switch to it before focusing.
fn focus_agent_steps(address: &str, env: &Env) -> Vec<Step> {
    if !env.herdr_spaces.is_empty()
        && !terminal_or_ancestor_in_herdr(address, env)
        && let Some(terminal) = env.terminals.iter().find(|terminal| terminal.address == address)
        && let Some(space) = repository_space_for_terminal(terminal, env)
    {
        let mut cmds = Vec::new();
        if terminal.labels.get(herdr::SPACE_LABEL).map(String::as_str) != Some(space.id.as_str()) {
            cmds.push(herdr::label_space_cmd(address, &space.id));
        }
        cmds.push(herdr::select_space_cmd(&space.id));
        cmds.extend(herdr::focus_cmds(address));
        return cmds.into_iter().map(Step::Run).collect();
    }
    herdr::focus_cmds(address).into_iter().map(Step::Run).collect()
}

fn terminal_or_ancestor_in_herdr(address: &str, env: &Env) -> bool {
    let mut seen = HashSet::new();
    let mut current = Some(address);
    while let Some(addr) = current
        && seen.insert(addr)
    {
        if herdr::tab_for_terminal(env.herdr_spaces, addr).is_some() {
            return true;
        }
        current = env.terminals.iter().find(|terminal| terminal.address == addr).and_then(Terminal::parent_address);
    }
    false
}

fn repository_space_for_terminal<'a>(terminal: &Terminal, env: &'a Env) -> Option<&'a herdr::Space> {
    let repo = terminal_home(env.items, terminal).and_then(|index| env.repo(&env.items[index].repo).ok()).or_else(|| {
        env.repos.iter().find(|repo| terminal.is_in(&repo.path) || repo.worktrees.iter().any(|tree| !tree.prunable && terminal.is_in(&tree.path)))
    })?;
    let main = repo.worktrees.iter().find(|tree| tree.is_main).map_or(repo.path.as_path(), |tree| tree.path.as_path());
    let mut roots: Vec<&Path> = vec![main, repo.path.as_path()];
    if let Some(cwd) = terminal.cwd.as_deref() {
        roots.push(cwd);
    }
    roots.extend(repo.worktrees.iter().filter(|tree| !tree.prunable).map(|tree| tree.path.as_path()));
    herdr::space_for_repository(env.herdr_spaces, env.terminals, &repo.id, main, &roots)
}

/// The steps that carry out a menu item. `answers` holds the item's form.
fn agent_send(address: &str, message: &str, force: bool) -> Cmd {
    let cmd = Cmd::new("hc").arg("send");
    let cmd = if force { cmd.arg("--force") } else { cmd };
    cmd.args(["--", address, message])
}

/// Comment requests only have local Herdr destinations, never a Tracker or Forge operation.
pub enum CommentHerdrDestination<'a> {
    Running(&'a Terminal),
    New { agent: &'a StartAgent, repository: &'a Path, item: Option<&'a WorkItem> },
}

pub fn can_send_to_running_agent(terminal: &Terminal) -> bool {
    terminal.is_handoff_agent() && matches!(terminal.status.as_deref(), Some("idle" | "done" | "working"))
}

pub fn send_to_running_agent(runner: &dyn crate::run::Runner, terminal: &Terminal, message: &str) -> Result<()> {
    ensure!(can_send_to_running_agent(terminal), "This Agent is no longer available to receive the message");
    ensure!(!message.trim().is_empty() && !message.contains('\0'), "Enter a message without NUL characters");
    agent_send(&terminal.address, message, false).display_as("send the message in Herdr").private_output().run_for_report(runner)?;
    Ok(())
}

pub fn dispatch_comment_herdr(
    runner: &dyn crate::run::Runner,
    destination: CommentHerdrDestination<'_>,
    context: &herdr::CommentContext,
) -> Result<Vec<String>> {
    ensure!(!context.packet.is_empty() && context.packet.len() <= herdr::COMMENT_CONTEXT_MAX_BYTES, "Invalid comment context size");
    let mut warnings = Vec::new();
    match destination {
        CommentHerdrDestination::Running(terminal) => send_to_running_agent(runner, terminal, &context.packet)?,
        CommentHerdrDestination::New { agent, repository, item } => {
            let cwd = item.and_then(WorkItem::worktree_path).map_or(repository, PathBuf::as_path);
            match agent {
                StartAgent::Single(spec) => {
                    let started = if let Some(item) = item.filter(|item| item.worktree_path().is_some()) {
                        let trees = crate::git::worktrees(runner, repository).unwrap_or_default();
                        let main = trees.iter().find(|tree| tree.is_main).map_or(repository, |tree| tree.path.as_path());
                        let roots = herdr::RepositoryWorktrees { main, trees: &trees };
                        herdr::start(runner, spec, roots, item, &mut herdr::SpaceChoice::default(), || context.packet.clone()).map(|_| ())
                    } else {
                        herdr::run_agent_cmd(spec, cwd, &context.packet, &[])
                            .display_as("start an Agent in Herdr")
                            .private_output()
                            .run_for_report(runner)
                            .map(|_| ())
                    };
                    // The launcher may return part of the task in an error. Keep the packet out of the Footer.
                    started.map_err(|_| anyhow!("Could not start {} in Herdr; check Herdr before retrying", spec.name))?;
                }
                StartAgent::Preset(preset) => {
                    ensure!(valid_team_preset(preset), "Invalid hc-team preset ID");
                    let trees = crate::git::worktrees(runner, repository).unwrap_or_default();
                    let main = trees.iter().find(|tree| tree.is_main).map_or(repository, |tree| tree.path.as_path());
                    let roots = herdr::RepositoryWorktrees { main, trees: &trees };
                    let repo_name = item.map(|item| item.repo.as_str()).or_else(|| main.file_name().and_then(|name| name.to_str())).unwrap_or("repository");
                    crate::exec::start_preset_in(
                        runner,
                        preset,
                        roots,
                        repo_name,
                        cwd,
                        item,
                        &mut herdr::SpaceChoice::default(),
                        &context.packet,
                        &mut warnings,
                    )?;
                }
            }
        }
    }
    Ok(warnings)
}

fn valid_team_preset(preset: &str) -> bool {
    preset.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric) && preset.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
}

fn ticket_work_ref<'a>(env: &'a Env<'_>, ticket: &Ticket, binding: &str) -> Result<(&'a WorkItem, &'a Branch)> {
    let (repo, branch): (String, String) = serde_json::from_str(binding)?;
    env.items
        .iter()
        .find(|item| item.repo == repo && item.branch == branch && item.tickets.contains(&ticket.key))
        .and_then(|item| Some((item, item.local.as_ref().or(item.remote.as_ref())?)))
        .ok_or_else(|| anyhow!("{branch} is no longer a Work Item for {}", ticket.key))
}

pub fn plan(id: &str, target: &Target, answers: &Answers, env: &Env) -> Result<Vec<Step>> {
    let (name, param) = id.split_once(':').unwrap_or((id, ""));
    if id == START_AUTO
        && let Target::Tickets { tickets } = target
    {
        let input = serde_json::from_str(required(answers, "request", "Start with Agent settings")?)?;
        let work = plan_auto_work(env, tickets, &input)?;
        if let Some(existing) = work.blocking_existing_branch() {
            bail!("Branch {} already exists; use the existing branch instead", existing.branch);
        }
        return Ok(vec![Step::StartAuto(Box::new(work))]);
    }

    if matches!(name, "review.start" | "review.commit") {
        let (subject, dirty) = subject_for_review(target, env).ok_or_else(|| anyhow!("This target cannot be reviewed"))?;
        let agent = env.config.agents.iter().find(|agent| agent.name == param).ok_or_else(|| anyhow!("no agent command in settings"))?;
        let commit = name == "review.commit";
        if commit && (!matches!(subject.scope, ScopeKey::Draft(_)) || !dirty) {
            bail!("no uncommitted changes");
        }
        return Ok(vec![Step::View(ViewOp::Review(ReviewView::Start { subject, agent: agent.clone(), commit }))]);
    }
    if let Target::Review { record } = target {
        let item = menu(target, env).into_iter().find(|item| item.id == id).ok_or_else(|| anyhow!("Action is no longer available"))?;
        if let Some(reason) = item.disabled {
            bail!("{reason}");
        }
        let intent = match name {
            "review.open" => ReviewView::Open(record.id.clone()),
            "review.focus" => ReviewView::Focus(record.id.clone()),
            "review.dismiss" => ReviewView::Dismiss(record.id.clone()),
            _ => return unknown(id),
        };
        return Ok(vec![Step::View(ViewOp::Review(intent))]);
    }

    // Actions that do not depend on the kind of target.
    let view_ref = match target {
        Target::Branch { name, .. } | Target::Tag { name, .. } => Some(name.clone()),
        Target::PullRequest { pr, .. } => Some(pr.source.clone()),
        _ => None,
    };
    match (name, view_ref) {
        ("view.hide", Some(rev)) => return Ok(vec![Step::View(ViewOp::Hide(rev))]),
        ("view.solo", Some(rev)) => return Ok(vec![Step::View(ViewOp::Solo(rev))]),
        ("view.reveal", Some(rev)) => return Ok(vec![Step::View(ViewOp::Reveal(rev))]),
        _ => {}
    }
    match name {
        START_WITH_AGENT => {
            let start = BranchStart::of(target, env).ok_or_else(|| anyhow!("Start with Agent needs a branch"))?;
            return Ok(vec![Step::View(ViewOp::StartWithAgent(start))]);
        }
        GIT_AGENT => return git_agent::plan(target, env, param, answer(answers, "request")),
        "herdr.open" => return open_in_herdr(target, env, param),
        "open.url" => return Ok(vec![open_url(param)]),
        "agent.focus" => {
            return Ok(focus_agent_steps(param, env));
        }
        "agent.ask" => {
            let terminal = env.terminals.iter().find(|t| t.address == param && t.is_agent()).ok_or_else(|| anyhow!("no agent {param:?}"))?;
            if terminal.status.as_deref() == Some("blocked") {
                bail!("{ASK_AGENT_BLOCKED}");
            }
            let message = required(answers, "text", "a message")?;
            return Ok(vec![Step::Run(agent_send(param, message, false))]);
        }
        "agent.reply" => {
            let Target::Agent { terminal } = target else { return unknown(id) };
            if terminal.address != param {
                return unknown(id);
            }
            // The form holds the original target; only the current snapshot may authorize force.
            let current = env.terminals.iter().find(|terminal| terminal.address == param && terminal.is_agent());
            let force = match current.and_then(|terminal| terminal.status.as_deref()) {
                Some("blocked") => true,
                Some("done") => false,
                Some(_) => bail!("The agent is no longer blocked or done"),
                None => bail!("No live agent at {param}"),
            };
            let message = required(answers, "text", "a reply")?;
            if message.contains(['\r', '\n']) {
                bail!("Enter one line");
            }
            let cmd = agent_send(param, message, force).display_as(format!("reply to {param}")).private_output();
            return Ok(vec![Step::Run(cmd)]);
        }
        _ => {}
    }
    if let Target::Ticket { ticket, .. } = target
        && matches!(name, "open.editor" | "open.herdr" | "open.finder" | "server.start" | "pr.start")
    {
        let (command, _) = id.split_once(":[").ok_or_else(|| anyhow!("choose a Work Item for this ticket"))?;
        let (item, branch) = ticket_work_ref(env, ticket, &id[command.len() + 1..])?;
        let branch = Target::Branch {
            repo: item.repo.clone(),
            name: branch.name.clone(),
            kind: branch.kind.clone(),
            upstream: branch.upstream.clone(),
            sha: branch.sha.clone(),
        };
        return plan(command, &branch, answers, env);
    }
    if let Some(dir) = folder_of(target, env) {
        match name {
            "open.editor" => {
                let editor = env.config.editors.iter().find(|e| e.name == param).ok_or_else(|| anyhow!("no editor {param:?}"))?;
                let path = path_of(target, &dir);
                return Ok(vec![Step::Run(Cmd::new("open").args(["-a", &editor.app]).arg(path.to_string_lossy()))]);
            }
            "open.finder" => {
                let path = path_of(target, &dir);
                return Ok(vec![Step::Run(Cmd::new("open").arg("-R").arg(path.to_string_lossy()))]);
            }
            "open.default" => {
                return Ok(vec![Step::Run(Cmd::new("open").arg(path_of(target, &dir).to_string_lossy()))]);
            }
            "open.herdr" => return Ok(vec![herdr_tab(&dir, &[]), raise_herdr()]),
            "copy.path" => {
                let path = path_of(target, &dir);
                return Ok(vec![copy(path.to_string_lossy())]);
            }
            _ => {}
        }
    }

    match target {
        Target::ReviewScope { .. } | Target::Review { .. } => unknown(id),
        Target::Ticket { .. } if name == "work.checkout" => {
            let (repo, branch) = param.split_once(':').ok_or_else(|| anyhow!("{id} needs a repository and a branch"))?;
            Ok(vec![Step::Run(git(&env.repo(repo)?.path).args(["checkout", branch]))])
        }
        Target::Repo { repo } => {
            let repo_env = env.repo(repo)?;
            let run = |args: &[&str]| Step::Run(git(&repo_env.path).args(args.iter().copied()));
            match name {
                "repo.undo" | "repo.redo" => match if name == "repo.undo" { &repo_env.undo.undo } else { &repo_env.undo.redo } {
                    undo::Offer::Ready { cmd, .. } => Ok(vec![Step::Run(cmd.clone())]),
                    undo::Offer::Not(why) => bail!("{why}"),
                },
                "repo.fetch" => Ok(vec![run(&["fetch", "--all", "--prune"])]),
                "repo.pull" => Ok(vec![match param {
                    "ff" => run(&["pull", "--ff", "--no-rebase"]),
                    "ff-only" => run(&["pull", "--ff-only"]),
                    "rebase" => run(&["pull", "--rebase"]),
                    _ => return unknown(id),
                }]),
                "repo.push" => Ok(vec![run(&["push", "--set-upstream", "origin", "HEAD"])]),
                "repo.branch" => create_branch(&repo_env.path, "HEAD", answers),
                "repo.stash" => Ok(vec![match answer(answers, "message") {
                    "" => run(&["stash", "push", "--include-untracked"]),
                    message => run(&["stash", "push", "--include-untracked", "-m", message]),
                }]),
                "repo.stash-pop" => Ok(vec![run(&["stash", "pop"])]),
                "repo.stash-apply" => Ok(vec![run(&["stash", "apply"])]),
                "remote.add" => Ok(vec![run(&["remote", "add", required(answers, "name", "a remote name")?, required(answers, "url", "a URL")?]), run(&["fetch", answer(answers, "name")])]),
                "worktree.prune" => Ok(vec![run(&["worktree", "prune"])]),
                // Branches checked out in a worktree are left alone; `-d` refuses unmerged ones.
                "repo.cleanup" => Ok(vec![Step::Run(
                    Cmd::new("sh")
                        .args(["-c", r#"git for-each-ref --format='%(refname:short)%09%(worktreepath)' --merged "$1" refs/heads | awk -F'\t' -v base="$1" '$2 == "" && $1 != base { print $1 }' | xargs -n1 git branch -d"#, "sh", &repo_env.base])
                        .cwd(&repo_env.path),
                )]),
                _ => unknown(id),
            }
        }
        Target::Remote { repo, name: remote, url } => {
            let repo_env = env.repo(repo)?;
            let run = |args: &[&str]| Step::Run(git(&repo_env.path).args(args.iter().copied()));
            match name {
                "remote.fetch" => Ok(vec![run(&["fetch", "--prune", remote])]),
                "remote.edit" => Ok(vec![run(&["remote", "set-url", remote, required(answers, "url", "a URL")?])]),
                "remote.remove" => Ok(vec![run(&["remote", "remove", remote])]),
                "copy.url" => Ok(vec![copy(url)]),
                _ => unknown(id),
            }
        }
        Target::CommitFile { repo, sha, path } => {
            let dir = &env.repo(repo)?.path;
            match name {
                "file.restore" => Ok(vec![Step::Run(git(dir).args(["restore", "--source", sha, "--", path]))]),
                "diff.file" => open_diff(Scope::Commit { sha: sha.clone() }, Some(path)),
                "file.diff" => Ok(vec![herdr_tab(dir, &["git", "show", sha, "--", path]), raise_herdr()]),
                "file.history" => Ok(vec![herdr_tab(dir, &["git", "log", "--follow", "-p", sha, "--", path]), raise_herdr()]),
                "file.blame" => Ok(vec![herdr_tab(dir, &["git", "blame", sha, "--", path]), raise_herdr()]),
                _ => unknown(id),
            }
        }
        Target::Attachment { file, image_ready } => match name {
            "attachment.open" => Ok(vec![open_url(attachment_url(file).ok_or_else(|| anyhow!("Attachment has no browser link"))?)]),
            "attachment.copy" if *image_ready && file.can_preview() => Ok(vec![Step::View(ViewOp::CopyImage(file.clone()))]),
            "attachment.save" if *image_ready && file.can_preview() => Ok(vec![Step::View(ViewOp::SaveImage(file.clone()))]),
            _ => unknown(id),
        },
        Target::Ticket { ticket, .. } => match name {
            "view.pr" => {
                let Some((repo, number)) = param.rsplit_once(':') else { return unknown(id) };
                let pr_id = number.parse::<u64>()?;
                if !ticket_navigation_prs(&ticket.key, env).iter().any(|(linked_repo, pr)| *linked_repo == repo && pr.id == pr_id) {
                    return unknown(id);
                }
                Ok(vec![Step::View(ViewOp::ShowPr { repo: repo.to_owned(), id: pr_id })])
            }
            "ticket.open" => Ok(vec![open_url(&ticket.url)]),
            "ticket.copy-key" => Ok(vec![copy(ticket.key.as_str())]),
            "ticket.copy-link" => Ok(vec![copy(&ticket.url)]),
            "ticket.transition" => Ok(vec![ticket_step(ticket, TicketOp::Transition { key: ticket.key.clone(), id: param.to_owned() })]),
            "ticket.assign-me" => Ok(vec![ticket_step(ticket, TicketOp::AssignToMe { key: ticket.key.clone() })]),
            "ticket.comment" => {
                let extras: CommentExtras = answers.get("comment-extras").map(|json| serde_json::from_str(json)).transpose()?.unwrap_or_default();
                let raw = answers.get("body").map_or("", String::as_str);
                if extras.attachments.is_empty() {
                    required(answers, "body", "a comment")?;
                }
                anyhow::ensure!(extras.attachments.len() <= COMMENT_ATTACHMENT_COUNT, "Too many attachments");
                // Keep original byte coordinates for structured mentions.
                let body = if extras.mentions.is_empty() { raw.trim() } else { raw };
                Ok(vec![ticket_step(ticket, TicketOp::Comment { key: ticket.key.clone(), body: body.to_owned(), extras })])
            }
            "work.start" => start_work(env, param, std::slice::from_ref(ticket), answers),
            _ => unknown(id),
        },
        Target::Tickets { tickets } => match name {
            "work.start" => start_work(env, param, tickets, answers),
            "tickets.status" => {
                let status = required(answers, "status", "a status name")?;
                Ok(tickets.iter().map(|t| ticket_step(t, TicketOp::TransitionTo { key: t.key.clone(), status: status.to_owned() })).collect())
            }
            "tickets.copy-keys" => Ok(vec![copy(tickets.iter().map(|t| t.key.as_str()).collect::<Vec<_>>().join(", "))]),
            "tickets.copy-links" => {
                let links = copyable_ticket_urls(tickets).collect::<Vec<_>>();
                anyhow::ensure!(!links.is_empty(), NO_TICKET_LINKS);
                Ok(vec![copy(links.join(", "))])
            }
            _ => unknown(id),
        },
        Target::Branch { repo, name: branch, kind, upstream, sha } => {
            let repo_env = env.repo(repo)?;
            let main = &repo_env.path;
            let dir = repo_env.dir_of(branch);
            let run_in = |dir: &Path, args: &[&str]| Step::Run(git(dir).args(args.iter().copied()));
            let short_name = bare(branch, kind);
            match name {
                "branch.checkout" => match kind {
                    RefKind::Local => Ok(vec![run_in(main, &["checkout", branch])]),
                    RefKind::Remote { .. } if work_item_of(target, env).is_some_and(|item| item.local.is_some()) => {
                        // Preserve the existing branch and its upstream. Don't guess if it disappeared.
                        Ok(vec![run_in(main, &["switch", "--no-guess", "--", short_name])])
                    }
                    RefKind::Remote { .. } => {
                        // Git's bare-name DWIM can choose checkout.defaultRemote instead of this ref.
                        let selected = format!("refs/remotes/{branch}");
                        Ok(vec![run_in(main, &["checkout", "-b", short_name, "--track", &selected])])
                    }
                },
                "branch.pull" => Ok(vec![match dir {
                    Some(dir) => run_in(dir, &["pull", "--ff-only"]),
                    None => {
                        let (remote, remote_branch) = upstream.as_deref().and_then(|u| u.split_once('/')).ok_or_else(|| anyhow!("{branch} has no upstream"))?;
                        run_in(main, &["fetch", remote, &format!("{remote_branch}:{branch}")])
                    }
                }]),
                "branch.push" => Ok(vec![if upstream.is_some() {
                    run_in(main, &["push", "origin", branch])
                } else {
                    run_in(main, &["push", "--set-upstream", "origin", branch])
                }]),
                "branch.push-force" => Ok(vec![run_in(main, &["push", "--force-with-lease", "origin", branch])]),
                "branch.set-upstream" => Ok(vec![run_in(main, &["branch", "--set-upstream-to", required(answers, "upstream", "an upstream")?, branch])]),
                "branch.merge-into-head" => Ok(vec![run_in(main, &["merge", "--no-edit", branch])]),
                "branch.rebase-head-onto" => Ok(vec![run_in(main, &["rebase", branch])]),
                "branch.rebase-head-interactive" => Ok(vec![herdr_tab(main, &["git", "rebase", "-i", branch]), raise_herdr()]),
                "branch.ff-head" => Ok(vec![run_in(main, &["merge", "--ff-only", branch])]),
                "branch.open-forge" => Ok(vec![open_url(repo_env.forge.as_ref().ok_or_else(|| anyhow!("no host"))?.branch_url(short_name))]),
                "pr.start" => start_pr(env, repo_env, short_name, *kind == RefKind::Local, answers),
                "worktree.create" => Ok(vec![create_worktree(env, repo_env, branch, None)]),
                "worktree.remove" => remove_worktree(env, repo_env, dir.ok_or_else(|| anyhow!("{branch} has no worktree"))?, branch),
                "server.start" => Ok(vec![server_step(env, repo_env, dir.ok_or_else(|| anyhow!("{branch} has no worktree"))?, branch)?]),
                "server.stop-here" => Ok(stop_servers(env, repo, dir.ok_or_else(|| anyhow!("{branch} has no worktree"))?)),
                "branch.create-here" => create_branch(main, branch, answers),
                "tag.create-here" => create_tag(main, branch, answers),
                "branch.rename" => {
                    let new = required(answers, "name", "a branch name")?;
                    if let Some(problem) = branch_name_problem(new) {
                        bail!(problem);
                    }
                    Ok(vec![run_in(main, &["branch", "-m", branch, new])])
                }
                "branch.delete" => Ok(vec![run_in(main, &["branch", "-d", branch])]),
                "branch.delete-force" => Ok(vec![run_in(main, &["branch", "-D", branch])]),
                "branch.delete-remote" => {
                    let full = match kind {
                        RefKind::Local => upstream.as_deref().ok_or_else(|| anyhow!("{branch} has no upstream"))?,
                        RefKind::Remote { .. } => branch.as_str(),
                    };
                    let (remote, remote_branch) = full.split_once('/').ok_or_else(|| anyhow!("{full} names no remote"))?;
                    Ok(vec![run_in(main, &["push", remote, "--delete", remote_branch])])
                }
                "branch.delete-both" => {
                    let (remote, remote_branch) = upstream.as_deref().and_then(|u| u.split_once('/')).ok_or_else(|| anyhow!("{branch} has no upstream"))?;
                    Ok(vec![run_in(main, &["branch", "-D", branch]), run_in(main, &["push", remote, "--delete", remote_branch])])
                }
                "branch.apply-patch" => Ok(vec![run_in(dir.unwrap_or(main), &["apply", required(answers, "path", "a patch file")?])]),
                DIFF_HEAD => {
                    let head = repo_env.comparison_head(branch, kind).map_err(anyhow::Error::msg)?;
                    let old = BranchTip { branch: head.branch.clone().map(|name| (name, RefKind::Local)), sha: head.sha.clone() };
                    let new = BranchTip { branch: Some((branch.clone(), kind.clone())), sha: sha.clone() };
                    open_diff(Scope::BranchTips { old, new }, None)
                }
                "branch.diff-wip" => open_diff(compare_draft(sha, main), None),
                "copy.name" => Ok(vec![copy(branch.as_str())]),
                "copy.sha" => Ok(vec![copy(sha.as_str())]),
                "copy.link" => Ok(vec![copy(repo_env.forge.as_ref().ok_or_else(|| anyhow!("no host"))?.branch_url(short_name))]),
                _ => unknown(id),
            }
        }
        Target::Commit { repo, sha, subject, .. } => {
            let repo_env = env.repo(repo)?;
            let main = &repo_env.path;
            let run = |args: &[&str]| Step::Run(git(main).args(args.iter().copied()));
            match name {
                "commit.checkout" => Ok(vec![run(&["checkout", "--detach", sha])]),
                "branch.create-here" => create_branch(main, sha, answers),
                "tag.create-here" => create_tag(main, sha, answers),
                "commit.cherry-pick" => Ok(vec![run(&["cherry-pick", sha])]),
                "commit.revert" => Ok(vec![run(&["revert", "--no-edit", sha])]),
                "commit.reset" if matches!(param, "soft" | "mixed" | "hard") => Ok(vec![run(&["reset", &format!("--{param}"), sha])]),
                "commit.rebase-head-interactive" => Ok(vec![herdr_tab(main, &["git", "rebase", "-i", &format!("{sha}^")]), raise_herdr()]),
                "commit.rebase-head-onto" => Ok(vec![run(&["rebase", sha])]),
                "commit.reword" => Ok(vec![run(&["commit", "--amend", "--only", "-m", required(answers, "message", "a commit message")?])]),
                "commit.worktree" => worktree_at(repo_env, sha, answers),
                "diff.open" => open_diff(Scope::Commit { sha: sha.clone() }, None),
                "commit.diff-wip" => open_diff(compare_draft(sha, main), None),
                "copy.link" => Ok(vec![copy(repo_env.forge.as_ref().ok_or_else(|| anyhow!("no host"))?.commit_url(sha))]),
                "commit.patch" => Ok(vec![run(&["format-patch", "-1", sha, "-o", &main.to_string_lossy()])]),
                "commit.open-forge" => Ok(vec![open_url(repo_env.forge.as_ref().ok_or_else(|| anyhow!("no host"))?.commit_url(sha))]),
                "copy.sha" => Ok(vec![copy(sha.as_str())]),
                "copy.subject" => Ok(vec![copy(subject.as_str())]),
                _ => unknown(id),
            }
        }
        Target::Commits { repo, shas } => {
            let repo = env.repo(repo)?;
            if name == "diff.open"
                && let [new, old] = shas.as_ref()
            {
                return open_diff(compare(new, old), None);
            }
            match name {
                "commits.cherry-pick" => {
                    if let Some(reason) = multi_cherry_pick_problem(repo, shas) {
                        bail!("{reason}");
                    }
                    let cmd = git(&repo.path).args(["cherry-pick", "--"]).args(shas.iter().rev().map(String::as_str));
                    Ok(vec![Step::Run(cmd)])
                }
                _ => unknown(id),
            }
        }
        Target::Tag { repo, name: tag } => {
            let repo_env = env.repo(repo)?;
            let main = &repo_env.path;
            let run = |args: &[&str]| Step::Run(git(main).args(args.iter().copied()));
            let rev = format!("refs/tags/{tag}");
            match name {
                "branch.merge-into-head" => Ok(vec![run(&["merge", "--no-edit", &rev])]),
                "branch.rebase-head-onto" => Ok(vec![run(&["rebase", &rev])]),
                "branch.ff-head" => Ok(vec![run(&["merge", "--ff-only", &rev])]),
                "commit.reset" if matches!(param, "soft" | "mixed" | "hard") => Ok(vec![run(&["reset", &format!("--{param}"), &rev])]),
                "commit.worktree" => worktree_at(repo_env, &rev, answers),
                // Re-tags the same commit with a message, which makes the tag annotated.
                "tag.annotate" => Ok(vec![run(&["tag", "--force", "-a", tag, "-m", required(answers, "message", "a message")?, &format!("{rev}^{{}}")])]),
                "tag.checkout" => Ok(vec![run(&["checkout", "--detach", &format!("refs/tags/{tag}")])]),
                "branch.create-here" => create_branch(main, &format!("refs/tags/{tag}"), answers),
                "tag.push" => Ok(vec![run(&["push", "origin", &format!("refs/tags/{tag}")])]),
                "tag.delete" => Ok(vec![run(&["tag", "-d", tag])]),
                "tag.delete-remote" => Ok(vec![run(&["push", "origin", "--delete", &format!("refs/tags/{tag}")])]),
                "copy.name" => Ok(vec![copy(tag.as_str())]),
                _ => unknown(id),
            }
        }
        Target::Stash { repo, name: stash } => {
            let main = &env.repo(repo)?.path;
            let run = |args: &[&str]| Step::Run(git(main).args(args.iter().copied()));
            match name {
                "stash.apply" => Ok(vec![run(&["stash", "apply", stash])]),
                "stash.pop" => Ok(vec![run(&["stash", "pop", stash])]),
                "stash.drop" => Ok(vec![run(&["stash", "drop", stash])]),
                "stash.branch" => Ok(vec![run(&["stash", "branch", required(answers, "name", "a branch name")?, stash])]),
                // A stash has no rename: drop the entry and store the same commit again under the new message.
                "stash.rename" => Ok(vec![Step::Run(
                    Cmd::new("sh")
                        .args([
                            "-c",
                            r#"sha=$(git rev-parse "$1") && git stash drop --quiet "$1" && git stash store -m "$2" "$sha""#,
                            "sh",
                            stash,
                            required(answers, "message", "a message")?,
                        ])
                        .cwd(main),
                )]),
                _ => unknown(id),
            }
        }
        Target::Worktree { repo, tree } => {
            let repo_env = env.repo(repo)?;
            let path = tree.path.to_string_lossy();
            let branch = tree.branch.as_deref().unwrap_or("");
            match name {
                "copy.name" if !branch.is_empty() => Ok(vec![copy(branch)]),
                "server.start" => Ok(vec![server_step(env, repo_env, &tree.path, branch)?]),
                "pr.start" if tree.branch.is_some() => start_pr(env, repo_env, branch, true, answers),
                "server.stop-here" => Ok(stop_servers(env, repo, &tree.path)),
                "worktree.lock" => Ok(vec![Step::Run(git(&repo_env.path).args(["worktree", "lock", &path]))]),
                "worktree.unlock" => Ok(vec![Step::Run(git(&repo_env.path).args(["worktree", "unlock", &path]))]),
                "worktree.remove" => remove_worktree(env, repo_env, &tree.path, branch),
                "worktree.remove-branch" | "worktree.remove-branch-remote" if !branch.is_empty() => {
                    let mut steps = remove_worktree(env, repo_env, &tree.path, branch)?;
                    steps.push(Step::Run(git(&repo_env.path).args(["branch", "-D", branch])));
                    if name == "worktree.remove-branch-remote" {
                        steps.push(Step::Run(git(&repo_env.path).args(["push", "origin", "--delete", branch])));
                    }
                    Ok(steps)
                }
                "worktree.prune" => Ok(vec![Step::Run(git(&repo_env.path).args(["worktree", "prune"]))]),
                _ => unknown(id),
            }
        }
        Target::File { dir, path, unstaged, .. } => {
            let run = |args: &[&str]| Step::Run(git(dir).args(args.iter().copied()));
            match name {
                "file.stage" | "file.mark-resolved" => Ok(vec![run(&["add", "--", path])]),
                "file.unstage" => Ok(vec![run(&["restore", "--staged", "--", path])]),
                "file.discard" => {
                    Ok(vec![if *unstaged == Some(Change::Untracked) { run(&["clean", "-f", "--", path]) } else { run(&["restore", "--", path]) }])
                }
                "file.take" if matches!(param, "ours" | "theirs") => Ok(vec![run(&["checkout", &format!("--{param}"), "--", path]), run(&["add", "--", path])]),
                "file.stash" => Ok(vec![run(&["stash", "push", "--include-untracked", "--", path])]),
                "file.ignore" => {
                    let file = path.rsplit('/').next().unwrap_or(path);
                    let pattern = match param {
                        "ext" => format!("*.{}", file.rsplit_once('.').ok_or_else(|| anyhow!("{path} has no extension"))?.1),
                        "dir" => format!("/{}/", path.rsplit_once('/').ok_or_else(|| anyhow!("{path} is not in a folder"))?.0),
                        _ => format!("/{path}"),
                    };
                    Ok(vec![Step::Run(Cmd::new("sh").args(["-c", r#"printf '%s\n' "$1" >> .gitignore"#, "sh", &pattern]).cwd(dir))])
                }
                "file.stage-hunks" => Ok(vec![herdr_tab(dir, &["git", "add", "-p", "--", path]), raise_herdr()]),
                "file.unstage-hunks" => Ok(vec![herdr_tab(dir, &["git", "restore", "--staged", "-p", "--", path]), raise_herdr()]),
                "file.discard-hunks" => Ok(vec![herdr_tab(dir, &["git", "restore", "-p", "--", path]), raise_herdr()]),
                "diff.file" => open_diff(Scope::Draft { dir: dir.clone() }, Some(path)),
                "file.diff" => Ok(vec![herdr_tab(dir, &["git", "diff", "HEAD", "--", path]), raise_herdr()]),
                "file.patch" => Ok(vec![Step::Run(
                    Cmd::new("sh").args(["-c", r#"git diff HEAD -- "$1" > "$2""#, "sh", path, &format!("{}.patch", path.replace('/', "-"))]).cwd(dir),
                )]),
                "file.history" => Ok(vec![herdr_tab(dir, &["git", "log", "--follow", "-p", "--", path]), raise_herdr()]),
                "file.blame" => Ok(vec![herdr_tab(dir, &["git", "blame", "--", path]), raise_herdr()]),
                "file.delete" => Ok(vec![Step::Run(Cmd::new("rm").arg("--").arg(dir.join(path).to_string_lossy()))]),
                _ => unknown(id),
            }
        }
        Target::Changes { dir } => {
            let run = |args: &[&str]| Step::Run(git(dir).args(args.iter().copied()));
            match name {
                "diff.open" => open_diff(Scope::Draft { dir: dir.clone() }, None),
                "changes.stage-all" => Ok(vec![run(&["add", "--all"])]),
                "changes.unstage-all" => Ok(vec![run(&["reset", "--quiet"])]),
                "changes.discard-all" => Ok(vec![run(&["reset", "--hard"]), run(&["clean", "-fd"])]),
                "changes.stash" => Ok(vec![match answer(answers, "message") {
                    "" => run(&["stash", "push", "--include-untracked"]),
                    message => run(&["stash", "push", "--include-untracked", "-m", message]),
                }]),
                // The generator reads the staged diff on stdin; its answer comes back as the report's output.
                "changes.generate-message" => {
                    let commit = &env.config.commit;
                    if commit.generator.is_empty() {
                        bail!("no generator command in settings");
                    }
                    let branch = branch_of(target, env).unwrap_or_default();
                    let template = &commit.template;
                    let key_prefix = commit_key_prefix(template, &branch);
                    let key_prefix =
                        key_prefix.filter(|prefix| answers.get("summary").is_none_or(|summary| starts_with_commit_prefix(summary, prefix))).unwrap_or_default();
                    let mut prompt = "Write a git commit message for the staged diff on stdin. One summary line of at most 72 characters, then a blank line and a short body only when the change needs one. Print only the message.".to_owned();
                    if !key_prefix.is_empty() {
                        prompt.push_str(&format!(" Start the summary with: {key_prefix}"));
                    }
                    if !commit.instructions.is_empty() {
                        prompt.push_str(&format!(" {}", commit.instructions));
                    }
                    let script = r#"git diff --cached --quiet && { echo "nothing is staged" >&2; exit 1; }; git diff --cached | "$@""#;
                    let cmd = Cmd::new("sh").args(["-c", script, "sh"]).args(commit.generator.iter().map(String::as_str)).arg(prompt).cwd(dir);
                    Ok(vec![Step::GenerateMessage { cmd, key_prefix }])
                }
                "changes.commit" => {
                    let message = required(answers, "message", "a commit message")?;
                    let mut args = vec!["commit", "-m", message];
                    if checked(answers, "amend") {
                        args.push("--amend");
                    }
                    if checked(answers, "no_verify") {
                        args.push("--no-verify");
                    }
                    let mut steps = vec![run(&args)];
                    if checked(answers, "push") {
                        steps.push(run(&["push", "--set-upstream", "origin", "HEAD"]));
                    }
                    Ok(steps)
                }
                _ => unknown(id),
            }
        }
        Target::PullRequests { prs } if id == REVIEW_PULL_REQUESTS => {
            let agent = required(answers, "agent", "an Agent")?;
            let agent = env.config.agents.iter().find(|configured| configured.name == agent).ok_or_else(|| anyhow!("No such Agent in settings"))?;
            anyhow::ensure!(!prs.is_empty(), "No pull requests selected");
            let mut seen = HashSet::new();
            let mut subjects = Vec::with_capacity(prs.len());
            for (repo, pr) in prs {
                env.repo(repo)?;
                anyhow::ensure!(matches!(pr.state, PrState::Open | PrState::Draft), "Pull request #{} is no longer open", pr.id);
                anyhow::ensure!(seen.insert((repo, pr.id)), "Pull request #{} appears twice", pr.id);
                subjects.push(Subject { repo: repo.clone(), scope: ScopeKey::Pr(pr.id) });
            }
            Ok(vec![Step::View(ViewOp::Review(ReviewView::StartBatch { subjects, agent: agent.clone() }))])
        }
        Target::PullRequests { .. } => unknown(id),
        Target::PullRequest { repo, pr } => {
            let repo_env = env.repo(repo)?;
            let forge = |op| Step::Forge { repo: repo.clone(), op };
            match name {
                "view.ticket" => {
                    let Some(key) = TicketKey::parse(param) else { return unknown(id) };
                    if !pr_navigation_tickets(pr, pr_work_item(env, repo, pr)).contains(&key) {
                        return unknown(id);
                    }
                    Ok(vec![Step::View(ViewOp::ShowTicket(key))])
                }
                "pr.copy-link" => Ok(vec![copy(&pr.url)]),
                "pr.merge" => {
                    let strategy = match param {
                        "merge" => MergeStrategy::Merge,
                        "squash" => MergeStrategy::Squash,
                        "ff" => MergeStrategy::FastForward,
                        _ => return unknown(id),
                    };
                    Ok(vec![forge(ForgeOp::Merge { id: pr.id, strategy })])
                }
                "pr.approve" => Ok(vec![forge(ForgeOp::Approve { id: pr.id })]),
                "pr.decline" => Ok(vec![forge(ForgeOp::Decline { id: pr.id })]),
                "pr.delete-branch" => Ok(vec![Step::Run(git(&repo_env.path).args(["push", "origin", "--delete", &pr.source]))]),
                "pr.comment" => Ok(vec![forge(ForgeOp::Comment { id: pr.id, body: required(answers, "body", "a comment")?.to_owned() })]),
                "pr.checkout" => Ok(vec![
                    Step::Run(git(&repo_env.path).args(["fetch", "origin", &pr.source])),
                    Step::Run(git(&repo_env.path).args(["checkout", &pr.source])),
                ]),
                "pr.worktree" => {
                    Ok(vec![Step::Run(git(&repo_env.path).args(["fetch", "origin", &pr.source])), create_worktree(env, repo_env, &pr.source, None)])
                }
                _ => unknown(id),
            }
        }
        Target::Agent { terminal } => match name {
            "agent.send" => Ok(vec![Step::Run(agent_send(&terminal.address, required(answers, "text", "a message")?, false))]),
            "agent.interrupt" => Ok(vec![Step::Run(Cmd::new("hc").args(["interrupt", &terminal.address]))]),
            "agent.kill" => Ok(vec![Step::Run(Cmd::new("hc").args(["kill", &terminal.address]))]),
            "copy.address" => Ok(vec![copy(&terminal.address)]),
            _ => unknown(id),
        },
        Target::Server { terminal } => match name {
            "copy.url" => Ok(vec![copy(terminal.urls().first().copied().unwrap_or(""))]),
            "server.stop" => Ok(vec![Step::Run(Cmd::new("hc").args(["kill", &terminal.address]))]),
            _ => unknown(id),
        },
        Target::Drop { repo, dragged, onto } => {
            let repo_env = env.repo(repo)?;
            let main = &repo_env.path;
            // Work on a branch happens where it is checked out; otherwise the
            // repository's own checkout switches to it first.
            let on_branch = |branch: &str, args: &[&str]| -> Vec<Step> {
                match repo_env.dir_of(branch) {
                    Some(dir) => vec![Step::Run(git(dir).args(args.iter().copied()))],
                    None => vec![Step::Run(git(main).args(["checkout", branch])), Step::Run(git(main).args(args.iter().copied()))],
                }
            };
            let (from, to) = (dragged.rev(), onto.rev());
            match (name, dragged, onto) {
                ("drop.compare", _, _) if dragged != onto => open_diff(compare(from, to), None),
                ("drop.merge", _, RefTarget::Branch { kind: RefKind::Local, .. }) => Ok(on_branch(to, &["merge", "--no-edit", from])),
                ("drop.ff", _, RefTarget::Branch { kind: RefKind::Local, .. }) => Ok(match repo_env.dir_of(to) {
                    Some(dir) => vec![Step::Run(git(dir).args(["merge", "--ff-only", from]))],
                    // A branch nobody has checked out moves without touching any folder.
                    None => vec![Step::Run(git(main).args(["fetch", ".", &format!("{from}:{to}")]))],
                }),
                ("drop.rebase", RefTarget::Branch { kind: RefKind::Local, .. }, _) => Ok(on_branch(from, &["rebase", to])),
                ("drop.rebase-interactive", RefTarget::Branch { kind: RefKind::Local, .. }, _) => {
                    let dir = repo_env.dir_of(from).unwrap_or(main);
                    let mut steps = if repo_env.dir_of(from).is_none() { vec![Step::Run(git(main).args(["checkout", from]))] } else { Vec::new() };
                    steps.extend([herdr_tab(dir, &["git", "rebase", "-i", to]), raise_herdr()]);
                    Ok(steps)
                }
                ("drop.pr", RefTarget::Branch { kind: from_kind, .. }, RefTarget::Branch { .. }) => {
                    start_pr(env, repo_env, bare(from, from_kind), *from_kind == RefKind::Local, answers)
                }
                (DROP_PR_AGENT, RefTarget::Branch { kind: from_kind, .. }, RefTarget::Branch { kind: to_kind, .. }) => {
                    git_agent::plan_drop_pr(env, repo_env, (from, from_kind), (to, to_kind), answers, param)
                }
                ("drop.push", RefTarget::Branch { kind: RefKind::Local, .. }, RefTarget::Branch { kind: RefKind::Remote { remote }, name }) => {
                    let remote_branch = bare(name, &RefKind::Remote { remote: remote.clone() });
                    Ok(vec![Step::Run(git(main).args(["push", remote, &format!("{from}:{remote_branch}")]))])
                }
                ("drop.cherry-pick", RefTarget::Commit { .. }, RefTarget::Branch { kind: RefKind::Local, .. }) => Ok(on_branch(to, &["cherry-pick", from])),
                ("drop.reset", RefTarget::Commit { .. }, RefTarget::Branch { kind: RefKind::Local, .. }) => Ok(move_branch(repo_env, to, from)),
                ("drop.reset", RefTarget::Branch { kind: RefKind::Local, .. }, RefTarget::Commit { .. }) => Ok(move_branch(repo_env, from, to)),
                _ => unknown(id),
            }
        }
    }
}

fn unknown(id: &str) -> Result<Vec<Step>> {
    bail!("no action {id:?} for this target")
}

/// Points a branch at a commit: a hard reset where it is checked out, else a ref move.
fn move_branch(repo: &RepoEnv, branch: &str, rev: &str) -> Vec<Step> {
    match repo.dir_of(branch) {
        Some(dir) => vec![Step::Run(git(dir).args(["reset", "--keep", rev]))],
        None => vec![Step::Run(git(&repo.path).args(["branch", "--force", branch, rev]))],
    }
}

fn create_branch(repo: &Path, at: &str, answers: &Answers) -> Result<Vec<Step>> {
    let name = required(answers, "name", "a branch name")?;
    if let Some(problem) = branch_name_problem(name) {
        bail!(problem);
    }
    Ok(vec![Step::Run(if checked(answers, "checkout") { git(repo).args(["checkout", "-b", name, at]) } else { git(repo).args(["branch", name, at]) })])
}

fn create_tag(repo: &Path, at: &str, answers: &Answers) -> Result<Vec<Step>> {
    let name = required(answers, "name", "a tag name")?;
    Ok(vec![Step::Run(match answer(answers, "message") {
        "" => git(repo).args(["tag", name, at]),
        message => git(repo).args(["tag", "-a", name, "-m", message, at]),
    })])
}

fn start_pr(env: &Env, repo: &RepoEnv, source: &str, push_first: bool, answers: &Answers) -> Result<Vec<Step>> {
    let new = NewPullRequest {
        title: required(answers, "title", "a title")?.to_owned(),
        body: answer(answers, "body").to_owned(),
        source: source.to_owned(),
        target: required(answers, "target", "a target branch")?.to_owned(),
        draft: checked(answers, "draft"),
    };
    let mut steps = Vec::new();
    if push_first {
        steps.push(Step::Run(git(&repo.path).args(["push", "--set-upstream", "origin", source])));
    }
    steps.push(Step::Forge { repo: repo.id.clone(), op: ForgeOp::Create(new) });
    steps.extend(TicketKey::find_all(source).into_iter().filter_map(|key| {
        let status = env.config.pr_status(&key)?.to_owned();
        Some(Step::Ticket { source: None, op: TicketOp::TransitionTo { key, status } })
    }));
    Ok(steps)
}

fn remove_worktree(env: &Env, repo: &RepoEnv, dir: &Path, branch: &str) -> Result<Vec<Step>> {
    if repo.protects_checkout(dir) {
        bail!("the repository's own checkout cannot be removed");
    }
    let mut steps = stop_servers(env, &repo.id, dir);
    steps.push(Step::Run(if env.use_wt && !branch.is_empty() {
        Cmd::new("wt").arg("-C").arg(repo.path.to_string_lossy()).args(["remove", branch, "--no-delete-branch", "--foreground", "--yes"])
    } else {
        // No --force: git refuses when the worktree holds uncommitted work.
        git(&repo.path).args(["worktree", "remove"]).arg(dir.to_string_lossy())
    }));
    Ok(steps)
}

fn stop_servers(env: &Env, repo: &str, dir: &Path) -> Vec<Step> {
    worktree_item(env, repo, dir)
        .into_iter()
        .flat_map(|item| &item.servers)
        .filter(|t| t.labels.contains_key("hj-desk.server"))
        .map(|t| Step::Run(Cmd::new("hc").args(["kill", &t.address])))
        .collect()
}

struct StartChoice<'a> {
    repo: &'a RepoEnv,
    base: &'a str,
    worktree: bool,
    server: bool,
    agent: bool,
}

fn start_choices<'a>(env: &'a Env<'_>, repo: &str, tickets: &[Ticket], answers: &'a Answers) -> Result<Vec<StartChoice<'a>>> {
    if !repo.is_empty() {
        let repo = env.repo(repo)?;
        let base = answers.get("base").filter(|base| !base.is_empty()).unwrap_or(&repo.base);
        return Ok(vec![StartChoice { repo, base, worktree: checked(answers, "worktree"), server: checked(answers, "server"), agent: true }]);
    }
    let repos = start_repos(env, tickets);
    for (key, value) in answers {
        if let Some(id) = key.strip_prefix(START_REPO_PREFIX)
            && value == "true"
            && !repos.iter().any(|repo| repo.id == id)
        {
            bail!("Repository {id} is no longer available for these Tickets");
        }
    }
    let started = started_repos(env.items, tickets);
    let mut choices = Vec::new();
    for repo in repos {
        let id = &repo.id;
        if !checked(answers, &format!("{START_REPO_PREFIX}{id}")) {
            continue;
        }
        if started.contains(id.as_str()) {
            bail!("Repository {id} already holds a Work Item for these Tickets");
        }
        let base = answers.get(&format!("base:{id}")).filter(|base| !base.is_empty()).unwrap_or(&repo.base);
        choices.push(StartChoice {
            repo,
            base,
            worktree: checked(answers, &format!("worktree:{id}")),
            server: checked(answers, &format!("server:{id}")),
            agent: checked(answers, &format!("agent:{id}")),
        });
    }
    if choices.is_empty() {
        bail!("Choose a Repository to start work in");
    }
    Ok(choices)
}

/// Prepare every branch before moving a Ticket or starting a Server or Agent.
fn start_work(env: &Env, repo: &str, tickets: &[Ticket], answers: &Answers) -> Result<Vec<Step>> {
    let choices = start_choices(env, repo, tickets, answers)?;
    let branch = required(answers, "branch", "a branch name")?;
    if let Some(problem) = branch_name_problem(branch) {
        bail!(problem);
    }
    let agent = match answer(answers, "agent") {
        "" | "none" => None,
        name if name.starts_with("preset:") => {
            let preset = &name["preset:".len()..];
            if !valid_team_preset(preset) {
                bail!("Invalid hc-team preset ID");
            }
            Some(StartAgent::Preset(preset.to_owned()))
        }
        name => Some(StartAgent::Single(env.config.agents.iter().find(|a| a.name == name).cloned().ok_or_else(|| anyhow!("no agent {name:?}"))?)),
    };
    if matches!(agent, Some(StartAgent::Preset(_))) && choices.iter().filter(|choice| choice.agent).count() != 1 {
        bail!("An hc-team preset needs the Agent checked in exactly one Repository");
    }
    let mut steps = Vec::new();
    for choice in &choices {
        if choice.repo.forge.is_some() {
            steps.push(Step::Run(git(&choice.repo.path).args(["fetch", "--quiet", "origin"])));
        }
    }
    for choice in &choices {
        steps.push(if choice.worktree {
            create_worktree(env, choice.repo, branch, Some(choice.base))
        } else {
            Step::Run(git(&choice.repo.path).args(["checkout", "-b", branch, choice.base]))
        });
    }
    if checked(answers, "status") {
        steps.extend(tickets.iter().filter_map(|t| {
            let status = ticket_project(env.config, t)?.on_start.clone()?;
            Some(ticket_step(t, TicketOp::TransitionTo { key: t.key.clone(), status }))
        }));
    }
    // The folder exists only after the steps above ran, and worktrunk chooses
    // it, so what runs inside it names the branch and leaves the path open.
    let occupied: Vec<_> = env.terminals.iter().flat_map(Terminal::urls).collect();
    let mut reserved_ports = HashSet::new();
    for choice in choices.iter().filter(|choice| choice.server) {
        let cmd = server_command(choice.repo, Path::new(WORKTREE), branch, &occupied, &mut reserved_ports)?;
        steps.push(Step::InWorktree { repo: choice.repo.path.clone(), branch: branch.to_owned(), cmd });
    }
    if let Some(spec) = agent
        && choices.iter().any(|choice| choice.agent)
    {
        let task = Task::new(answer(answers, "task"))?;
        for choice in choices.iter().filter(|choice| choice.agent) {
            let repo = choice.repo;
            let item = planned_work_item(repo, branch, tickets.iter().map(|ticket| ticket.key.clone()).collect(), None);
            let context = RepoContext::new(env.config, repo.forge.clone(), &item.tickets);
            let siblings = choices.iter().filter(|other| other.repo.id != repo.id).map(|other| (other.repo.id.clone(), other.repo.path.clone())).collect();
            steps.push(Step::StartInHerdr(Box::new(HerdrStart {
                repo: repo.path.clone(),
                item,
                agent: spec.clone(),
                context,
                tickets: tickets.to_vec(),
                comments: BTreeMap::new(),
                siblings,
                task: task.clone(),
                create: None,
            })));
        }
    }
    Ok(steps)
}

/// Stands for the worktree's folder in the command of a `Step::InWorktree`.
pub const WORKTREE: &str = "{worktree}";

/// A new branch at `rev` in its own worktree beside the repository.
fn worktree_at(repo: &RepoEnv, rev: &str, answers: &Answers) -> Result<Vec<Step>> {
    let name = required(answers, "name", "a branch name")?;
    if let Some(problem) = branch_name_problem(name) {
        bail!(problem);
    }
    Ok(vec![Step::Run(git(&repo.path).args(["worktree", "add", "-b", name]).arg(worktree_dir(repo, name).to_string_lossy()).arg(rev))])
}

/// The file a target names, or its folder.
fn path_of(target: &Target, dir: &Path) -> PathBuf {
    match target {
        Target::File { path, .. } | Target::CommitFile { path, .. } => dir.join(path),
        _ => dir.to_owned(),
    }
}

/// What the commit box starts with: the template with `{keys}` filled from the branch.
pub fn commit_template(template: &str, branch: &str) -> String {
    let keys = commit_keys(branch);
    let filled = template.replace("{keys}", &keys);
    if keys.is_empty() { filled.trim_start().to_owned() } else { filled }
}

fn commit_keys(branch: &str) -> String {
    TicketKey::find_all(branch).iter().map(TicketKey::as_str).collect::<Vec<_>>().join(", ")
}

fn commit_key_prefix(template: &str, branch: &str) -> Option<String> {
    let (before, after) = template.lines().next()?.split_once("{keys}")?;
    let keys = commit_keys(branch);
    // Keep adjacent punctuation, e.g. the closing bracket in "[{keys}] ".
    let after = after.split_whitespace().next().filter(|_| !after.starts_with(char::is_whitespace)).unwrap_or_default();
    (!keys.is_empty()).then(|| format!("{before}{keys}{after}"))
}

pub(crate) fn starts_with_commit_prefix(summary: &str, prefix: &str) -> bool {
    summary.strip_prefix(prefix).is_some_and(|rest| rest.chars().next().is_none_or(|next| next.is_whitespace() || next.is_ascii_punctuation()))
}

fn folder_of(target: &Target, env: &Env) -> Option<PathBuf> {
    match target {
        Target::Repo { repo } | Target::CommitFile { repo, .. } => env.repo(repo).ok().map(|r| r.path.clone()),
        Target::Branch { repo, name, .. } => {
            env.repo(repo).ok()?.dir_of(name).map(Path::to_owned).or_else(|| work_item_of(target, env).and_then(WorkItem::worktree_path).cloned())
        }
        Target::Worktree { tree, .. } => Some(tree.path.clone()),
        Target::File { dir, .. } | Target::Changes { dir } => Some(dir.clone()),
        _ => None,
    }
}

fn branch_of(target: &Target, env: &Env) -> Option<String> {
    match target {
        Target::Branch { name, .. } => Some(name.clone()),
        Target::Worktree { tree, .. } => tree.branch.clone(),
        Target::File { dir, .. } | Target::Changes { dir } => {
            env.repos.iter().flat_map(|r| &r.worktrees).find(|t| &t.path == dir).and_then(|t| t.branch.clone())
        }
        _ => None,
    }
}
