//! herdr-core (`hc`) terminals and the Herdr window. Agents are never run by
//! this app itself: it asks `hc` to run them and asks Herdr to show them.

mod comment;
mod events;
mod views;
pub use comment::{
    COMMENT_CONTEXT_MAX_BYTES, CommentContext, PR_COMMENT_ONLY_NOTE, PR_COMMENT_WINDOW_NOTE, PreparedCommentContext, TicketCommentRef, pr_comment_context,
    pr_comment_context_packet, pr_comment_only_context, prepare_comment_excerpt_context, prepare_pr_comment_context, prepare_pr_comment_only_context,
    prepare_ticket_comment_context, ticket_comment_context, ticket_comment_context_packet,
};
pub use views::{VIEW_LABEL, ViewTask, start_view_agent, view_agent_cmd};

pub use events::{Event, events, events_cmd, parse_event};

use crate::git::Worktree;
use crate::run::{Cmd, Output, Runner};
use crate::workitem::WorkItem;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

/// One live terminal as `hc ls --json` reports it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Terminal {
    pub address: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    /// The program hc runs, such as `claude-code`, `pi`, `fish`, `sh` or `sleep`. Shells and
    /// servers have one too, so it does not tell an agent apart: [`Terminal::is_agent`] does.
    #[serde(default)]
    pub agent: Option<String>,
    #[serde(default)]
    pub cwd: Option<PathBuf>,
    #[serde(default)]
    pub state: String,
    /// `working`, `done`, `blocked`, `idle`; absent when the program reports none.
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub turn: Option<u64>,
    #[serde(default, rename = "where")]
    pub place: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub labels: std::collections::BTreeMap<String, String>,
}

impl Terminal {
    pub fn parent_address(&self) -> Option<&str> {
        self.parent.as_deref().map(str::trim).filter(|parent| !parent.is_empty())
    }

    /// An agent reports a status to hc. A shell, a server or another plain program reports none.
    pub fn is_agent(&self) -> bool {
        self.status.is_some()
    }

    /// User-addressable Agent, excluding private review workers and dead terminals.
    pub fn is_handoff_agent(&self) -> bool {
        self.is_agent() && self.state == "live" && !self.labels.contains_key(REVIEW_LABEL)
    }

    /// A member of an hc-team run. It works for the agent or person that started the team.
    pub fn is_team_member(&self) -> bool {
        self.labels.contains_key(TEAM_ROLE_LABEL)
    }

    /// True when this terminal works inside `dir` (a worktree root).
    pub fn is_in(&self, dir: &Path) -> bool {
        self.cwd.as_deref().is_some_and(|cwd| cwd.starts_with(dir))
    }

    /// URLs a server terminal advertises through its `hj.url` / `hj.urls` labels.
    pub fn urls(&self) -> Vec<&str> {
        let mut urls: Vec<&str> = self.labels.get("hj.url").map(String::as_str).into_iter().collect();
        if let Some(more) = self.labels.get("hj.urls") {
            urls.extend(more.split([',', ' ']).filter(|u| !u.is_empty()));
        }
        urls.dedup();
        urls
    }
}

pub fn parse_terminals(json: &str) -> Result<Vec<Terminal>> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Listing {
        Wrapped { terminals: Vec<Terminal> },
        Bare(Vec<Terminal>),
    }
    Ok(match serde_json::from_str(json).context("hc ls --json")? {
        Listing::Wrapped { terminals } | Listing::Bare(terminals) => terminals,
    })
}

#[derive(Deserialize)]
pub struct TeamPreset {
    pub id: String,
    pub name: Option<String>,
}

pub fn team_presets(runner: &dyn Runner, cwd: &Path) -> Result<Vec<TeamPreset>> {
    #[derive(Deserialize)]
    struct Listing {
        presets: Vec<TeamPreset>,
    }
    let text = runner.run(&Cmd::new("hc-team").args(["preset", "list", "--json"]).cwd(cwd))?.ok()?;
    Ok(serde_json::from_str::<Listing>(&text)?.presets)
}

