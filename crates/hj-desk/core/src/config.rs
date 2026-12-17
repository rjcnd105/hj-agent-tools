//! Settings, one JSON file at `~/.config/hj-desk/config.json`. The app, the
//! `hj-desk` CLI and agents all change the desk by writing this file, and the
//! app reloads when it changes. Secrets are not kept here: tokens come from the
//! macOS keychain or the environment.

use crate::forge::ForgeRef;
use crate::herdr::{AgentSpec, ViewAgentLimit};
use crate::ticket::{GroupBy, TicketKey};
use crate::workitem::BranchNaming;
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};

/// The default `claude` Agent's one-shot form, without tools: it only reads its prompt.
pub(crate) const CLAUDE_ONESHOT: &[&str] = &["claude", "-p", "--tools", "", "--strict-mcp-config"];

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// One tab each, in tab order.
    #[serde(alias = "spaces")]
    pub desks: Vec<Desk>,
    pub repos: Vec<Repo>,
    pub branch: BranchNaming,
    pub agents: Vec<AgentSpec>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_start_agent: Option<String>,
    /// Repository ids last chosen when submitting Start Work for each Project.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub last_start_repos: BTreeMap<String, Vec<String>>,
    pub editors: Vec<Editor>,
    pub commit: CommitSettings,
    #[serde(default, skip_serializing_if = "SummaryRules::is_default")]
    pub summary: SummaryRules,
    /// Seconds between two reads of the deploy channels. Read through
    /// [`Config::poll_interval`], which keeps it from going below 10.
    pub poll_seconds: u64,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            desks: Vec::new(),
            repos: Vec::new(),
            branch: BranchNaming::default(),
            agents: Vec::new(),
            last_start_agent: None,
            last_start_repos: BTreeMap::new(),
            editors: Vec::new(),
            commit: CommitSettings::default(),
            summary: SummaryRules::default(),
            poll_seconds: 60,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SummaryRules {
    pub days: u16,
    pub include_assigned_tickets: bool,
    pub include_watched_tickets: bool,
    pub include_prs: bool,
    #[serde(default = "default_true")]
    pub include_slack_mentions: bool,
    #[serde(default = "default_true")]
    pub include_slack_dms: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub extra_jql: Option<String>,
    pub ticket_comments: bool,
    pub ticket_status_changes: bool,
    pub pr_comments: bool,
    pub pr_reviews: bool,
    pub pr_state_changes: bool,
    pub pr_build_failures: bool,
}

fn default_true() -> bool {
    true
}

impl Default for SummaryRules {
    fn default() -> Self {
        Self {
            days: 14,
            include_assigned_tickets: true,
            include_watched_tickets: true,
            include_prs: true,
            include_slack_mentions: true,
            include_slack_dms: true,
            extra_jql: None,
            ticket_comments: true,
            ticket_status_changes: true,
            pr_comments: true,
            pr_reviews: true,
            pr_state_changes: true,
            pr_build_failures: true,
        }
    }
}

impl SummaryRules {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }

    pub fn days(&self) -> u16 {
        self.days.clamp(1, 90)
    }

    pub fn extra_jql(&self) -> Option<&str> {
        self.extra_jql.as_deref().map(str::trim).filter(|value| !value.is_empty())
    }
}

/// One tab: a place of work such as a company, with the accounts the desk
/// connects there. Its tracker accounts and ticket views are its own; its
/// Bitbucket and Slack tokens are kept in the keychain under its name. It shows
/// the repositories of [`Config::repos`] that it lists by id.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Desk {
    /// The tab's name, such as `work`. See [`Desk::is_name`].
    pub name: String,
    /// Disallow writes through this Desk's Tracker and Forge connections.
    #[serde(default, skip_serializing_if = "is_false")]
    pub read_only: bool,
    #[serde(default)]
    pub trackers: Vec<DeskTracker>,
    /// Ticket views, one tab each inside the desk's tab, in tab order. A
    /// view's query may span the desk's projects.
    #[serde(default)]
    pub views: Vec<View>,
    /// The tracker projects worked on here, each with its own workflow steps.
    #[serde(default)]
    pub projects: Vec<Project>,
    /// The repository ids this tab shows, in the order it shows them. A new
    /// desk shows none until one is added to it.
    #[serde(default)]
    pub repos: Vec<String>,
}

/// A named tracker connection in a desk.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeskTracker {
    pub id: String,
    pub tracker: Tracker,
    /// Disallow writes through this Tracker connection.
    #[serde(default, skip_serializing_if = "is_false")]
    pub read_only: bool,
}

impl DeskTracker {
    pub fn new(id: impl Into<String>, tracker: Tracker) -> Self {
        Self { id: id.into(), tracker, read_only: false }
    }
}

/// One tracker project of a desk and what its tickets do as work on them
/// moves. A status name means something only inside one project's workflow, so
/// each project names its own.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Project {
    /// The tracker's project key, such as `ABC`.
    pub key: String,
    /// The desk's tracker id. Empty only while the desk has no trackers.
    #[serde(default)]
    pub tracker: String,
    /// The status a ticket moves to when its branch is created, such as `진행 중`.
    #[serde(default)]
    pub on_start: Option<String>,
    /// The status a ticket moves to when its pull request opens.
    #[serde(default)]
    pub on_pr_opened: Option<String>,
    /// Slack deploy messages that move this project's merged tickets.
    #[serde(default)]
    pub deploys: Vec<DeployRule>,
}

/// Where a desk's tickets live.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "provider", rename_all = "lowercase")]
pub enum Tracker {
    Jira {
        /// `https://your-domain.atlassian.net`. Build it with `Tracker::jira`.
        host: String,
        email: String,
    },
    Linear {
        /// Workspace URL key, as in `linear.app/acme`.
        workspace: String,
    },
}

impl Tracker {
    /// A Jira site from what a person types: `acme.atlassian.net`, with or without `https://` or a trailing slash.
    pub fn jira(host: &str, email: &str) -> Self {
        let host = host.trim().trim_end_matches('/');
        let host = if host.contains("://") { host.to_owned() } else { format!("https://{host}") };
        Tracker::Jira { host, email: email.trim().to_owned() }
    }

