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

use crate::run::{Cmd, Output, Runner};
use crate::workitem::WorkItem;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::path::{Path, PathBuf};

/// One live terminal as `hc ls --json` reports it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Terminal {
    pub address: String,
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
    /// An agent reports a status to hc. A shell, a server or another plain program reports none.
    pub fn is_agent(&self) -> bool {
        self.status.is_some()
    }

    /// User-addressable Agent, excluding private review workers and dead terminals.
    pub fn is_handoff_agent(&self) -> bool {
        self.is_agent() && self.state == "live" && !self.labels.contains_key(REVIEW_LABEL)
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
    fn by_folder<'a>(spaces: &'a [Self], folder: &Path) -> Option<&'a Self> {
        let mut matches = spaces.iter().filter(|space| space.machine.as_deref().is_none_or(str::is_empty) && space.folder.as_deref() == Some(folder));
        let first = matches.next()?;
        if first.active { Some(first) } else { matches.find(|space| space.active).or(Some(first)) }
    }
}

pub(crate) const BRANCH_LABEL: &str = "hj-desk.branch";
pub(crate) const TICKETS_LABEL: &str = "hj-desk.tickets";
pub const REVIEW_LABEL: &str = "hj-desk.review";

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

/// The caller holds the repository's action lane while resolving or creating its space.
pub(crate) fn start(runner: &dyn Runner, agent: &AgentSpec, main: &Path, item: &WorkItem, task: impl FnOnce() -> String) -> Result<String> {
    match start_labelled(runner, agent, main, item, None, task)? {
        AgentLaunch::Background(output) => Ok(output),
        AgentLaunch::Tab { output, started } => match started.label_error {
            None => Ok(output),
            Some(error) => Err(error),
        },
    }
}

/// Mark a terminal started by an external launcher as belonging to the Work Item.
pub(crate) fn label_work_item_terminal(runner: &dyn Runner, address: &str, item: &WorkItem) -> Result<()> {
    let tickets = item.tickets.iter().map(|key| key.as_str()).collect::<Vec<_>>().join(",");
    let cmd = Cmd::new("hc").args(["label", "--", address]).args([format!("{BRANCH_LABEL}={}", item.branch), format!("{TICKETS_LABEL}={tickets}")]);
    runner.run(&cmd)?.ok()?;
    Ok(())
}

enum AgentLaunch {
    Background(String),
    Tab { output: String, started: StartedReview },
}

fn start_labelled(
    runner: &dyn Runner,
    agent: &AgentSpec,
    main: &Path,
    item: &WorkItem,
    extra_label: Option<(&str, &str)>,
    task: impl FnOnce() -> String,
) -> Result<AgentLaunch> {
    #[derive(Deserialize)]
    struct CreatedSpace {
        space: String,
    }
    #[derive(Deserialize)]
    struct CreatedTab {
        terminal: String,
    }
    let folder = item.worktree_path().context("no Worktree for the agent")?;
    let keys = item.tickets.iter().map(|key| key.as_str()).collect::<Vec<_>>();
    let ticket_label = keys.join(",");
    let labels: Vec<_> = [(BRANCH_LABEL, item.branch.as_str()), (TICKETS_LABEL, ticket_label.as_str())].into_iter().chain(extra_label).collect();
    // A missing window allows the labels-only fallback. A malformed listing does not.
    let listing = runner.run(&list_spaces_cmd())?;
    if no_window(&listing) {
        return Ok(AgentLaunch::Background(runner.run(&run_agent_cmd(agent, folder, &task(), &labels))?.ok()?));
    }
    let spaces = parse_spaces(&listing.ok()?)?;
    let space = match Space::by_folder(&spaces, main) {
        Some(space) => space.id.clone(),
        None => {
            let cmd = Cmd::new("herdr-app").args(["do", "space.new"]).arg(json!({ "name": item.repo, "folder": main, "focus": false }).to_string());
            let output = runner.run(&cmd)?.ok()?;
            serde_json::from_str::<CreatedSpace>(&output).context("Herdr did not return the new Repository space ID")?.space
        }
    };
    let name = if keys.len() > 1 { keys.join(", ") } else { item.branch.clone() };
    let cmd = Cmd::new("herdr-app")
        .args(["do", "tab.new"])
        .arg(json!({ "name": name, "space": space, "folder": folder, "argv": agent.argv, "task": task(), "focus": false }).to_string());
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

/// The terminal exists even if adding its labels failed. Keep its queue slot and
/// match it by address until it exits; a label error is not a start failure.
#[derive(Debug)]
pub struct StartedReview {
    pub address: String,
    pub label_error: Option<anyhow::Error>,
}

/// Start a review without raising Herdr. Reuse the Repository space for the
/// Work Item's own Worktree; a detached review Worktree gets a background terminal.
pub fn start_review(runner: &dyn Runner, agent: &AgentSpec, main: &Path, item: Option<&WorkItem>, cwd: &Path, id: &str, packet: &str) -> Result<StartedReview> {
    #[derive(Deserialize)]
    struct Background {
        address: String,
    }
    let launch = match item {
        Some(item) if item.worktree_path().map(PathBuf::as_path) == Some(cwd) => {
            start_labelled(runner, agent, main, item, Some((REVIEW_LABEL, id)), || packet.to_owned())?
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

/// Starts an agent in `cwd` through herdr-core and returns at once. Labels tie
/// the terminal back to what it works on, so the desk can show it there.
pub fn run_agent_cmd(spec: &AgentSpec, cwd: &Path, task: &str, labels: &[(&str, &str)]) -> Cmd {
    let mut cmd = Cmd::new("hc").args(["run", "--bg", "--json", "--no-parent", "--cwd"]).arg(cwd.to_string_lossy());
    for (key, value) in labels {
        cmd = cmd.arg("--label").arg(format!("{key}={value}"));
    }
    cmd = cmd.arg("--").args(spec.argv.iter().cloned());
    if !task.is_empty() {
        cmd = cmd.arg(task);
    }
    cmd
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
        assert_eq!(Space::by_folder(&spaces, folder).unwrap().id, "active");
        spaces[2].active = false;
        assert_eq!(Space::by_folder(&spaces, folder).unwrap().id, "first");
        assert!(Space::by_folder(&spaces, Path::new("/r")).is_none());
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