pub fn list_terminals_cmd() -> Cmd {
    Cmd::new("hc").args(["ls", "--json"])
}

pub fn terminals(runner: &dyn Runner) -> Result<Vec<Terminal>> {
    parse_terminals(&runner.run(&list_terminals_cmd())?.ok()?)
}

/// Read the visible terminal screen, excluding blank lines and box-only UI chrome.
/// The caller owns the result in memory; do not write it to a Snapshot or log.
pub fn terminal_tail(runner: &dyn Runner, address: &str, lines: usize) -> Result<Vec<String>> {
    if lines == 0 {
        return Ok(Vec::new());
    }
    let screen = runner.run(&Cmd::new("hc").args(["read", "--", address]))?.ok()?;
    Ok(last_lines(&screen, lines))
}

fn last_lines(screen: &str, lines: usize) -> Vec<String> {
    let mut tail: Vec<_> = terminal_text(screen)
        .lines()
        .rev()
        .map(str::trim_end)
        .filter(|line| line.chars().any(|c| !c.is_whitespace() && !matches!(c, '\u{2500}'..='\u{257f}')))
        .take(lines)
        .map(str::to_owned)
        .collect();
    tail.reverse();
    tail
}

fn terminal_text(screen: &str) -> String {
    let mut chars = screen.chars().peekable();
    let mut text = String::with_capacity(screen.len());
    while let Some(c) = chars.next() {
        let escape = match c {
            '\x1b' => chars.next_if(|c| c.is_ascii() && !c.is_ascii_control()),
            '\u{009b}' => Some('['),
            '\u{009d}' => Some(']'),
            '\u{0090}' => Some('P'),
            '\u{0098}' => Some('X'),
            '\u{009e}' => Some('^'),
            '\u{009f}' => Some('_'),
            '\n' | '\t' => {
                text.push(c);
                continue;
            }
            _ if !c.is_control() => {
                text.push(c);
                continue;
            }
            _ => None,
        };
        match escape {
            Some('[') => {
                while chars.next_if(|c| (' '..='?').contains(c)).is_some() {}
                chars.next_if(|c| ('@'..='~').contains(c));
            }
            Some(mode @ (']' | 'P' | 'X' | '^' | '_')) => {
                while let Some(c) = chars.next() {
                    if c == '\u{009c}' || (mode == ']' && c == '\x07') || (c == '\x1b' && chars.next_if_eq(&'\\').is_some()) {
                        break;
                    }
                }
            }
            Some(' '..='/') => {
                while chars.next_if(|c| (' '..='/').contains(c)).is_some() {}
                chars.next_if(|c| ('0'..='~').contains(c));
            }
            _ => {}
        }
    }
    text
}

/// One Herdr window space, distinct from a Desk.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Space {
    pub id: String,
    #[serde(default)]
    pub name: Option<String>,
    pub folder: Option<PathBuf>,
    #[serde(default)]
    pub machine: Option<String>,
    #[serde(default)]
    pub active: bool,
    #[serde(default)]
    pub tabs: Vec<Tab>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tab {
    pub id: String,
    #[serde(default)]
    pub active: bool,
    #[serde(default)]
    pub terminals: Vec<TabTerminal>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TabTerminal {
    pub terminal: String,
}

impl Space {
    fn is_local(&self) -> bool {
        self.machine.as_deref().is_none_or(str::is_empty)
    }

    fn terminal_addresses(&self) -> impl Iterator<Item = &str> {
        self.tabs.iter().flat_map(|tab| &tab.terminals).map(|pane| pane.terminal.as_str())
    }

    fn for_repository<'a>(spaces: &'a [Self], cwds: &HashMap<String, PathBuf>, repo: &str, main: &Path, roots: &[&Path]) -> Option<&'a Self> {
        spaces
            .iter()
            .filter(|space| space.is_local())
            .filter_map(|space| {
                let mut inside = false;
                let mut outside = false;
                for cwd in space.terminal_addresses().filter_map(|address| cwds.get(address)) {
                    if roots.iter().any(|root| cwd.starts_with(root)) {
                        inside = true;
                    } else {
                        outside = true;
                    }
                }
                // A name ranks live matches but is never evidence of ownership.
                let key = if inside {
                    let named = space.name.as_deref().is_some_and(|name| name == repo || main.file_name().is_some_and(|folder| folder == name));
                    (0, outside, !named, !space.active)
                } else if !outside && space.folder.as_deref() == Some(main) {
                    (1, false, false, !space.active)
                } else {
                    return None;
                };
                Some((space, key))
            })
            .min_by_key(|(_, key)| *key)
            .map(|(space, _)| space)
    }
}