    pub fn name(&self) -> &'static str {
        match self {
            Self::Jira { .. } => "Jira",
            Self::Linear { .. } => "Linear",
        }
    }

    /// The Jira site without its scheme, or the Linear workspace URL key.
    pub fn site(&self) -> &str {
        match self {
            Self::Jira { host, .. } => {
                let host = host.trim().trim_end_matches('/');
                host.split_once("://").map_or(host, |(_, site)| site)
            }
            Self::Linear { workspace } => workspace,
        }
    }

    pub fn is_linear_workspace(workspace: &str) -> bool {
        !workspace.is_empty() && workspace.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    }

    /// The page of one ticket, for "view in browser".
    pub fn ticket_url(&self, key: &TicketKey) -> Option<String> {
        Some(match self {
            Self::Jira { host, .. } => format!("{}/browse/{key}", host.trim_end_matches('/')),
            Self::Linear { workspace } if Self::is_linear_workspace(workspace) => format!("https://linear.app/{workspace}/issue/{key}"),
            Self::Linear { .. } => return None,
        })
    }
}

/// One saved ticket query, shown as one tab.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct View {
    /// Stable id: lowercase letters, digits and dashes.
    pub id: String,
    pub name: String,
    /// The desk's tracker id. Empty only while the desk has no trackers.
    #[serde(default)]
    pub tracker: String,
    /// The tracker's own query: JQL for Jira, JSON IssueFilter for Linear.
    pub query: String,
    #[serde(default)]
    pub group_by: GroupBy,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Repo {
    pub id: String,
    /// The repository's own checkout.
    pub path: PathBuf,
    /// Ticket projects that are worked on here, such as `ABC`. A ticket offers
    /// "create branch" in the repositories that list its project, or in all of
    /// them when none does. The projects also place the repository in their desk's tab.
    #[serde(default)]
    pub projects: Vec<String>,
    /// Where pull requests live. Read from the `origin` URL when absent.
    #[serde(default)]
    pub forge: Option<ForgeRef>,
    /// Disallow writes through this Repository's Forge connection.
    #[serde(default, skip_serializing_if = "is_false")]
    pub read_only: bool,
    /// The branch new work starts from and pull requests target. The remote's
    /// default branch when absent.
    #[serde(default)]
    pub base: Option<String>,
    #[serde(default)]
    pub server: Option<ServerSpec>,
    /// Ticked by default in "start work": give the branch its own worktree.
    #[serde(default = "yes")]
    pub worktree: bool,
    /// Ticked by default in "start work": start the dev server in the worktree.
    #[serde(default)]
    pub start_server: bool,
}

fn yes() -> bool {
    true
}

fn is_false(value: &bool) -> bool {
    !value
}

/// How to run a worktree's dev server. `{port}`, `{branch}`, `{slug}` and
/// `{keys}` are filled in per worktree, in the command and in the URL.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerSpec {
    pub argv: Vec<String>,
    /// For example `https://productservice-local.example.com:{port}/`.
    pub url: String,
    /// The first port to hand out; each running server takes the next free one.
    #[serde(default = "default_port")]
    pub port: u16,
}

fn default_port() -> u16 {
    3000
}

impl ServerSpec {
    /// The lowest port from `self.port` up that is neither advertised nor reserved for this batch.
    pub fn free_port(&self, urls_in_use: &[&str], reserved_ports: &HashSet<u16>) -> Option<u16> {
        (self.port..=u16::MAX).find(|port| {
            if reserved_ports.contains(port) {
                return false;
            }
            let suffix = format!(":{port}");
            !urls_in_use.iter().any(|url| url.contains(&suffix))
        })
    }