fn live_space_cwds(runner: &dyn Runner, spaces: &[Space]) -> HashMap<String, PathBuf> {
    let mut attached: HashSet<_> = spaces.iter().filter(|space| space.is_local()).flat_map(Space::terminal_addresses).collect();
    if attached.is_empty() {
        return HashMap::new();
    }
    terminals(runner)
        .unwrap_or_default()
        .into_iter()
        .filter(|terminal| terminal.state == "live" && attached.remove(terminal.address.as_str()))
        .filter_map(|terminal| {
            let cwd = foreground_cwd(runner, &terminal.address).or(terminal.cwd)?;
            Some((terminal.address, cwd))
        })
        .collect()
}

fn foreground_cwd(runner: &dyn Runner, address: &str) -> Option<PathBuf> {
    #[derive(Deserialize)]
    struct Info {
        foreground: Option<Foreground>,
    }
    #[derive(Deserialize)]
    struct Foreground {
        cwd: Option<PathBuf>,
    }
    // `hc ls --json` has the launch cwd. `get` also sees a cd in a live shell.
    let output = runner.run(&Cmd::new("hc").args(["get", "--json", "--", address])).ok()?.ok().ok()?;
    serde_json::from_str::<Info>(&output).ok()?.foreground?.cwd
}

pub(crate) const SPACE_LABEL: &str = "herdr.space";
pub(crate) const BRANCH_LABEL: &str = "hj-desk.branch";
pub(crate) const TICKETS_LABEL: &str = "hj-desk.tickets";
pub const REVIEW_LABEL: &str = "hj-desk.review";
/// hc-team labels each member of a team run with its role.
pub const TEAM_ROLE_LABEL: &str = "hc.team.role";

pub fn parse_spaces(text: &str) -> Result<Vec<Space>> {
    #[derive(Deserialize)]
    struct Listing {
        spaces: Vec<Space>,
    }
    Ok(serde_json::from_str::<Listing>(text).context("herdr-app ls")?.spaces)
}

pub fn list_spaces_cmd() -> Cmd {
    Cmd::new("herdr-app").arg("ls")
}

pub fn no_window(out: &Output) -> bool {
    out.code == 2 && out.stderr.starts_with("herdr-app: no Herdr window")
}

/// The main checkout and current Git worktree listing of one Repository.
pub struct RepositoryWorktrees<'a> {
    pub main: &'a Path,
    pub trees: &'a [Worktree],
}

/// One Repository's launch destination for a single user action. Reuse it in a
/// Parallel batch, including a lookup failure, rather than polling the panes again.
#[derive(Default)]
pub(crate) struct SpaceChoice(Option<Result<LaunchDestination>>);

enum LaunchDestination {
    Background,
    Tab(String),
}

impl SpaceChoice {
    pub(crate) fn resolve(&mut self, runner: &dyn Runner, repo: RepositoryWorktrees<'_>, repo_name: &str, folder: &Path) -> Result<Option<&str>> {
        match self.0.get_or_insert_with(|| resolve_space(runner, repo, repo_name, folder)) {
            Ok(LaunchDestination::Tab(space)) => Ok(Some(space)),
            Ok(LaunchDestination::Background) => Ok(None),
            Err(error) => Err(anyhow::anyhow!("{error:#}")),
        }
    }
}

/// Match one Repository's Herdr space from the already-loaded Snapshot.
pub(crate) fn space_for_repository<'a>(spaces: &'a [Space], terminals: &[Terminal], repo: &str, main: &Path, roots: &[&Path]) -> Option<&'a Space> {
    let cwds =
        terminals.iter().filter(|terminal| terminal.state == "live").filter_map(|terminal| Some((terminal.address.clone(), terminal.cwd.clone()?))).collect();
    Space::for_repository(spaces, &cwds, repo, main, roots)
}

/// The caller holds the repository's action lane while resolving or creating its space.
pub(crate) fn start(
    runner: &dyn Runner,
    agent: &AgentSpec,
    repo: RepositoryWorktrees<'_>,
    item: &WorkItem,
    choice: &mut SpaceChoice,
    task: impl FnOnce() -> String,
) -> Result<String> {
    match start_labelled(runner, agent, repo, item, choice, None, task)? {
        AgentLaunch::Background(output) => Ok(output),
        AgentLaunch::Tab { output, started } => match started.label_error {
            None => Ok(output),
            Some(error) => Err(error),
        },
    }
}

/// Attach a terminal started by an external launcher to the Repository's Herdr space
/// and mark it as belonging to the Work Item.
pub(crate) fn label_preset_terminal(runner: &dyn Runner, address: &str, item: Option<&WorkItem>, space: Option<&str>) -> Result<()> {
    let mut labels = Vec::new();
    if let Some(space) = space {
        labels.push(format!("{SPACE_LABEL}={space}"));
    }
    if let Some(item) = item {
        let tickets = item.tickets.iter().map(|key| key.as_str()).collect::<Vec<_>>().join(",");
        labels.push(format!("{BRANCH_LABEL}={}", item.branch));
        labels.push(format!("{TICKETS_LABEL}={tickets}"));
    }
    if labels.is_empty() {
        return Ok(());
    }
    let cmd = Cmd::new("hc").args(["label", "--", address]).args(labels);
    runner.run(&cmd)?.ok()?;
    Ok(())
}

enum AgentLaunch {
    Background(String),
    Tab { output: String, started: StartedReview },
}

fn resolve_space(runner: &dyn Runner, repo: RepositoryWorktrees<'_>, repo_name: &str, folder: &Path) -> Result<LaunchDestination> {
    #[derive(Deserialize)]
    struct CreatedSpace {
        space: String,
    }
    // A missing window allows the labels-only fallback. A malformed listing does not.
    let listing = runner.run(&list_spaces_cmd())?;
    if no_window(&listing) {
        return Ok(LaunchDestination::Background);
    }
    let spaces = parse_spaces(&listing.ok()?)?;
    let cwds = live_space_cwds(runner, &spaces);
    let roots: Vec<_> = [repo.main, folder].into_iter().chain(repo.trees.iter().filter(|tree| !tree.prunable).map(|tree| tree.path.as_path())).collect();
    let space = match Space::for_repository(&spaces, &cwds, repo_name, repo.main, &roots) {
        Some(space) => space.id.clone(),
        None => {
            let cmd = Cmd::new("herdr-app").args(["do", "space.new"]).arg(json!({ "name": repo_name, "folder": repo.main, "focus": false }).to_string());
            let output = runner.run(&cmd)?.ok()?;
            serde_json::from_str::<CreatedSpace>(&output).context("Herdr did not return the new Repository space ID")?.space
        }
    };
    Ok(LaunchDestination::Tab(space))
}