    pub fn fill(&self, text: &str, port: u16, branch: &str) -> String {
        let keys = crate::ticket::TicketKey::find_all(branch).iter().map(|k| k.as_str().to_owned()).collect::<Vec<_>>().join("-");
        text.replace("{port}", &port.to_string()).replace("{branch}", branch).replace("{slug}", &crate::workitem::slug(branch, 60)).replace("{keys}", &keys)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Editor {
    pub name: String,
    /// The macOS application name passed to `open -a`.
    pub app: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CommitSettings {
    /// What the message box starts with. `{keys}` becomes the branch's ticket keys.
    pub template: String,
    /// Extra instructions for the generated message.
    pub instructions: String,
    /// A command that reads the staged diff on stdin and prints a message. Its
    /// last argument is the prompt. Any agent CLI works: `claude -p`,
    /// `pi -p --model openrouter/<model>`, `codex exec`.
    pub generator: Vec<String>,
    /// Ticked by default in the commit box.
    pub push_after: bool,
    pub skip_hooks: bool,
}

impl Default for CommitSettings {
    fn default() -> Self {
        let generator = CLAUDE_ONESHOT.iter().map(|word| (*word).to_owned()).collect();
        Self { template: "{keys} ".into(), instructions: String::new(), generator, push_after: false, skip_hooks: false }
    }
}

/// "When this Slack channel says the deploy finished, move this project's
/// tickets merged into that branch to this status."
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeployRule {
    /// Slack channel id, such as `C0123ABCD`.
    pub channel: String,
    /// Text a message must contain to count as "deploy finished".
    pub contains: String,
    /// Only for this repository; every repository when absent.
    #[serde(default)]
    pub repo: Option<String>,
    /// The branch whose merges were deployed, such as `dev`.
    pub branch: String,
    /// The status to move the tickets to, such as `dev 반영`: one of the project's own.
    pub status: String,
    /// A rule that is off moves nothing and marks no message as seen.
    #[serde(default = "on")]
    pub enabled: bool,
}

fn on() -> bool {
    true
}

/// The settings file named on the command line, for a process that cannot be handed its environment.
static CHOSEN_PATH: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

impl Config {
    /// Makes `path` the settings file of this process. The first call wins.
    pub fn use_path(path: PathBuf) {
        let _ = CHOSEN_PATH.set(path);
    }

    /// The settings file: the one `use_path` named, else `HJ_DESK_CONFIG`, else `~/.config/hj-desk/config.json`.
    pub fn default_path() -> PathBuf {
        if let Some(path) = CHOSEN_PATH.get() {
            return path.clone();
        }
        let base = std::env::var_os("HJ_DESK_CONFIG").map(PathBuf::from);
        base.unwrap_or_else(|| PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".config/hj-desk/config.json"))
    }

    /// A missing file is an empty configuration with the default agents and editors.
    pub fn load(path: &Path) -> Result<Self> {
        let mut config = match std::fs::read_to_string(path) {
            Ok(text) => {
                let mut value: serde_json::Value = serde_json::from_str(&text).with_context(|| format!("{} is not valid", path.display()))?;
                // Reading it as it is would drop the old tabs without a word, and the next save would erase them.
                if value.get("projects").is_some() {
                    bail!("{} lists `projects` at the top: move them into `desks`, each desk with a name, a tracker, views and projects", path.display());
                }
                // Apply earlier schema migrations to either spelling before Serde reads it.
                let desks_key = if value.get("desks").is_some() { "desks" } else { "spaces" };
                let mut unlisted = Vec::new();
                if let Some(desks) = value.get_mut(desks_key).and_then(serde_json::Value::as_array_mut) {
                    unlisted.extend(desks.iter().filter(|desk| desk.get("repos").is_none()).filter_map(|desk| desk["name"].as_str().map(str::to_owned)));
                    Self::migrate_trackers(desks);
                }
                let mut config: Self = serde_json::from_value(value).with_context(|| format!("{} is not valid", path.display()))?;
                config.list_repos_in_desks(&unlisted);
                config
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Self::default(),
            Err(err) => {
                return Err(err).with_context(|| format!("could not read {}", path.display()));
            }
        };
        config.fill_defaults();
        config.check()?;
        Ok(config)
    }

    /// Before desks could name several trackers, all their projects and views used Jira.
    fn migrate_trackers(desks: &mut [serde_json::Value]) {
        use serde_json::json;
        for desk in desks.iter_mut().filter_map(serde_json::Value::as_object_mut) {
            if desk.contains_key("trackers") {
                continue;
            }
            let Some(tracker) = desk.remove("tracker").filter(|value| !value.is_null()) else { continue };
            desk.insert("trackers".into(), json!([{ "id": "jira", "tracker": tracker }]));
            for field in ["projects", "views"] {
                for row in desk.get_mut(field).and_then(serde_json::Value::as_array_mut).into_iter().flatten().filter_map(serde_json::Value::as_object_mut) {
                    row.entry("tracker").or_insert_with(|| json!("jira"));
                }
            }
        }
    }

    /// Writes through a temporary file so a reader never sees half a file.
    pub fn save(&self, path: &Path) -> Result<()> {
        self.check()?;
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_string_pretty(self)? + "\n")?;
        std::fs::rename(&tmp, path)?;
        Ok(())
    }

    /// Files written before desks listed their repositories placed one by its
    /// projects. Those desks list what they showed then, except that a
    /// repository with no project stays only in the first desk instead of every one.
    fn list_repos_in_desks(&mut self, unlisted: &[String]) {
        for (index, desk) in self.desks.iter_mut().enumerate() {
            if !unlisted.contains(&desk.name) {
                continue;
            }
            desk.repos = self
                .repos
                .iter()
                .filter(|repo| if repo.projects.is_empty() { index == 0 } else { desk.projects.iter().any(|project| repo.projects.contains(&project.key)) })
                .map(|repo| repo.id.clone())
                .collect();
        }
    }

    /// Takes a repository out of the settings and out of every tab that showed it.
    pub fn remove_repo(&mut self, id: &str) -> bool {
        let before = self.repos.len();
        self.repos.retain(|repo| repo.id != id);
        for desk in &mut self.desks {
            desk.repos.retain(|listed| listed != id);
        }
        self.repos.len() != before
    }

    fn fill_defaults(&mut self) {
        if self.agents.is_empty() {
            self.agents = [
                ("claude", "claude", CLAUDE_ONESHOT, ViewAgentLimit::Claude),
                ("gpt", "codex", &["codex", "exec"][..], ViewAgentLimit::TaskOnly),
                ("agy", "agy", &["agy", "-p"][..], ViewAgentLimit::TaskOnly),
                ("pi", "pi", &["pi", "-p"][..], ViewAgentLimit::BashOnly),
            ]
            .into_iter()
            .map(|(name, program, oneshot, view_limit)| AgentSpec {
                name: name.into(),
                argv: vec![program.into()],
                oneshot: oneshot.iter().map(|word| (*word).into()).collect(),
                view_limit,
            })
            .collect();
        }
        if self.editors.is_empty() {
            self.editors = vec![Editor { name: "Zed".into(), app: "Zed Preview".into() }, Editor { name: "Cursor".into(), app: "Cursor".into() }];
        }
        for desk in &mut self.desks {
            desk.ensure_starter_views();
        }
    }

    fn check(&self) -> Result<()> {
        for (index, desk) in self.desks.iter().enumerate() {
            let name = &desk.name;
            if !Desk::is_name(name) {
                bail!("desk name {name:?} must be 1 to 40 letters, digits, spaces, dashes, dots or underscores");
            }
            if self.desks[..index].iter().any(|other| other.name == *name) {
                bail!("two desks share the name {name}");
            }
            for (index, id) in desk.repos.iter().enumerate() {
                if self.repo(id).is_none() {
                    bail!("desk {name} shows repository {id:?}, which is not in `repos`");
                }
                if desk.repos[..index].contains(id) {
                    bail!("desk {name} lists repository {id:?} twice");
                }
            }
            for (index, entry) in desk.trackers.iter().enumerate() {
                if !is_id(&entry.id) {
                    bail!("tracker id {:?} must be lowercase letters, digits and dashes", entry.id);
                }
                if desk.trackers[..index].iter().any(|other| other.id == entry.id) {
                    bail!("two trackers of desk {name} share the id {:?}", entry.id);
                }
                if let Tracker::Linear { workspace } = &entry.tracker
                    && !Tracker::is_linear_workspace(workspace)
                {
                    bail!("tracker {:?} in desk {name} needs a Linear workspace URL key", entry.id);
                }
            }
            let known_tracker = |id: &str| (id.is_empty() && desk.trackers.is_empty()) || desk.tracker(id).is_some();
            for project in &desk.projects {
                if !known_tracker(&project.tracker) {
                    bail!("project {} in desk {name} uses unknown tracker id {:?}", project.key, project.tracker);
                }
            }
            for (index, view) in desk.views.iter().enumerate() {
                if !known_tracker(&view.tracker) {
                    bail!("view {:?} in desk {name} uses unknown tracker id {:?}", view.id, view.tracker);
                }
                if !is_id(&view.id) {
                    bail!("view id {:?} must be lowercase letters, digits and dashes", view.id);
                }
                if desk.views[..index].iter().any(|other| other.id == view.id) {
                    bail!("two views of desk {name} share the id {:?}", view.id);
                }
            }
        }
        for (index, project) in self.projects().enumerate() {
            let key = &project.key;
            // The key is the one tickets carry, so `ABC-134` finds its project.
            if !Project::is_key(key) {
                bail!("project key {key:?} must be a tracker project key such as ABC");
            }
            // A ticket finds its workflow steps by its project alone, so one project is in one desk.
            if self.projects().take(index).any(|other| other.key == *key) {
                bail!("two projects share the key {key}");
            }
            // An empty name would ask the tracker for a status it cannot have.
            if project.on_start.iter().chain(&project.on_pr_opened).any(|status| status.trim().is_empty()) {
                bail!("project {key} has a step with an empty status");
            }
            for (index, rule) in project.deploys.iter().enumerate() {
                // An empty text would match every message in the channel.
                for (name, value) in [("channel", &rule.channel), ("contains", &rule.contains), ("branch", &rule.branch), ("status", &rule.status)] {
                    if value.trim().is_empty() {
                        bail!("deploy rule {} of project {key} needs a {name}", index + 1);
                    }
                }
            }
        }
        for (index, repo) in self.repos.iter().enumerate() {
            if self.repos[..index].iter().any(|other| other.id == repo.id) {
                bail!("two repositories share the id {:?}", repo.id);
            }
            if repo.server.as_ref().is_some_and(|server| server.argv.is_empty()) {
                bail!("the server of repository {:?} needs a command", repo.id);
            }
        }
        Ok(())
    }

    pub fn desk(&self, name: &str) -> Option<&Desk> {
        self.desks.iter().find(|desk| desk.name == name)
    }

    pub fn desk_mut(&mut self, name: &str) -> Option<&mut Desk> {
        self.desks.iter_mut().find(|desk| desk.name == name)
    }

    /// Every project of every desk, in tab order.
    pub fn projects(&self) -> impl Iterator<Item = &Project> {
        self.desks.iter().flat_map(|desk| &desk.projects)
    }

    pub fn project(&self, key: &str) -> Option<&Project> {
        self.projects().find(|project| project.key == key)
    }

    pub fn project_mut(&mut self, key: &str) -> Option<&mut Project> {
        self.desks.iter_mut().flat_map(|desk| &mut desk.projects).find(|project| project.key == key)
    }

    /// The desk a ticket of this project is read and changed in: the one that
    /// lists the project, else the only desk there is. A view's query may
    /// return tickets of a project nobody listed, and one desk leaves no doubt.
    pub fn desk_of(&self, project: &str) -> Option<&Desk> {
        let listed = self.desks.iter().find(|desk| desk.projects.iter().any(|own| own.key == project));
        listed.or(match self.desks.as_slice() {
            [only] => Some(only),
            _ => None,
        })
    }

    /// The desk a repository's pull requests are read in: the first that
    /// shows it, else the first desk.
    pub fn desk_of_repo(&self, repo: &Repo) -> Option<&Desk> {
        self.desks.iter().find(|desk| repo.in_desk(desk)).or(self.desks.first())
    }

    /// The status this ticket moves to when its branch is created. None for a
    /// ticket whose project no desk lists: nobody said what its statuses mean.
    pub fn start_status(&self, key: &TicketKey) -> Option<&str> {
        self.project(key.project())?.on_start.as_deref()
    }

    /// The status this ticket moves to when its pull request opens.
    pub fn pr_status(&self, key: &TicketKey) -> Option<&str> {
        self.project(key.project())?.on_pr_opened.as_deref()
    }

    /// The tracker page of a ticket, when its desk has a tracker with pages.
    pub fn ticket_url(&self, key: &TicketKey) -> Option<String> {
        let desk = self.desk_of(key.project())?;
        let tracker = match (desk.project(key.project()), desk.trackers.as_slice()) {
            (Some(project), _) => desk.tracker(&project.tracker),
            (None, [only]) => Some(&only.tracker),
            _ => None,
        }?;
        tracker.ticket_url(key)
    }

    /// Every deploy rule with the desk and project it belongs to.
    pub fn deploys(&self) -> impl Iterator<Item = (&Desk, &Project, &DeployRule)> {
        self.desks.iter().flat_map(|desk| desk.projects.iter().flat_map(move |project| project.deploys.iter().map(move |rule| (desk, project, rule))))
    }

    pub fn poll_interval(&self) -> u64 {
        self.poll_seconds.max(10)
    }

    pub fn repo(&self, id: &str) -> Option<&Repo> {
        self.repos.iter().find(|repo| repo.id == id)
    }
}

impl Repo {
    /// Whether work on this project's tickets happens here. A repository that lists no project takes every project.
    pub fn in_project(&self, project: &str) -> bool {
        self.projects.is_empty() || self.projects.iter().any(|listed| listed == project)
    }

    /// Whether this desk's tab shows the repository.
    pub fn in_desk(&self, desk: &Desk) -> bool {
        desk.repos.contains(&self.id)
    }
}

const JIRA_MINE: &str = "assignee = currentUser() AND statusCategory != Done ORDER BY updated DESC";
const JIRA_WATCHING: &str = "watcher = currentUser() AND statusCategory != Done ORDER BY updated DESC";

impl Desk {
    /// Whether this text can name a desk: 1 to 40 letters, digits, spaces,
    /// dashes, dots or underscores, with no space at either end. The name is
    /// part of a keychain account, so it stays this plain.
    pub fn is_name(name: &str) -> bool {
        let plain = |c: char| c.is_alphanumeric() || matches!(c, ' ' | '-' | '.' | '_');
        (1..=40).contains(&name.chars().count()) && name.trim() == name && name.chars().all(plain)
    }

    pub fn project(&self, key: &str) -> Option<&Project> {
        self.projects.iter().find(|project| project.key == key)
    }

    pub fn tracker(&self, id: &str) -> Option<&Tracker> {
        self.trackers.iter().find(|entry| entry.id == id).map(|entry| &entry.tracker)
    }

    /// Adds or reconnects a tracker. The first one resolves any disconnected rows.
    pub fn upsert_tracker(&mut self, id: String, tracker: Tracker) {
        if let Some(entry) = self.trackers.iter_mut().find(|entry| entry.id == id) {
            entry.tracker = tracker;
        } else {
            if self.trackers.is_empty() {
                for target in self.projects.iter_mut().map(|p| &mut p.tracker).chain(self.views.iter_mut().map(|v| &mut v.tracker)) {
                    if target.is_empty() {
                        target.clone_from(&id);
                    }
                }
            }
            self.trackers.push(DeskTracker::new(id, tracker));
        }
    }

    /// Removing the last tracker leaves a disconnected desk. Otherwise, any
    /// rows using it must be reassigned explicitly; a query cannot be retargeted blindly.
    pub fn remove_tracker(&mut self, id: &str) -> Result<()> {
        if self.trackers.len() > 1 && (self.projects.iter().any(|p| p.tracker == id) || self.views.iter().any(|v| v.tracker == id)) {
            bail!("reassign this tracker's projects and views in Settings before disconnecting it");
        }
        self.trackers.retain(|entry| entry.id != id);
        if self.trackers.is_empty() {
            for target in self.projects.iter_mut().map(|p| &mut p.tracker).chain(self.views.iter_mut().map(|v| &mut v.tracker)) {
                target.clear();
            }
        }
        Ok(())
    }

    /// Give a Desk its first Views once it has a Tracker. Leave saved Views alone.
    pub fn ensure_starter_views(&mut self) {
        if self.views.is_empty() && !self.trackers.is_empty() {
            self.views = vec![self.starter_view(), self.watching_view("")];
        }
    }

    /// The first view a newly connected desk shows, so its tab shows tickets at once.
    pub fn starter_view(&self) -> View {
        let id = self.trackers.first().map_or("", |entry| entry.id.as_str());
        View {
            id: "mine".into(),
            name: "My open issues".into(),
            tracker: id.into(),
            query: match self.tracker(id) {
                Some(Tracker::Linear { .. }) => r#"{"assignee":{"isMe":{"eq":true}},"state":{"type":{"nin":["completed","canceled"]}}}"#.into(),
                _ => format!("{}{JIRA_MINE}", self.project_scope(id)),
            },
            group_by: GroupBy::Status,
        }
    }

    /// Open Tickets watched by the current user in this Desk's Projects on the Tracker,
    /// or anywhere on it when the Desk lists none.
    pub fn watching_view(&self, tracker_id: &str) -> View {
        let id = if tracker_id.is_empty() { self.trackers.first().map_or("", |entry| entry.id.as_str()) } else { tracker_id };
        let name = "Watching";
        View {
            id: unique_view_id(name, &self.views),
            name: name.into(),
            tracker: id.into(),
            query: match self.tracker(id) {
                Some(Tracker::Linear { .. }) => r#"{"subscribers":{"some":{"isMe":{"eq":true}}},"state":{"type":{"nin":["completed","canceled"]}}}"#.into(),
                _ => format!("{}{JIRA_WATCHING}", self.project_scope(id)),
            },
            group_by: GroupBy::Status,
        }
    }

    /// Use the same JQL for search and cache identity. Old starter Views were
    /// saved without a scope, or with the Projects listed when they were created.
    pub fn view_query<'a>(&self, view: &'a View) -> Cow<'a, str> {
        let saved = Cow::Borrowed(view.query.as_str());
        let clause = match view.id.as_str() {
            "mine" => JIRA_MINE,
            "watching" => JIRA_WATCHING,
            id if id.strip_prefix("watching-").is_some_and(|suffix| suffix.parse::<u32>().is_ok()) => JIRA_WATCHING,
            _ => return saved,
        };
        let Some(prefix) = view.query.strip_suffix(clause) else { return saved };
        // Recognize only prefixes emitted by project_scope, never arbitrary user JQL.
        let generated = prefix.is_empty()
            || prefix.strip_prefix("project = ").and_then(|s| s.strip_suffix(" AND ")).is_some_and(Project::is_key)
            || prefix.strip_prefix("project in (").and_then(|s| s.strip_suffix(") AND ")).is_some_and(|keys| keys.split(", ").all(Project::is_key));
        if !generated || !matches!(self.tracker(&view.tracker), Some(Tracker::Jira { .. })) {
            return saved;
        }
        let scope = self.project_scope(&view.tracker);
        if scope.is_empty() || scope == prefix { saved } else { Cow::Owned(format!("{scope}{clause}")) }
    }