fn start_labelled(
    runner: &dyn Runner,
    agent: &AgentSpec,
    repo: RepositoryWorktrees<'_>,
    item: &WorkItem,
    choice: &mut SpaceChoice,
    extra_label: Option<(&str, &str)>,
    task: impl FnOnce() -> String,
) -> Result<AgentLaunch> {
    #[derive(Deserialize)]
    struct CreatedTab {
        terminal: String,
    }
    let folder = item.worktree_path().context("no Worktree for the agent")?;
    let keys = item.tickets.iter().map(|key| key.as_str()).collect::<Vec<_>>();
    let ticket_label = keys.join(",");
    let labels: Vec<_> = [(BRANCH_LABEL, item.branch.as_str()), (TICKETS_LABEL, ticket_label.as_str())].into_iter().chain(extra_label).collect();
    let Some(space) = choice.resolve(runner, repo, &item.repo, folder)? else {
        return Ok(AgentLaunch::Background(runner.run(&run_agent_cmd(agent, folder, &task(), &labels))?.ok()?));
    };
    let task = task();
    let argv = agent_argv(agent, &task);
    if let Some(shell) = runner.herdr_shell().and_then(|shell| shell_agent_argv(shell, &argv, &task)) {
        let cmd = hc_run_cmd(folder, true, [(SPACE_LABEL, space)].into_iter().chain(labels)).args(shell);
        let output = runner.run(&cmd)?.ok()?;
        let terminal: Background = serde_json::from_str(&output).context("Herdr did not return the terminal address")?;
        return Ok(AgentLaunch::Tab { output, started: StartedReview { address: terminal.address, label_error: None } });
    }
    let name = if keys.len() > 1 { keys.join(", ") } else { item.branch.clone() };
    let cmd = Cmd::new("herdr-app")
        .args(["do", "tab.new"])
        .arg(json!({ "name": name, "space": space, "folder": folder, "argv": argv, "task": task, "focus": false }).to_string());
    let output = runner.run(&cmd)?.ok()?;
    let created: CreatedTab = serde_json::from_str(&output).context("Herdr did not return the new tab's terminal ID")?;
    // tab.new has no labels argument. Keep Start Work's established argv and
    // separate the operands when adding a review label.
    let label = Cmd::new("hc").arg("label");
    let label = if extra_label.is_some() { label.arg("--") } else { label };
    let cmd = label.arg(&created.terminal).args(labels.into_iter().map(|(key, value)| format!("{key}={value}")));
    let label_error = runner.run(&cmd).and_then(Output::ok).err();
    Ok(AgentLaunch::Tab { output, started: StartedReview { address: created.terminal, label_error } })
}

#[derive(Deserialize)]
struct Background {
    address: String,
}

/// The terminal exists even if adding its labels failed. Keep its queue slot and
/// match it by address until it exits; a label error is not a start failure.
#[derive(Debug)]
pub struct StartedReview {
    pub address: String,
    pub label_error: Option<anyhow::Error>,
}

/// Start a review without raising Herdr. Reuse the Repository space for the
/// Work Item's own Worktree; a detached review Worktree gets a background terminal.
pub fn start_review(
    runner: &dyn Runner,
    agent: &AgentSpec,
    repo: RepositoryWorktrees<'_>,
    item: Option<&WorkItem>,
    cwd: &Path,
    id: &str,
    packet: &str,
) -> Result<StartedReview> {
    let launch = match item {
        Some(item) if item.worktree_path().map(PathBuf::as_path) == Some(cwd) => {
            start_labelled(runner, agent, repo, item, &mut SpaceChoice::default(), Some((REVIEW_LABEL, id)), || packet.to_owned())?
        }
        _ => {
            let mut labels = vec![(REVIEW_LABEL, id)];
            let tickets;
            if let Some(item) = item {
                tickets = item.tickets.iter().map(|key| key.as_str()).collect::<Vec<_>>().join(",");
                labels.extend([(BRANCH_LABEL, item.branch.as_str()), (TICKETS_LABEL, tickets.as_str())]);
            }
            AgentLaunch::Background(runner.run(&run_agent_cmd(agent, cwd, packet, &labels))?.ok()?)
        }
    };
    match launch {
        AgentLaunch::Background(output) => {
            let terminal: Background = serde_json::from_str(&output).context("Herdr did not return the review terminal address")?;
            Ok(StartedReview { address: terminal.address, label_error: None })
        }
        AgentLaunch::Tab { started, .. } => Ok(started),
    }
}

/// Herdr has no URL scheme, so the window is raised by bundle id.
pub fn raise_cmd() -> Cmd {
    Cmd::new("open").args(["-b", "dev.herdr.app"])
}

pub(crate) fn tab_for_terminal<'a>(spaces: &'a [Space], terminal: &str) -> Option<(&'a Space, &'a Tab)> {
    spaces.iter().find_map(|space| space.tabs.iter().find(|tab| tab.terminals.iter().any(|pane| pane.terminal == terminal)).map(|tab| (space, tab)))
}

pub(crate) fn select_space_cmd(id: &str) -> Cmd {
    Cmd::new("herdr-app").args(["do", "space.select", "--id", id])
}

pub(crate) fn label_space_cmd(address: &str, space: &str) -> Cmd {
    Cmd::new("hc").args(["label", "--", address, &format!("{SPACE_LABEL}={space}")])
}

pub(crate) fn select_tab_cmd(id: &str) -> Cmd {
    Cmd::new("herdr-app").args(["do", "tab.select", "--id", id])
}

pub(crate) fn focus_terminal_cmd(address: &str) -> Cmd {
    Cmd::new("herdr-app").args(["do", "pane.focus", "--terminal", address])
}

/// Shows an agent in Herdr: focus its pane, then bring the window forward.
pub fn focus_cmds(address: &str) -> Vec<Cmd> {
    vec![Cmd::new("herdr-app").args(["do", "agent.focus", "--terminal", address]), raise_cmd()]
}

/// Which agent CLI to start and how it takes its first task.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, Deserialize)]
pub struct AgentSpec {
    /// Name shown in menus, such as `claude`.
    pub name: String,
    /// The program and its fixed arguments; the task is appended as the last one.
    pub argv: Vec<String>,
    /// The program and arguments that answer one prompt and exit, such as
    /// `claude -p`. The commit message generator can be set to it. Empty when
    /// the agent has no such form.
    #[serde(default)]
    pub oneshot: Vec<String>,
    /// Tool policy for a View-making task. Other launches use the usual tools.
    #[serde(default)]
    pub view_limit: ViewAgentLimit,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ViewAgentLimit {
    #[default]
    TaskOnly,
    BashOnly,
    Claude,
}

fn basename(program: &str) -> Option<&str> {
    Path::new(program).file_name()?.to_str()
}

fn codex_exec(args: &[String]) -> bool {
    let mut args = args.iter().map(String::as_str);
    while let Some(arg) = args.next() {
        match arg {
            "-c"
            | "--config"
            | "-C"
            | "--cd"
            | "-m"
            | "--model"
            | "-p"
            | "--profile"
            | "-s"
            | "--sandbox"
            | "-a"
            | "--ask-for-approval"
            | "--enable"
            | "--disable"
            | "--add-dir"
            | "--local-provider"
            | "--remote"
            | "--remote-auth-token-env"
            | "--env"
            | "-i"
            | "--image" => {
                args.next();
            }
            "--" => break,
            "exec" | "e" => return true,
            arg if !arg.starts_with('-') => break,
            _ => {}
        }
    }
    false
}

// Keep the prompt separate until the launch transport decides how to pass it.
fn agent_argv(spec: &AgentSpec, task: &str) -> Vec<String> {
    let mut argv = spec.argv.clone();
    let Some((program, args)) = spec.argv.split_first() else { return argv };
    match basename(program) {
        Some("agy") if !task.is_empty() && !args.iter().any(|arg| matches!(arg.split('=').next(), Some("-i" | "--prompt-interactive" | "-p" | "--print"))) => {
            argv.push("-i".into());
        }
        Some("codex") if !args.iter().any(|arg| arg == "--no-daemon") && !codex_exec(args) => argv.insert(1, "--no-daemon".into()),
        _ => {}
    }
    argv
}

fn fish_quote(arg: &str) -> String {
    format!("'{}'", arg.replace('\\', "\\\\").replace('\'', "\\'"))
}

fn posix_quote(arg: &str) -> String {
    format!("'{}'", arg.replace('\'', "'\\''"))
}

fn shell_agent_argv(mut shell: Vec<String>, argv: &[String], task: &str) -> Option<Vec<String>> {
    let program = basename(shell.first()?)?;
    let args = argv.iter().map(String::as_str).chain((!task.is_empty()).then_some(task));
    match program {
        // fish runs its startup command inside the root interactive shell. When
        // the Agent returns, the same shell can clear its status in Herdr.
        "fish" => shell.extend(["-C".into(), args.map(fish_quote).collect::<Vec<_>>().join(" ")]),
        "bash" | "zsh" => {
            let command = args.map(posix_quote).collect::<Vec<_>>().join(" ");
            let interactive = shell.iter().map(|arg| posix_quote(arg)).chain(["'-i'".into()]).collect::<Vec<_>>().join(" ");
            shell.extend(["-i".into(), "-c".into(), format!("{command}; exec {interactive}")]);
        }
        _ => return None,
    }
    Some(shell)
}

fn hc_run_cmd<'a>(cwd: &Path, keep: bool, labels: impl IntoIterator<Item = (&'a str, &'a str)>) -> Cmd {
    let mut cmd = Cmd::new("hc").args(["run", "--bg", "--json"]);
    if keep {
        cmd = cmd.arg("--keep");
    }
    cmd = cmd.args(["--no-parent", "--cwd"]).arg(cwd.to_string_lossy());
    for (key, value) in labels {
        cmd = cmd.arg("--label").arg(format!("{key}={value}"));
    }
    cmd.arg("--")
}