    /// The JQL prefix limiting a starter View to this Desk's Projects on the Tracker; empty when it lists none.
    fn project_scope(&self, tracker_id: &str) -> String {
        let keys: Vec<&str> = self.projects.iter().filter(|project| project.tracker == tracker_id).map(|project| project.key.as_str()).collect();
        match keys.as_slice() {
            [] => String::new(),
            [key] => format!("project = {key} AND "),
            keys => format!("project in ({}) AND ", keys.join(", ")),
        }
    }

    /// Adds a view, or replaces the one with the same id in place.
    pub fn upsert_view(&mut self, view: View) {
        match self.views.iter_mut().find(|existing| existing.id == view.id) {
            Some(existing) => *existing = view,
            None => self.views.push(view),
        }
    }
}

impl Project {
    /// Whether this text can be a project's key: the project part of a ticket key, such as `ABC`.
    pub fn is_key(key: &str) -> bool {
        TicketKey::parse(&format!("{key}-1")).is_some_and(|ticket| ticket.project() == key)
    }
}

fn is_id(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// An id made from a name: `My Sprint!` becomes `my-sprint`.
pub fn id_from_name(name: &str) -> String {
    let id = crate::workitem::slug(name, 40);
    if id.is_empty() { "view".into() } else { id }
}

/// Allocate an id without replacing any View. The display name is unchanged.
pub fn unique_view_id(name: &str, views: &[View]) -> String {
    let base = id_from_name(name);
    let taken = |id: &str| views.iter().any(|view| view.id == id);
    if !taken(&base) {
        return base;
    }
    (2..).map(|suffix| format!("{base}-{suffix}")).find(|id| !taken(id)).expect("a free view id")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summary_rules_load_partial_configs_and_round_trip() {
        let configured: Config =
            serde_json::from_str(r#"{"summary":{"days":150,"include_watched_tickets":true,"ticket_comments":false,"extra_jql":" project = ABC "}}"#).unwrap();
        assert_eq!(configured.summary.days(), 90);
        assert_eq!(SummaryRules { days: 0, ..SummaryRules::default() }.days(), 1);
        assert!(configured.summary.ticket_status_changes && configured.summary.include_assigned_tickets && configured.summary.include_prs);
        assert!(configured.summary.include_slack_mentions && configured.summary.include_slack_dms);
        let disabled: Config = serde_json::from_str(r#"{"summary":{"include_slack_mentions":false,"include_slack_dms":false}}"#).unwrap();
        assert!(!disabled.summary.include_slack_mentions && !disabled.summary.include_slack_dms);
        assert_eq!(serde_json::from_str::<Config>(&serde_json::to_string(&disabled).unwrap()).unwrap(), disabled);
        assert!(!configured.summary.ticket_comments);
        assert_eq!(configured.summary.extra_jql(), Some("project = ABC"));
        assert_eq!(serde_json::from_str::<Config>(&serde_json::to_string(&configured).unwrap()).unwrap(), configured);
    }

    #[test]
    fn summary_watches_by_default_in_config_files_but_preserves_an_explicit_opt_out() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.json");
        let rules = [r#"{"desks":[{"name":"work"}]}"#, r#"{"summary":{"days":7}}"#, r#"{"summary":{"include_watched_tickets":false}}"#].map(|json| {
            std::fs::write(&path, json).unwrap();
            Config::load(&path).unwrap()
        });
        assert_eq!(rules.each_ref().map(|config| config.summary.include_watched_tickets), [true, true, false]);
        assert_eq!(rules[0].summary, SummaryRules::default());
        assert_eq!(rules[0].summary.days(), 14);
        rules[2].save(&path).unwrap();
        assert!(!Config::load(&path).unwrap().summary.include_watched_tickets);
    }

    #[test]
    fn the_default_claude_commit_generator_has_no_tools() {
        let dir = tempfile::tempdir().unwrap();
        let config = Config::load(&dir.path().join("config.json")).unwrap();
        let claude = config.agents.iter().find(|agent| agent.name == "claude").unwrap();
        assert_eq!(claude.oneshot, ["claude", "-p", "--tools", "", "--strict-mcp-config"]);
        assert_eq!(config.commit.generator, claude.oneshot);
    }

    #[test]
    fn a_server_needs_a_command() {
        let server = |argv: &[&str]| -> Config {
            serde_json::from_value(
                serde_json::json!({ "repos": [{ "id": "shop", "path": "/tmp/shop", "server": { "argv": argv, "url": "http://localhost:{port}/" } }] }),
            )
            .unwrap()
        };
        assert!(server(&["bun", "dev"]).check().is_ok());
        assert_eq!(server(&[]).check().unwrap_err().to_string(), "the server of repository \"shop\" needs a command");
    }

    fn project(key: &str) -> Project {
        Project { key: key.into(), ..Default::default() }
    }

    fn desk(name: &str, projects: Vec<Project>) -> Desk {
        Desk { name: name.into(), projects, ..Default::default() }
    }

    #[test]
    fn read_only_defaults_off_and_round_trips_at_all_three_levels() {
        let text = r#"{
            "desks": [{"name":"Lab","repos":["app"],"trackers":[{"id":"bugs","tracker":{"provider":"jira","host":"https://tracker.invalid","email":"tester@example.test"}}]}],
            "repos": [{"id":"app","path":"/fixture/app"}]
        }"#;
        let mut config: Config = serde_json::from_str(text).unwrap();
        let pointers = ["/desks/0/read_only", "/desks/0/trackers/0/read_only", "/repos/0/read_only"];
        assert!(!config.desks[0].read_only && !config.desks[0].trackers[0].read_only && !config.repos[0].read_only);
        let unmarked = serde_json::to_value(&config).unwrap();
        assert!(pointers.iter().all(|path| unmarked.pointer(path).is_none()));

        config.desks[0].read_only = true;
        config.desks[0].trackers[0].read_only = true;
        config.repos[0].read_only = true;
        config.desks[0].upsert_tracker("bugs".into(), Tracker::jira("other-tracker.invalid", "tester@example.test"));
        let marked = serde_json::to_value(&config).unwrap();
        assert!(pointers.iter().all(|path| marked.pointer(path).and_then(serde_json::Value::as_bool) == Some(true)));
        assert_eq!(serde_json::from_value::<Config>(marked).unwrap(), config);
    }

    #[test]
    fn each_project_names_its_own_statuses_and_a_ticket_finds_its_desk() {
        let mut config: Config = serde_json::from_value(serde_json::json!({
            "desks": [
                { "name": "acme", "trackers": [
                  { "id": "jira", "tracker": { "provider": "jira", "host": "https://acme.atlassian.net/", "email": "me@acme.test" } },
                  { "id": "linear", "tracker": { "provider": "linear", "workspace": "acme" } }
                  ],
                  "projects": [{ "key": "ABC", "tracker": "jira", "on_start": "진행 중", "on_pr_opened": "리뷰 중" }, { "key": "XYZ", "tracker": "linear", "on_start": "개발중" }] },
                { "name": "lab", "projects": [{ "key": "LAB" }] }
            ]
        }))
        .unwrap();
        let key = |text: &str| TicketKey::parse(text).unwrap();
        assert_eq!(config.start_status(&key("XYZ-1")), Some("개발중"));
        assert_eq!(config.pr_status(&key("XYZ-1")), None);
        assert_eq!(config.pr_status(&key("ABC-1")), Some("리뷰 중"));
        assert_eq!(config.start_status(&key("OPS-1")), None, "a ticket of a project no desk lists does not move");
        assert_eq!(config.ticket_url(&key("ABC-7")).as_deref(), Some("https://acme.atlassian.net/browse/ABC-7"));
        assert_eq!(config.ticket_url(&key("XYZ-7")).as_deref(), Some("https://linear.app/acme/issue/XYZ-7"));
        assert_eq!(config.ticket_url(&key("LAB-7")), None, "its desk has no tracker");
        assert_eq!(config.desk_of("OPS").map(|desk| desk.name.as_str()), None, "two desks: nobody can say which one");
        assert_eq!(config.projects().map(|project| project.key.as_str()).collect::<Vec<_>>(), ["ABC", "XYZ", "LAB"]);
        assert!(config.check().is_ok());

        config.desks[0].projects[0].on_pr_opened = Some(" ".into());
        assert_eq!(config.check().unwrap_err().to_string(), "project ABC has a step with an empty status");
        config.desks[0].projects[0].on_pr_opened = None;
        config.desks[1].projects.push(project("ABC"));
        assert_eq!(config.check().unwrap_err().to_string(), "two projects share the key ABC");
        config.desks[1].projects[1].key = "my project".into();
        assert_eq!(config.check().unwrap_err().to_string(), "project key \"my project\" must be a tracker project key such as ABC");
    }

    #[test]
    fn a_desk_has_a_plain_unique_name() {
        for name in ["work", "My Team", "acme-2.kr", "회사"] {
            assert!(Desk::is_name(name), "{name}");
        }
        for name in ["", " work", "work ", "a/b", "a\"b", "tab\there", &"x".repeat(41)] {
            assert!(!Desk::is_name(name), "{name:?}");
        }
        let config = Config { desks: vec![desk("work", vec![]), desk("work", vec![])], ..Default::default() };
        assert_eq!(config.check().unwrap_err().to_string(), "two desks share the name work");
    }

    #[test]
    fn the_only_desk_takes_every_ticket_and_a_desk_shows_the_repositories_it_lists() {
        let repo = |id: &str| -> Repo { serde_json::from_value(serde_json::json!({ "id": id, "path": format!("/{id}") })).unwrap() };
        let one = Config { desks: vec![desk("work", vec![project("ABC")])], ..Default::default() };
        assert_eq!(one.desk_of("OPS").map(|desk| desk.name.as_str()), Some("work"));
        let mut two = Config {
            desks: vec![desk("work", vec![project("ABC"), project("XYZ")]), desk("lab", vec![project("LAB")])],
            repos: vec![repo("shop"), repo("pay"), repo("lab")],
            ..Default::default()
        };
        two.desks[0].repos = vec!["shop".into(), "pay".into()];
        two.desks[1].repos = vec!["pay".into()];
        assert_eq!(two.desk_of("XYZ").map(|desk| desk.name.as_str()), Some("work"));
        fn shown<'a>(config: &'a Config, id: &str) -> Vec<&'a str> {
            let repo = config.repo(id).unwrap();
            config.desks.iter().filter(|desk| repo.in_desk(desk)).map(|desk| desk.name.as_str()).collect()
        }
        assert_eq!(shown(&two, "pay"), ["work", "lab"]);
        assert_eq!(shown(&two, "lab"), [""; 0], "a repository no desk lists is hidden");
        assert_eq!(two.desk_of_repo(&repo("pay")).map(|desk| desk.name.as_str()), Some("work"));
        assert_eq!(two.desk_of_repo(&repo("lab")).map(|desk| desk.name.as_str()), Some("work"), "a hidden one reads in the first desk");
        assert!(two.check().is_ok());

        two.desks.push(desk("new", vec![]));
        assert_eq!(two.desks[2].repos, [""; 0], "a new desk starts empty");
        two.desks[1].repos.push("ghost".into());
        assert_eq!(two.check().unwrap_err().to_string(), "desk lab shows repository \"ghost\", which is not in `repos`");
        two.desks[1].repos = vec!["pay".into(), "pay".into()];
        assert_eq!(two.check().unwrap_err().to_string(), "desk lab lists repository \"pay\" twice");
        two.desks[1].repos.pop();

        assert!(two.remove_repo("pay"));
        assert!(!two.remove_repo("pay"));
        assert_eq!((two.desks[0].repos.as_slice(), two.desks[1].repos.as_slice()), (&["shop".to_owned()][..], &[][..]));
    }

    #[test]
    fn a_file_from_before_desks_listed_repositories_keeps_what_each_showed() {
        let path = std::env::temp_dir().join(format!("hj-desk-tabs-{}.json", std::process::id()));
        std::fs::write(
            &path,
            serde_json::json!({
                "desks": [
                    { "name": "work", "projects": [{ "key": "ABC" }] },
                    { "name": "lab", "projects": [{ "key": "LAB" }] },
                    { "name": "new", "repos": [] }
                ],
                "repos": [
                    { "id": "shop", "path": "/shop", "projects": ["ABC"] },
                    { "id": "both", "path": "/both", "projects": ["ABC", "LAB"] },
                    { "id": "loose", "path": "/loose" }
                ]
            })
            .to_string(),
        )
        .unwrap();
        let config = Config::load(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        let listed: Vec<_> = config.desks.iter().map(|desk| desk.repos.join(",")).collect();
        assert_eq!(listed, ["shop,both,loose", "both", ""], "a repository with no project stays in the first desk only, and a listed desk keeps its list");
    }

    #[test]
    fn a_deploy_rule_belongs_to_its_project_and_needs_its_text() {
        let rule =
            DeployRule {
                channel: "C1".into(), contains: "deploy finished".into(), repo: None, branch: "dev".into(), status: "dev 반영".into(), enabled: true
            };
        let with = |rule: DeployRule| Config {
            desks: vec![desk("work", vec![Project { deploys: vec![rule], ..project("ABC") }, project("PAY")])],
            ..Default::default()
        };
        let config = with(rule.clone());
        assert!(config.check().is_ok());
        assert_eq!(
            config.deploys().map(|(desk, project, rule)| (desk.name.as_str(), project.key.as_str(), rule.status.as_str())).collect::<Vec<_>>(),
            [("work", "ABC", "dev 반영")]
        );
        let err = with(DeployRule { contains: " ".into(), ..rule.clone() }).check().unwrap_err();
        assert_eq!(err.to_string(), "deploy rule 1 of project ABC needs a contains");
        assert!(with(DeployRule { channel: String::new(), ..rule }).check().is_err());
        assert_eq!(Config::default().poll_interval(), 60);
        assert_eq!(Config { poll_seconds: 1, ..Default::default() }.poll_interval(), 10);
        let old: Config = serde_json::from_str(r#"{"desks":[{"name":"work"}]}"#).unwrap();
        assert_eq!(old.poll_seconds, 60);
    }

    #[test]
    fn missing_file_loads_defaults_and_round_trips() {
        let dir = std::env::temp_dir().join(format!("hj-desk-config-{}", std::process::id()));
        let path = dir.join("config.json");
        let mut config = Config::load(&path).unwrap();
        assert_eq!(config.agents.iter().map(|a| a.name.as_str()).collect::<Vec<_>>(), ["claude", "gpt", "agy", "pi"]);
        config.desks.push(desk("work", vec![project("ABC")]));
        let tab = config.desk_mut("work").unwrap();
        tab.upsert_view(View {
            id: "mine".into(),
            name: "Mine".into(),
            tracker: String::new(),
            query: "assignee = currentUser()".into(),
            group_by: GroupBy::Sprint,
        });
        tab.upsert_view(View {
            id: "mine".into(),
            name: "My tickets".into(),
            tracker: String::new(),
            query: "assignee = currentUser()".into(),
            group_by: GroupBy::Status,
        });
        config.save(&path).unwrap();
        let again = Config::load(&path).unwrap();
        assert_eq!(again, config);
        assert_eq!((again.desks[0].views.len(), again.desks[0].views[0].name.as_str()), (1, "My tickets"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_connected_desk_without_views_starts_with_my_open_issues_and_watching() {
        let dir = std::env::temp_dir().join(format!("hj-desk-config-first-{}", std::process::id()));
        let path = dir.join("config.json");
        std::fs::create_dir_all(&dir).unwrap();
        let tracker = r#"{"provider": "jira", "host": "https://acme.atlassian.net", "email": "me@acme.test"}"#;
        std::fs::write(
            &path,
            format!(
                r#"{{"desks": [{{"name": "work", "tracker": {tracker}, "projects": [{{"key": "ABC"}}, {{"key": "XYZ"}}]}}, {{"name": "one", "tracker": {tracker}, "projects": [{{"key": "OPS"}}]}}, {{"name": "any", "tracker": {tracker}}}, {{"name": "off"}}, {{"name": "lf", "trackers": [{{"id": "linear-team", "tracker": {{"provider": "linear", "workspace": "example"}}}}]}}]}}"#
            ),
        )
        .unwrap();
        let config = Config::load(&path).unwrap();
        for desk in config.desks.iter().filter(|desk| !desk.trackers.is_empty()) {
            assert_eq!(
                desk.views.iter().map(|v| (v.id.as_str(), v.name.as_str(), v.tracker.as_str(), v.group_by)).collect::<Vec<_>>(),
                [
                    ("mine", "My open issues", desk.trackers[0].id.as_str(), GroupBy::Status),
                    ("watching", "Watching", desk.trackers[0].id.as_str(), GroupBy::Status),
                ]
            );
        }
        // Both starter Views share the Desk's project scope; with no project listed they cover the whole site.
        for (desk, scope) in config.desks[..3].iter().zip(["project in (ABC, XYZ) AND ", "project = OPS AND ", ""]) {
            let rest = "currentUser() AND statusCategory != Done ORDER BY updated DESC";
            assert_eq!([&desk.views[0].query, &desk.views[1].query], [&format!("{scope}assignee = {rest}"), &format!("{scope}watcher = {rest}")]);
        }
        assert!(config.desks[3].views.is_empty(), "no tracker, no view");
        let linear = &config.desks[4];
        assert_eq!(linear.views[0].query, r#"{"assignee":{"isMe":{"eq":true}},"state":{"type":{"nin":["completed","canceled"]}}}"#);
        assert_eq!(linear.views[1].query, r#"{"subscribers":{"some":{"isMe":{"eq":true}}},"state":{"type":{"nin":["completed","canceled"]}}}"#);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn watching_view_uses_the_selected_tracker_and_allocates_a_free_id() {
        let mut desk = Desk {
            trackers: vec![
                DeskTracker::new("jira", Tracker::jira("example.atlassian.net", "demo@example.test")),
                DeskTracker::new("linear", Tracker::Linear { workspace: "test".into() }),
            ],
            projects: vec![Project { tracker: "jira".into(), ..project("OPS") }, Project { tracker: "linear".into(), ..project("LIN") }],
            ..Default::default()
        };
        let jira = desk.watching_view("");
        assert_eq!(
            jira,
            View {
                id: "watching".into(),
                name: "Watching".into(),
                tracker: "jira".into(),
                query: "project = OPS AND watcher = currentUser() AND statusCategory != Done ORDER BY updated DESC".into(),
                group_by: GroupBy::Status,
            }
        );
        desk.views.push(jira);
        let linear = desk.watching_view("linear");
        assert_eq!((linear.id.as_str(), linear.name.as_str(), linear.tracker.as_str(), linear.group_by), ("watching-2", "Watching", "linear", GroupBy::Status));
        assert_eq!(linear.query, r#"{"subscribers":{"some":{"isMe":{"eq":true}}},"state":{"type":{"nin":["completed","canceled"]}}}"#);
    }

    #[test]
    fn legacy_spaces_load_and_save_as_desks() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.json");
        let legacy = serde_json::json!({
            "spaces": [{
                "name": "Shop",
                "tracker": { "provider": "jira", "host": "example.atlassian.net", "email": "demo@example.test" },
                "views": [{ "id": "mine", "name": "Mine", "query": "project = ABC" }],
                "projects": [{ "key": "ABC" }]
            }],
            "repos": [{ "id": "shop", "path": "/fixture/shop", "projects": ["ABC"] }]
        });
        std::fs::write(&path, serde_json::to_vec(&legacy).unwrap()).unwrap();

        let config = Config::load(&path).unwrap();
        let desk = config.desk("Shop").expect("legacy Desk is retained");
        assert_eq!(desk.repos, ["shop"]);
        assert!(desk.tracker("jira").is_some());
        assert_eq!(desk.views[0].tracker, "jira");
        assert_eq!(desk.projects[0].tracker, "jira");
        config.save(&path).unwrap();

        let saved: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert!(saved.get("spaces").is_none());
        assert_eq!(saved["desks"][0]["name"], "Shop");
        assert_eq!(Config::load(&path).unwrap(), config);
    }

    #[test]
    fn old_desk_tracker_migrates_projects_and_saved_views() {
        let dir = std::env::temp_dir().join(format!("hj-desk-trackers-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.json");
        std::fs::write(&path, r#"{"desks":[{"name":"Acme","tracker":{"provider":"jira","host":"https://example.atlassian.net","email":"demo@example.test"},"projects":[{"key":"ABC"}],"views":[{"id":"my-view","name":"My view","query":"project = ABC"}]}]}"#).unwrap();
        let mut config = Config::load(&path).unwrap();
        let desk = &config.desks[0];
        assert_eq!(desk.trackers[0].id, "jira");
        assert_eq!(desk.projects[0].tracker, "jira");
        assert_eq!(desk.views[0].tracker, "jira");
        assert_eq!(desk.views[0].query, "project = ABC");
        config.save(&path).unwrap();
        assert_eq!(Config::load(&path).unwrap(), config);

        config.desks[0].projects[0].tracker = "missing".into();
        assert!(config.check().unwrap_err().to_string().contains("project ABC in desk Acme uses unknown tracker id"));
        config.desks[0].projects[0].tracker = "jira".into();
        config.desks[0].views[0].tracker = "missing".into();
        assert!(config.check().unwrap_err().to_string().contains("view \"my-view\" in desk Acme uses unknown tracker id"));
        config.desks[0].views[0].tracker = "jira".into();
        let duplicate = config.desks[0].trackers[0].clone();
        config.desks[0].trackers.push(duplicate);
        assert!(config.check().unwrap_err().to_string().contains("two trackers of desk Acme share the id"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn the_old_layout_is_refused_rather_than_read_as_empty() {
        let dir = std::env::temp_dir().join(format!("hj-desk-config-old-{}", std::process::id()));
        let path = dir.join("config.json");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(&path, r#"{"projects": [{"key": "ABC"}]}"#).unwrap();
        assert!(Config::load(&path).unwrap_err().to_string().contains("move them into `desks`"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn rejects_bad_and_duplicate_view_ids() {
        let view = |id: &str| View { id: id.into(), name: "n".into(), tracker: String::new(), query: "q".into(), group_by: GroupBy::None };
        let with = |views: Vec<View>| Config {
            desks: vec![Desk { views, ..desk("work", vec![]) }, Desk { views: vec![view("a")], ..desk("lab", vec![]) }],
            ..Default::default()
        };
        assert!(with(vec![view("My View")]).check().is_err());
        assert!(with(vec![view("a"), view("a")]).check().is_err());
        assert!(with(vec![view("a")]).check().is_ok(), "two desks may each have a view `a`");
    }

    #[test]
    fn server_takes_the_next_free_port() {
        let spec =
            ServerSpec { argv: vec!["pnpm".into(), "dev".into(), "--port".into(), "{port}".into()], url: "https://app-local.test:{port}/".into(), port: 3394 };
        let advertised = ["https://app-local.test:3394/", "https://app-local.test:3396/"];
        let port = spec.free_port(&advertised, &HashSet::new()).unwrap();
        assert_eq!(port, 3395);
        assert_eq!(spec.free_port(&advertised, &HashSet::from([port])), Some(3397));
        assert_eq!(spec.fill(&spec.url, port, "feature/ABC-1-x"), "https://app-local.test:3395/");
        assert_eq!(spec.fill("{keys}/{slug}", port, "feature/ABC-1,ABC-2-x"), "ABC-1-ABC-2/feature-abc-1-abc-2-x");
    }
}