/// Starts an agent in `cwd` through herdr-core and returns at once. Labels tie
/// the terminal back to what it works on, so the desk can show it there.
pub fn run_agent_cmd(spec: &AgentSpec, cwd: &Path, task: &str, labels: &[(&str, &str)]) -> Cmd {
    let argv = agent_argv(spec, task);
    hc_run_cmd(cwd, false, labels.iter().copied()).args(argv).args((!task.is_empty()).then_some(task))
}

/// Starts a dev server for a worktree as an hc terminal that advertises its URL
/// the same way the hj-agents mod reads it.
pub fn run_server_cmd(argv: &[String], cwd: &Path, url: &str, branch: &str) -> Cmd {
    Cmd::new("hc")
        .args(["run", "--bg", "--json", "--no-parent", "--cwd"])
        .arg(cwd.to_string_lossy())
        .arg("--label")
        .arg(format!("hj.url={url}"))
        .arg("--label")
        .arg(format!("hj-desk.server={branch}"))
        .arg("--")
        .args(argv.iter().cloned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terminal_parent_is_preserved_from_the_listing() {
        let terminals = parse_terminals(
            r#"{"terminals":[{"address":"t1","parent":"  root  "},{"address":"t2"},{"address":"t3","parent":null},{"address":"t4","parent":" \t "}]}"#,
        )
        .unwrap();
        assert_eq!(std::array::from_fn(|index| terminals[index].parent_address()), [Some("root"), None, None, None]);
        let serialized = serde_json::to_value(&terminals).unwrap();
        assert_eq!([0, 1, 2, 3].map(|index| serialized[index].get("parent").and_then(serde_json::Value::as_str)), [Some("  root  "), None, None, Some(" \t ")]);
    }

    #[test]
    fn terminal_parent_is_preserved_in_herdr_events() {
        use events::{Event, parse_event};

        let initial = r#"{"terminals":[{"address":"t1","parent":"t2","state":"live","status":{"state":"idle"}}]}"#;
        let Some(Event::Initial(terminals)) = parse_event(initial).unwrap() else { panic!("expected initial terminals") };
        assert_eq!(terminals[0].parent_address(), Some("t2"));

        let created = r#"{"method":"event","params":{"type":"created","terminal":"t3","data":{"address":"t3","parent":"t2","state":"live"}}}"#;
        let Some(Event::Created(terminal)) = parse_event(created).unwrap() else { panic!("expected a created terminal") };
        assert_eq!(terminal.parent_address(), Some("t2"));
    }

    #[test]
    fn terminal_tail_retains_content_and_order_after_removing_box_chrome() {
        struct Screen;
        impl Runner for Screen {
            fn run(&self, cmd: &Cmd) -> Result<Output> {
                assert_eq!(cmd.argv(), ["hc", "read", "--", "machine/t7"]);
                let mut stdout = (1..=22).map(|line| format!("  line {line}  \n")).collect::<String>();
                stdout.push_str("  ┌────┐\n  │    │\n  └────┘\n\n  │ keep content │  \n   \n");
                Ok(Output { code: 0, stdout, stderr: String::new() })
            }
        }
        let lines = terminal_tail(&Screen, "machine/t7", 20).unwrap();
        assert_eq!(lines.len(), 20);
        assert_eq!(lines[0], "  line 4");
        assert_eq!(lines[18], "  line 22");
        assert_eq!(lines[19], "  │ keep content │");
        assert_eq!(terminal_tail(&Screen, "machine/t7", 5).unwrap(), lines[15..]);
        assert!(terminal_tail(&Screen, "do not read", 0).unwrap().is_empty());
    }

    #[test]
    fn last_lines_drops_blank_rows_and_escape_codes() {
        let screen = "skip me\n\x1b[31m┌──┐\x1b[0m\n\x1b[0m   \n\x1b]8;;https://example.test\x07question\x1b]8;;\x1b\\\n\x1bPnot visible\x1b\\\u{009b}32m\treply\u{009b}0m\x07\n";
        assert_eq!(last_lines(screen, 2), ["question", "\treply"]);
    }

    #[test]
    fn parses_both_listing_shapes() {
        let bare = r#"[{"address":"t3c","agent":"claude-code","cwd":"/r/app","state":"live","status":"done","turn":6,"where":"me / 1"}]"#;
        let terminals = parse_terminals(bare).unwrap();
        assert_eq!(terminals[0].address, "t3c");
        assert!(terminals[0].is_agent());
        assert!(terminals[0].is_in(Path::new("/r/app")));
        assert!(!terminals[0].is_in(Path::new("/r/ap")));
        let wrapped = r#"{"terminals":[{"address":"t1","state":"live","labels":{"hj.url":"https://a.test:3000/"}}]}"#;
        let terminals = parse_terminals(wrapped).unwrap();
        assert!(!terminals[0].is_agent());
        assert_eq!(terminals[0].urls(), ["https://a.test:3000/"]);
        let shell = r#"[{"address":"t51","agent":"fish","cwd":"/r/app","state":"live","turn":0}]"#;
        assert!(!parse_terminals(shell).unwrap()[0].is_agent());
    }

    #[test]
    fn repository_space_prefers_the_active_exact_local_match_then_sidebar_order() {
        let listing = r#"{"spaces":[{"id":"remote","folder":"/r/app","machine":"vps","active":true},{"id":"first","folder":"/r/app"},{"id":"active","folder":"/r/app","active":true},{"id":"legacy","folder":"/r/app/worktree"}]}"#;
        let mut spaces = parse_spaces(listing).unwrap();
        let folder = Path::new("/r/app");
        let cwds = HashMap::new();
        let find = |spaces: &[Space], main| Space::for_repository(spaces, &cwds, "repo", main, &[main]).map(|space| space.id.clone());
        assert_eq!(find(&spaces, folder).as_deref(), Some("active"));
        spaces[2].active = false;
        assert_eq!(find(&spaces, folder).as_deref(), Some("first"));
        assert!(find(&spaces, Path::new("/r")).is_none());
        assert!(parse_spaces("not a listing").is_err());
    }

    #[test]
    fn agent_run_carries_cwd_labels_and_task() {
        let spec = AgentSpec { name: "claude".into(), argv: vec!["claude".into()], oneshot: vec![], view_limit: ViewAgentLimit::TaskOnly };
        let cmd = run_agent_cmd(&spec, Path::new("/w/x"), "do ABC-1", &[("hj-desk.branch", "feature/ABC-1-x")]);
        assert_eq!(
            cmd.argv(),
            ["hc", "run", "--bg", "--json", "--no-parent", "--cwd", "/w/x", "--label", "hj-desk.branch=feature/ABC-1-x", "--", "claude", "do ABC-1"]
        );
    }
}
