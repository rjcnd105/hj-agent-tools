//! The desk's read model. The window can render a snapshot without doing I/O.

pub mod feed;
pub mod git_logs;
pub(crate) mod git_runner;
mod hook_trace;

use anyhow::{Result, anyhow};
use hj_desk_core::action::{Env, RefTarget, RepoEnv, Step, Target, Tracking, ViewOp};
use hj_desk_core::automation::{self, Audit, Message};
use hj_desk_core::config::{self, Config, Desk, Tracker};
use hj_desk_core::diff::{self, DraftStat};
use hj_desk_core::exec::Services;
use hj_desk_core::forge::{Forge, ForgeRef, PrState, PullRequest, ReviewState};
use hj_desk_core::git::{self, Branch, Commit, FileStatus, RefKind, Remote, Stash, Tag, Worktree};
use hj_desk_core::herdr::{self, Terminal};
use hj_desk_core::run::{Cmd, Runner};
use hj_desk_core::store;
use hj_desk_core::ticket::{Comment, GroupBy, Status, Ticket, TicketKey, TrackerSource, Trackers, Transition};
use hj_desk_core::undo;
use hj_desk_core::workitem::{self, WorkItem};
use hj_desk_providers::http::{Http, Ureq};
use hj_desk_providers::{slack, time};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

pub struct Backend {
    pub runner: Arc<dyn Runner>,
    pub(crate) git: Arc<git_runner::GitRunner>,
    #[cfg(test)]
    pub demo_runner: Option<Arc<crate::demo::DemoRunner>>,
    pub config_path: PathBuf,
    pub audit: Audit,
    /// Views use their configured connection; bare keys use their project's connection.
    pub trackers: Trackers,
    /// Each project's workflow statuses, read once per backend; `load` fills it.
    pub statuses: Mutex<BTreeMap<String, Vec<Status>>>,
    pub forges: BTreeMap<String, Box<dyn Forge>>,
    pub forge_refs: BTreeMap<String, ForgeRef>,
    pub forge_problems: BTreeMap<String, String>,
    /// What a Connect form checks a token against.
    pub http: Arc<dyn Http>,
    /// One read-only Slack connection per Desk with a token, for Summary and deploy channels.
    /// A missing token is a problem only for a Desk with an enabled deploy rule.
    pub slack: BTreeMap<String, Slack>,
    pub slack_problems: BTreeMap<String, String>,
    /// Where `automation::State` is kept. Only the deploy poll writes it.
    pub automation_state: PathBuf,
    pub state_dir: PathBuf,
    pub use_wt: bool,
    /// Builds the backend a changed config needs from what outlives the change:
    /// the runner and settings file live, the fakes in the demo.
    pub reconnect: Arc<dyn Fn(&Config) -> Backend + Send + Sync>,
}

pub struct Slack {
    pub http: Arc<dyn Http>,
    pub token: String,
}

impl Slack {
    /// The newest messages of a channel, oldest first.
    pub fn history(&self, channel: &str) -> Result<Vec<Message>> {
        slack::history(self.http.as_ref(), &self.token, channel, None)
    }

    pub fn is_bot(&self) -> bool {
        self.token.starts_with("xoxb-")
    }

    pub fn identity(&self) -> Result<slack::Identity> {
        slack::identity(self.http.as_ref(), &self.token)
    }

    pub fn recent_mentions(&self, me: &slack::Identity, since: i64, limit: usize) -> Result<slack::SummaryBatch> {
        let mut batch = slack::recent_mentions(self.http.as_ref(), &self.token, &me.user_id, since, limit)?;
        for message in batch.messages.iter_mut().filter(|message| message.url.is_empty()) {
            message.url = slack::permalink(&me.url, &message.channel_id, &message.ts);
        }
        Ok(batch)
    }

    pub fn recent_dms(&self, me: &slack::Identity, since: i64, limit: usize, cursor: &slack::DmCursor) -> Result<slack::DmPage> {
        slack::recent_dms(self.http.as_ref(), &self.token, &me.user_id, &me.url, since, limit, cursor)
    }
}

impl Backend {
    pub(crate) fn forge_write_problem(&self, repo: &str) -> Option<&'static str> {
        match self.forges.get(repo) {
            None => Some("No Forge connected"),
            Some(forge) if forge.is_read_only() => Some("This Forge is read-only"),
            Some(_) => None,
        }
    }

    pub fn connect(config: &Config, runner: Arc<dyn Runner>, config_path: PathBuf) -> Self {
        Self::connect_with_logs(config, runner, config_path, git_logs::GitLogs::default())
    }

    fn connect_with_logs(config: &Config, base: Arc<dyn Runner>, config_path: PathBuf, logs: git_logs::GitLogs) -> Self {
        let git = Arc::new(git_runner::GitRunner::new(base.clone(), config, logs.clone()));
        let runner: Arc<dyn Runner> = git.clone();
        let trackers = hj_desk_providers::trackers(config, runner.as_ref());
        let mut factory = hj_desk_providers::Forges::default();
        let mut forges = BTreeMap::new();
        let mut forge_refs = BTreeMap::new();
        let mut forge_problems = BTreeMap::new();
        for repo in &config.repos {
            let forge = repo.forge.clone().or_else(|| git::origin_forge(runner.as_ref(), &repo.path));
            if let Some(forge) = forge {
                match factory.connect(&forge, config, repo, runner.clone()) {
                    Ok(provider) => {
                        forges.insert(repo.id.clone(), provider);
                    }
                    Err(err) => {
                        forge_problems.insert(repo.id.clone(), format!("{err:#}"));
                    }
                }
                forge_refs.insert(repo.id.clone(), forge);
            }
        }
        let http: Arc<dyn Http> = Arc::new(Ureq::new());
        let mut slack = BTreeMap::new();
        let mut slack_problems = BTreeMap::new();
        for desk in &config.desks {
            match hj_desk_providers::desk_secret(runner.as_ref(), hj_desk_providers::SLACK_TOKEN, &desk.name) {
                Ok(token) => drop(slack.insert(desk.name.clone(), Slack { http: http.clone(), token })),
                Err(err) if desk.projects.iter().any(|project| project.deploys.iter().any(|rule| rule.enabled)) => {
                    slack_problems.insert(desk.name.clone(), err.to_string());
                }
                Err(_) => {}
            }
        }
        let use_wt = runner.run(&Cmd::new("wt").arg("--version")).is_ok_and(|out| out.code == 0);
        let audit = Audit::new(Audit::default_path());
        let automation_state = automation::State::default_path();
        let reconnect = {
            let config_path = config_path.clone();
            Arc::new(move |config: &Config| Backend::connect_with_logs(config, base.clone(), config_path.clone(), logs.clone()))
        };
        Self {
            runner,
            git,
            #[cfg(test)]
            demo_runner: None,
            config_path,
            audit,
            trackers,
            statuses: Mutex::default(),
            forges,
            forge_refs,
            forge_problems,
            http,
            slack,
            slack_problems,
            automation_state,
            state_dir: state_dir(),
            use_wt,
            reconnect,
        }
    }

    #[cfg(test)]
    pub fn services(&self) -> Services<'_> {
        self.services_with(self.runner.as_ref())
    }

    pub(crate) fn services_with<'a>(&'a self, runner: &'a dyn Runner) -> Services<'a> {
        Services { runner, tickets: &self.trackers, forges: &self.forges }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Snapshot {
    pub envs: Vec<RepoEnv>,
    pub items: Vec<WorkItem>,
    pub repos: Vec<RepoData>,
    pub terminals: Vec<Terminal>,
    #[serde(skip)]
    pub herdr_spaces: Vec<herdr::Space>,
    pub herdr_error: Option<String>,
    /// Each project's workflow statuses. A project with neither statuses nor
    /// a problem here has no connected tracker or has not been read yet.
    pub statuses: BTreeMap<String, Vec<Status>>,
    pub status_problems: BTreeMap<String, String>,
    pub use_wt: bool,
    /// Saved search results by view ID, in the one desk this file represents.
    pub ticket_views: BTreeMap<String, TicketView>,
    /// Recently opened Ticket documents, scoped to the connection that returned them.
    pub ticket_details: Vec<CachedTicketDetail>,
    #[serde(default)]
    pub feed: Vec<hj_desk_core::feed::FeedItem>,
    #[serde(default)]
    pub feed_fetched_at: Option<i64>,
    #[serde(default)]
    pub feed_problems: BTreeMap<String, String>,
    #[serde(default)]
    pub(crate) feed_connections: BTreeMap<String, feed::FeedConnection>,
    /// Per-source sequence of feed observations; unrelated cache writes leave it unchanged.
    #[serde(default)]
    pub(crate) feed_observations: BTreeMap<String, u64>,
    #[serde(default, skip_serializing_if = "hj_desk_core::config::SummaryRules::is_default")]
    pub(crate) feed_rules: hj_desk_core::config::SummaryRules,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TicketView {
    pub tracker_id: String,
    pub tracker: Tracker,
    pub query: String,
    pub group_by: GroupBy,
    pub fetched_at: i64,
    pub tickets: Vec<Ticket>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepoData {
    pub id: String,
    pub branches: Vec<Branch>,
    /// Optional Draft facts per Worktree, keyed by its path (also for detached HEADs).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub drafts: BTreeMap<PathBuf, DraftStat>,
    pub stashes: Vec<Stash>,
    pub tags: Vec<Tag>,
    pub remotes: Vec<Remote>,
    pub prs: Vec<PullRequest>,
    #[serde(default)]
    pub forge_account: Option<String>,
    #[serde(default)]
    pub prs_fetched_at: Option<i64>,
    pub error: Option<String>,
    pub pr_error: Option<String>,
}

pub struct TerminalActivity {
    pub terminal: usize,
    pub item: Option<usize>,
    pub previous: Terminal,
}

/// The cache schema (including nested core types) is covered by the demo golden test.
pub const SNAPSHOT_VERSION: u32 = 8;

fn desk_cache_name(desk: &Desk) -> String {
    let slug = workitem::slug(&desk.name, 40);
    if slug == desk.name {
        return slug;
    }
    // Names such as `My Team` and `my-team` are both legal even on a case-insensitive filesystem.
    let hash = desk.name.bytes().fold(0xcbf29ce484222325_u64, |hash, byte| (hash ^ u64::from(byte)).wrapping_mul(0x100000001b3));
    format!("{slug}~{hash:016x}")
}

pub fn state_dir() -> PathBuf {
    std::env::var_os("HJ_DESK_STATE")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".local/state/hj-desk"))
}

fn read_desk_cache(state_dir: &Path, desk: &Desk) -> Option<store::Stored<Snapshot>> {
    let dir = state_dir.join("snapshot");
    let name = desk_cache_name(desk);
    // Version 7 lacks comment author IDs, 6 also lacks Ticket parents, and 5 omits Draft facts.
    store::load_versions(&dir, &name, &[SNAPSHOT_VERSION, 7, 6, 5])
}

pub fn load_startup_cache(state_dir: &Path, config: &Config, desk: &Desk) -> Option<(store::Stored<Snapshot>, feed::FeedRefresh)> {
    let mut stored = read_desk_cache(state_dir, desk)?;
    stored.data = stored.data.for_desk(config, desk);
    let staged_feed = feed::FeedRefresh::cached_snapshot(&stored.data);
    feed::withhold_inferred(&mut stored.data, config);
    Some((stored, staged_feed))
}

#[cfg(test)]
pub fn load_cache(state_dir: &Path, config: &Config, desk: &Desk) -> Option<store::Stored<Snapshot>> {
    load_startup_cache(state_dir, config, desk).map(|(cache, _)| cache)
}

#[cfg(test)]
pub fn save_cache(state_dir: &Path, config: &Config, desk: &Desk, snapshot: &Snapshot, view: Option<(String, TicketView)>) -> std::io::Result<()> {
    let views = view.map(|(id, view)| BTreeMap::from([(id, Arc::new(view))]));
    publish_cache(state_dir, config, desk, snapshot, views)
}

#[cfg(test)]
pub fn publish_cache(
    state_dir: &Path,
    config: &Config,
    desk: &Desk,
    snapshot: &Snapshot,
    views: Option<BTreeMap<String, Arc<TicketView>>>,
) -> std::io::Result<()> {
    write_desk_cache(state_dir, config, desk, snapshot, DirtyCache { snapshot: views.is_none(), views: views.unwrap_or_default() })
}

#[derive(Default)]
struct DirtyCache {
    snapshot: bool,
    views: BTreeMap<String, Arc<TicketView>>,
}

pub struct CacheBatch {
    state_dir: PathBuf,
    config: Arc<Config>,
    snapshot: Arc<Snapshot>,
    desks: BTreeMap<String, DirtyCache>,
}

impl CacheBatch {
    pub fn new(state_dir: PathBuf, config: Arc<Config>, snapshot: Arc<Snapshot>) -> Self {
        Self { state_dir, config, snapshot, desks: BTreeMap::new() }
    }

    pub fn mark_snapshot(&mut self, desk: String) {
        self.desks.entry(desk).or_default().snapshot = true;
    }

    pub fn mark_views(&mut self, desk: String, views: BTreeMap<String, Arc<TicketView>>) {
        self.desks.entry(desk).or_default().views.extend(views);
    }

    fn merge(&mut self, newer: Self) {
        self.config = newer.config;
        self.snapshot = newer.snapshot;
        for (name, incoming) in newer.desks {
            let pending = self.desks.entry(name).or_default();
            pending.snapshot |= incoming.snapshot;
            pending.views.extend(incoming.views);
        }
    }

    fn publish(self) {
        for (name, dirty) in self.desks {
            if let Some(desk) = self.config.desk(&name) {
                let _ = write_desk_cache(&self.state_dir, &self.config, desk, &self.snapshot, dirty);
            }
        }
    }
}

/// At most one active writer and one pending batch. The latter holds just the
/// newest Snapshot and the union of dirty Desks and pending View results.
#[derive(Default)]
pub struct CacheWrites {
    running: bool,
    pending: Option<CacheBatch>,
}

impl CacheWrites {
    pub fn enqueue(&mut self, batch: CacheBatch) -> bool {
        if batch.desks.is_empty() {
            return false;
        }
        match &mut self.pending {
            Some(pending) if pending.state_dir == batch.state_dir => pending.merge(batch),
            _ => self.pending = Some(batch),
        }
        !std::mem::replace(&mut self.running, true)
    }

    pub fn drain(queue: &Mutex<Self>) {
        Self::drain_with(queue, CacheBatch::publish);
    }

    fn drain_with(queue: &Mutex<Self>, mut write: impl FnMut(CacheBatch)) {
        loop {
            let batch = {
                let mut queue = queue.lock().unwrap();
                let Some(batch) = queue.pending.take() else {
                    queue.running = false;
                    return;
                };
                batch
            };
            write(batch);
        }
    }
}

fn write_desk_cache(state_dir: &Path, config: &Config, desk: &Desk, snapshot: &Snapshot, dirty: DirtyCache) -> std::io::Result<()> {
    let dir = state_dir.join("snapshot");
    let name = desk_cache_name(desk);
    let previous = read_desk_cache(state_dir, desk).map(|stored| stored.data);
    let mut data = match previous {
        // A View-only batch must not replace Work with a partially bootstrapped Snapshot.
        Some(previous) if !dirty.snapshot => previous.for_desk(config, desk),
        previous => {
            let mut data = snapshot.copy_for_desk(config, desk);
            if let Some(old) = previous {
                data.ticket_views = old.ticket_views;
            }
            data
        }
    };
    data.ticket_views.extend(dirty.views.into_iter().map(|(id, view)| (id, Arc::unwrap_or_clone(view))));
    data.ticket_views.retain(|id, cached| {
        desk.views.iter().any(|view| {
            view.id == *id && desk.view_query(view) == cached.query && view.tracker == cached.tracker_id && desk.tracker(&view.tracker) == Some(&cached.tracker)
        })
    });
    store::save(&dir, &name, SNAPSHOT_VERSION, &data)
}

fn cache_has_repo(config: &Config, desk: &Desk, env: &RepoEnv) -> bool {
    config.repo(&env.id).is_some_and(|repo| repo.in_desk(desk) && repo.path == env.path)
}

fn cache_has_terminal(envs: &[RepoEnv], terminal: &Terminal) -> bool {
    envs.iter().any(|env| repo_has_terminal(env, terminal))
}

#[cfg(test)]
thread_local! {
    pub(crate) static TERMINAL_CACHE_PATH_CHECKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn repo_has_terminal(env: &RepoEnv, terminal: &Terminal) -> bool {
    #[cfg(test)]
    TERMINAL_CACHE_PATH_CHECKS.set(TERMINAL_CACHE_PATH_CHECKS.get() + 1);
    terminal.is_in(&env.path) || env.worktrees.iter().any(|tree| terminal.is_in(&tree.path))
}

/// Only the linked portion of the persisted Work Items. Repo data is diffed separately.
#[derive(PartialEq, Eq)]
struct TerminalLinks(Vec<Terminal>, Vec<Terminal>);

fn terminal_links(items: &[WorkItem]) -> BTreeMap<(String, String), TerminalLinks> {
    items
        .iter()
        .filter(|item| !item.agents.is_empty() || !item.servers.is_empty())
        .map(|item| ((item.repo.clone(), item.branch.clone()), TerminalLinks(item.agents.clone(), item.servers.clone())))
        .collect()
}

fn extend_changed_link_repos(dirty: &mut BTreeSet<String>, mut before: BTreeMap<(String, String), TerminalLinks>, after: &[WorkItem]) {
    for item in after.iter().filter(|item| !item.agents.is_empty() || !item.servers.is_empty()) {
        let key = (item.repo.clone(), item.branch.clone());
        if before.remove(&key).is_none_or(|old| old.0 != item.agents || old.1 != item.servers) {
            dirty.insert(item.repo.clone());
        }
    }
    dirty.extend(before.into_keys().map(|(repo, _)| repo));
}

fn cache_has_detail(config: &Config, desk: &Desk, entry: &CachedTicketDetail) -> bool {
    entry.connection.source.desk == desk.name && entry.connection.matches(config)
}

impl Snapshot {
    fn copy_for_desk(&self, config: &Config, desk: &Desk) -> Self {
        let envs: Vec<_> = self.envs.iter().filter(|env| cache_has_repo(config, desk, env)).cloned().collect();
        let included: BTreeSet<_> = envs.iter().map(|env| env.id.as_str()).collect();
        let repos = self.repos.iter().filter(|data| included.contains(data.id.as_str())).cloned().collect();
        let items = self.items.iter().filter(|item| included.contains(item.repo.as_str())).cloned().collect();
        let terminals = self.terminals.iter().filter(|terminal| cache_has_terminal(&envs, terminal)).cloned().collect();
        let mut snapshot = Self {
            envs,
            repos,
            items,
            terminals,
            herdr_error: self.herdr_error.clone(),
            statuses: self.statuses.iter().filter(|(project, _)| desk.project(project).is_some()).map(|(key, value)| (key.clone(), value.clone())).collect(),
            status_problems: self
                .status_problems
                .iter()
                .filter(|(project, _)| desk.project(project).is_some())
                .map(|(key, value)| (key.clone(), value.clone()))
                .collect(),
            use_wt: self.use_wt,
            ticket_views: self.ticket_views.clone(),
            ticket_details: self.ticket_details.iter().filter(|entry| cache_has_detail(config, desk, entry)).cloned().collect(),
            ..Self::default()
        };
        feed::copy_for_desk(self, &mut snapshot, config, desk);
        snapshot
    }

    fn for_desk(self, config: &Config, desk: &Desk) -> Self {
        let mut snapshot = self;
        snapshot.envs.retain(|env| cache_has_repo(config, desk, env));
        let included = |id: &str| snapshot.envs.iter().any(|env| env.id == id);
        snapshot.repos.retain(|repo| included(&repo.id));
        snapshot.items.retain(|item| included(&item.repo));
        snapshot.terminals.retain(|terminal| cache_has_terminal(&snapshot.envs, terminal));
        snapshot.statuses.retain(|project, _| desk.project(project).is_some());
        snapshot.status_problems.retain(|project, _| desk.project(project).is_some());
        snapshot.ticket_details.retain(|entry| cache_has_detail(config, desk, entry));
        feed::scope_snapshot(&mut snapshot, config, desk);
        snapshot
    }

    /// Repos in the update whose persisted facts differ; an omitted repo is untouched.
    pub fn changed_repo_caches(&self, update: &Self) -> BTreeSet<String> {
        let before: BTreeMap<_, _> = self.envs.iter().zip(&self.repos).map(|(env, data)| (env.id.as_str(), (env, data))).collect();
        update
            .envs
            .iter()
            .zip(&update.repos)
            .filter(|(env, data)| {
                before.get(env.id.as_str()).is_none_or(|(old, old_data)| {
                    env.path != old.path
                        || env.physical_path != old.physical_path
                        || env.base != old.base
                        || env.forge != old.forge
                        || env.worktrees != old.worktrees
                        || env.server != old.server
                        || env.tracking != old.tracking
                        || data != old_data
                })
            })
            .map(|(env, _)| env.id.clone())
            .collect()
    }

    /// Full Keep/Fetch within one installed configuration. Reloads always write
    /// the new projections, since membership and connections may have changed.
    pub fn changed_desk_caches(&self, next: &Self, config: &Config) -> Vec<String> {
        let mut repos = self.changed_repo_caches(next);
        extend_changed_link_repos(&mut repos, terminal_links(&self.items), &next.items);
        let terminals = self.terminal_cache_changes(&next.terminals, config);
        let global = self.use_wt != next.use_wt || self.herdr_error != next.herdr_error;
        config
            .desks
            .iter()
            .filter(|desk| {
                global
                    || terminals.contains(&desk.name)
                    || desk.repos.iter().any(|repo| repos.contains(repo))
                    || desk.projects.iter().any(|project| {
                        self.statuses.get(&project.key) != next.statuses.get(&project.key)
                            || self.status_problems.get(&project.key) != next.status_problems.get(&project.key)
                    })
            })
            .map(|desk| desk.name.clone())
            .collect()
    }

    pub fn terminal_cache_changes(&self, terminals: &[Terminal], config: &Config) -> BTreeSet<String> {
        if self.terminals == terminals {
            return BTreeSet::new();
        }
        config
            .desks
            .iter()
            .filter(|desk| {
                let envs: Vec<_> = self.envs.iter().filter(|env| cache_has_repo(config, desk, env)).collect();
                let included = |terminal: &&Terminal| envs.iter().any(|env| repo_has_terminal(env, terminal));
                self.terminals.iter().filter(included).ne(terminals.iter().filter(included))
            })
            .map(|desk| desk.name.clone())
            .collect()
    }

    /// Activity keeps the same cwd and terminal order. Only the changed entries
    /// can differ in a Desk's raw terminal projection; no relinking is needed.
    pub fn terminal_activity_cache_changes(&self, terminals: &[Terminal], changed: &[usize], config: &Config) -> BTreeSet<String> {
        config
            .desks
            .iter()
            .filter(|desk| {
                self.envs.iter().filter(|env| cache_has_repo(config, desk, env)).any(|env| changed.iter().any(|&ix| repo_has_terminal(env, &terminals[ix])))
            })
            .map(|desk| desk.name.clone())
            .collect()
    }

    pub fn splice_git_changes(&mut self, update: Self, changed: &BTreeSet<String>) -> BTreeSet<String> {
        let mut dirty = self.changed_repo_caches(&update);
        let old_links = terminal_links(&self.items);
        let positions: BTreeMap<_, _> = self.envs.iter().enumerate().map(|(ix, env)| (env.id.clone(), ix)).collect();
        for (env, data) in update.envs.into_iter().zip(update.repos) {
            let ix = positions[&env.id];
            debug_assert_eq!(self.repos[ix].id, env.id);
            self.envs[ix] = env;
            self.repos[ix] = data;
        }
        let mut groups = vec![Vec::new(); self.envs.len()];
        for item in std::mem::take(&mut self.items).into_iter().filter(|item| !changed.contains(&item.repo)).chain(update.items) {
            groups[positions[&item.repo]].push(item);
        }
        self.items = groups.into_iter().flatten().collect();
        // A new overlapping worktree can change an untouched Repository's persisted links.
        workitem::link_terminals(&mut self.items, &self.terminals);
        extend_changed_link_repos(&mut dirty, old_links, &self.items);
        dirty
    }

    pub fn preserve_feed(&mut self, previous: &Self) {
        self.feed.clone_from(&previous.feed);
        self.feed_fetched_at = previous.feed_fetched_at;
        self.feed_problems.clone_from(&previous.feed_problems);
        self.feed_connections.clone_from(&previous.feed_connections);
        self.feed_observations.clone_from(&previous.feed_observations);
    }

    pub fn preserve_ticket_details(&mut self, config: &Config, previous: &Self) {
        self.ticket_details = previous.ticket_details.iter().filter(|entry| entry.connection.matches(config)).cloned().collect();
    }

    pub fn ticket_detail(&self, key: &TicketKey, connection: &TicketConnection) -> Option<TicketDetail> {
        self.ticket_detail_ref(key, connection).cloned()
    }

    pub fn ticket_detail_ref(&self, key: &TicketKey, connection: &TicketConnection) -> Option<&TicketDetail> {
        self.ticket_details.iter().find(|entry| &entry.connection == connection && &entry.detail.ticket.key == key).map(|entry| &entry.detail)
    }

    pub fn cached_ticket_title(&self, key: &TicketKey, config: &Config) -> Option<&str> {
        let desk = config.desk_of(key.project())?;
        let tracker_id = &desk.project(key.project())?.tracker;
        let tracker = desk.tracker(tracker_id)?;
        self.ticket_details
            .iter()
            .find(|entry| {
                entry.detail.ticket.key == *key
                    && entry.connection.source.desk == desk.name
                    && entry.connection.source.id == *tracker_id
                    && entry.connection.tracker == *tracker
            })
            .map(|entry| entry.detail.ticket.title.as_str())
            .or_else(|| {
                self.ticket_views
                    .values()
                    .filter(|view| view.tracker_id == *tracker_id && view.tracker == *tracker)
                    .find_map(|view| {
                        view.tickets.iter().find(|ticket| {
                            ticket.key == *key && ticket.source.as_ref().is_some_and(|source| source.desk == desk.name && source.id == *tracker_id)
                        })
                    })
                    .map(|ticket| ticket.title.as_str())
            })
    }

    pub fn remember_ticket_detail(&mut self, connection: TicketConnection, detail: TicketDetail) -> bool {
        const PER_DESK: usize = 8;
        let at = self.ticket_details.iter().position(|entry| entry.connection == connection && entry.detail.ticket.key == detail.ticket.key);
        if let Some(at) = at {
            if at == 0 && self.ticket_details[at].detail == detail {
                return false;
            }
            self.ticket_details.remove(at);
        }
        let desk = connection.source.desk.clone();
        self.ticket_details.insert(0, CachedTicketDetail { connection, detail });
        let mut count = 0;
        self.ticket_details.retain(|entry| {
            if entry.connection.source.desk != desk {
                return true;
            }
            count += 1;
            count <= PER_DESK
        });
        true
    }

    pub fn set_terminals(&mut self, terminals: &[Terminal]) {
        self.terminals = terminals.to_vec();
        workitem::link_terminals(&mut self.items, &self.terminals);
    }

    /// Status and turn can change the display, but not which existing Work Item owns the terminal.
    /// A status appearing/disappearing changes Agent membership and therefore requires relinking.
    pub fn terminal_activity_changes(&self, next: &[Terminal]) -> Option<Vec<usize>> {
        if self.terminals.len() != next.len() {
            return None;
        }
        let mut changed = Vec::new();
        for (index, (old, new)) in self.terminals.iter().zip(next).enumerate() {
            if old == new {
                continue;
            }
            if old.address != new.address
                || old.cwd != new.cwd
                || old.state != new.state
                || old.place != new.place
                || old.name != new.name
                || old.labels != new.labels
                || old.is_agent() != new.is_agent()
            {
                return None;
            }
            changed.push(index);
        }
        Some(changed)
    }

    pub fn apply_terminal_activity(&mut self, next: &[Terminal], changed: Vec<usize>) -> Vec<TerminalActivity> {
        changed
            .into_iter()
            .map(|terminal| {
                let updated = &next[terminal];
                let previous = std::mem::replace(&mut self.terminals[terminal], updated.clone());
                let item = workitem::update_linked_terminal(&mut self.items, updated);
                TerminalActivity { terminal, item, previous }
            })
            .collect()
    }

    pub fn env<'a>(&'a self, config: &'a Config) -> Env<'a> {
        Env {
            config,
            repos: &self.envs,
            terminals: &self.terminals,
            herdr_spaces: &self.herdr_spaces,
            items: &self.items,
            statuses: &self.statuses,
            use_wt: self.use_wt,
        }
    }

    pub fn item(&self, repo: &str, branch: &str) -> Option<&WorkItem> {
        self.items.iter().find(|item| item.repo == repo && item.branch == branch)
    }

    pub fn draft(&self, repo: &str, path: &Path) -> Option<&DraftStat> {
        self.repos.iter().find(|data| data.id == repo)?.drafts.get(path)
    }

    pub fn replace_draft(snapshot: &mut Arc<Self>, repo: &str, path: &Path, stat: DraftStat) -> bool {
        let Some(index) = snapshot.repos.iter().position(|data| data.id == repo) else { return false };
        let next = (stat.files != 0).then_some(stat);
        if snapshot.repos[index].drafts.get(path) == next.as_ref() {
            return false;
        }
        let drafts = &mut Arc::make_mut(snapshot).repos[index].drafts;
        if let Some(stat) = next {
            drafts.insert(path.to_owned(), stat);
        } else {
            drafts.remove(path);
        }
        true
    }

    pub fn repo_env(&self, id: &str) -> Option<&RepoEnv> {
        self.envs.iter().find(|repo| repo.id == id)
    }

    pub fn worktree(&self, repo: &str, path: &Path) -> Option<&Worktree> {
        self.repo_env(repo)?.worktrees.iter().find(|tree| tree.path == path)
    }

    pub fn pull_request(&self, repo: &str, id: u64) -> Option<&PullRequest> {
        self.repos.iter().find(|data| data.id == repo)?.prs.iter().find(|pr| pr.id == id)
    }

    /// Git facts used by Detail. Worktree file changes also invalidate Detail via the watcher,
    /// even if the refs and worktree metadata collected here are unchanged.
    pub fn same_git_detail_source(&self, next: &Self, repo: &str) -> bool {
        let same_repo = |data: &&RepoData| data.id == repo;
        match (self.repo_env(repo), next.repo_env(repo), self.repos.iter().find(same_repo), next.repos.iter().find(same_repo)) {
            (None, None, None, None) => true,
            (Some(before), Some(after), Some(old), Some(new)) => {
                before.path == after.path
                    && before.physical_path == after.physical_path
                    && before.worktrees == after.worktrees
                    && old.branches == new.branches
                    && old.stashes == new.stashes
                    && old.tags == new.tags
                    && old.error == new.error
            }
            _ => false,
        }
    }

    pub(crate) fn repo_at(&self, path: &Path) -> Option<&str> {
        self.envs
            .iter()
            .flat_map(|repo| {
                std::iter::once(repo.path.as_path()).chain(repo.worktrees.iter().map(|tree| tree.path.as_path())).map(move |dir| (repo.id.as_str(), dir))
            })
            .filter(|(_, dir)| path.starts_with(dir))
            .max_by_key(|(_, dir)| dir.components().count())
            .map(|(id, _)| id)
    }

    /// A transient failure shouldn't make a repository look as if its refs were deleted.
    pub fn keep_stale_from(&mut self, previous: &Self) {
        for (data, env) in self.repos.iter_mut().zip(&mut self.envs) {
            if data.error.is_none() && data.pr_error.is_none() {
                continue;
            }
            let Some(old_env) = previous.repo_env(&env.id).filter(|old| old.path == env.path) else {
                continue;
            };
            let Some(old) = previous.repos.iter().find(|old| old.id == data.id) else {
                continue;
            };
            if data.error.is_some() {
                data.branches.clone_from(&old.branches);
                data.drafts.clone_from(&old.drafts);
                data.stashes.clone_from(&old.stashes);
                data.tags.clone_from(&old.tags);
                data.remotes.clone_from(&old.remotes);
                env.worktrees.clone_from(&old_env.worktrees);
                env.physical_path.clone_from(&old_env.physical_path);
            }
            if data.pr_error.is_some() && env.forge == old_env.forge {
                data.prs.clone_from(&old.prs);
                data.forge_account.clone_from(&old.forge_account);
                data.prs_fetched_at = old.prs_fetched_at;
            }
            let affected = self.items.iter().position(|item| item.repo == env.id).unwrap_or(self.items.len());
            let end = affected + self.items[affected..].iter().take_while(|item| item.repo == env.id).count();
            self.items.splice(affected..end, workitem::build(&env.id, &data.branches, &env.worktrees, &data.prs, &self.terminals));
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Lane {
    Free,
    Repo(String),
    Shared,
}

/// Untyped side effects get the shared lane instead of racing an identified repository.
pub fn lane(target: &Target, steps: &[Step], snapshot: &Snapshot) -> Lane {
    if steps.iter().all(|step| match step {
        Step::View(_) | Step::Ticket { .. } | Step::Forge { .. } => true,
        Step::Run(cmd) => matches!(cmd.program.as_str(), "open" | "pbcopy" | "hc" | "herdr-app"),
        Step::Index { .. }
        | Step::History(_)
        | Step::FinishOperation { .. }
        | Step::ApplyHunk(_)
        | Step::GenerateMessage { .. }
        | Step::InWorktree { .. }
        | Step::StartInHerdr(_)
        | Step::StartAuto(_)
        | Step::GitAgent(_) => false,
    }) {
        return Lane::Free;
    }
    let repo = match target {
        Target::Repo { repo }
        | Target::Branch { repo, .. }
        | Target::Commit { repo, .. }
        | Target::Commits { repo, .. }
        | Target::Tag { repo, .. }
        | Target::Stash { repo, .. }
        | Target::Worktree { repo, .. }
        | Target::PullRequest { repo, .. }
        | Target::Remote { repo, .. }
        | Target::CommitFile { repo, .. }
        | Target::Drop { repo, .. } => Some(repo.as_str()),
        Target::Hunk(hunk) => snapshot.repo_at(hunk.dir()),
        Target::Resolution(file) => snapshot.repo_at(file.dir()),
        Target::File { dir, .. } | Target::Changes { dir } => snapshot.repo_at(dir),
        Target::Ticket { .. } | Target::Tickets { .. } => {
            let mut repo = None;
            for path in steps.iter().filter_map(|step| match step {
                Step::InWorktree { repo, .. } => Some(repo.as_path()),
                Step::StartInHerdr(start) => Some(start.repo.as_path()),
                Step::StartAuto(work) => Some(work.repo.as_path()),
                Step::GitAgent(work) => Some(work.repo.as_path()),
                Step::Run(cmd) | Step::GenerateMessage { cmd, .. } => match (cmd.program.as_str(), cmd.args.as_slice()) {
                    ("git" | "wt", [flag, path, ..]) if flag == "-C" => Some(Path::new(path)),
                    _ => None,
                },
                _ => None,
            }) {
                let Some(next) = snapshot.repo_at(path) else { return Lane::Shared };
                if repo.is_some_and(|repo| repo != next) {
                    return Lane::Shared;
                }
                repo = Some(next);
            }
            repo
        }
        Target::ReviewScope { subject, .. } => Some(subject.repo.as_str()),
        Target::Review { record } => Some(record.subject.repo.as_str()),
        Target::Agent { .. } | Target::Server { .. } | Target::Attachment { .. } | Target::PullRequests { .. } => None,
    };
    repo.map_or(Lane::Shared, |repo| Lane::Repo(repo.to_owned()))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum RefreshKind {
    Keep,
    Fetch,
    Reload,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RefreshRequest {
    Full(RefreshKind),
    Git(BTreeSet<String>),
}

impl RefreshRequest {
    pub fn kind(&self) -> RefreshKind {
        match self {
            Self::Full(kind) => *kind,
            Self::Git(_) => RefreshKind::Keep,
        }
    }
}

impl From<RefreshKind> for RefreshRequest {
    fn from(kind: RefreshKind) -> Self {
        Self::Full(kind)
    }
}

/// One job at a time. Pending watch batches are unioned; a full refresh covers all of them.
#[derive(Debug, Default)]
pub struct RefreshQueue {
    current: Option<(RefreshKind, Instant)>,
    next: Option<RefreshRequest>,
}

impl RefreshQueue {
    fn indicator(&self) -> Option<(Instant, &'static str)> {
        let (kind, started) = self.current?;
        let (delay, label) = match kind {
            RefreshKind::Reload => (Duration::from_millis(300), "Connecting…"),
            RefreshKind::Fetch => (Duration::from_millis(300), "Refreshing…"),
            RefreshKind::Keep => (Duration::from_secs(2), "Reading repositories…"),
        };
        Some((started + delay, label))
    }

    pub fn shown(&self, now: Instant) -> Option<&'static str> {
        let (at, label) = self.indicator()?;
        (now >= at).then_some(label)
    }

    /// The Footer owns the single wakeup shared by Activity and Refresh.
    pub fn next_boundary(&self, now: Instant) -> Option<Instant> {
        let (at, _) = self.indicator()?;
        (now < at).then_some(at)
    }

    pub fn request(&mut self, request: impl Into<RefreshRequest>, now: Instant) -> Option<RefreshRequest> {
        use RefreshRequest::{Full, Git};
        let request = request.into();
        if self.running() {
            match (&mut self.next, request) {
                (Some(Git(pending)), Git(changed)) => pending.extend(changed),
                (Some(Full(pending)), Full(kind)) => *pending = (*pending).max(kind),
                (Some(Full(_)), Git(_)) => {}
                (next, request) => *next = Some(request),
            }
            None
        } else {
            self.current = Some((request.kind(), now));
            Some(request)
        }
    }

    pub fn complete(&mut self, now: Instant) -> Option<RefreshRequest> {
        let next = self.next.take();
        self.current = next.as_ref().map(|request| {
            let kind = request.kind();
            let started = match (self.current, kind) {
                (Some((RefreshKind::Reload, started)), RefreshKind::Fetch) => started,
                _ => now,
            };
            (kind, started)
        });
        next
    }

    pub fn running(&self) -> bool {
        self.current.is_some()
    }
}

pub fn ago(now: i64, then: i64) -> String {
    match now.saturating_sub(then) {
        ..=4 => "just now".into(),
        age @ 5..=59 => format!("{age}s ago"),
        age @ 60..=3599 => format!("{}m ago", age / 60),
        age @ 3600..=86399 => format!("{}h ago", age / 3600),
        age => format!("{}d ago", age / 86_400),
    }
}

pub enum Prs<'a> {
    Fetch,
    Keep(&'a Snapshot),
}

/// Keeps the usable parts of the snapshot when one repository or service fails.
pub fn load(config: &Config, backend: &Backend, prs: Prs<'_>) -> Snapshot {
    load_with(config, backend, prs, READ_JOBS)
}

/// At most this many reads run at once, each one git process or one Forge request,
/// so a Desk with many Repositories does not flood a loaded machine.
const READ_JOBS: usize = 8;

/// `load` with its reads `jobs` at a time; `jobs` 1 reads one after another.
fn load_with(config: &Config, backend: &Backend, prs: Prs<'_>, jobs: usize) -> Snapshot {
    let mut snapshot = Snapshot { use_wt: backend.use_wt, ..Snapshot::default() };
    // A workflow rarely changes, so each project's statuses are read once; a failed read is retried on the next fetch.
    let known: BTreeSet<String> = backend.statuses.lock().unwrap().keys().cloned().collect();
    for project in config.projects().filter(|project| !known.contains(&project.key)) {
        let key = &project.key;
        match prs {
            Prs::Fetch => {
                let Ok(tracker) = backend.trackers.of(key) else { continue };
                match tracker.statuses(key) {
                    Ok(statuses) => drop(backend.statuses.lock().unwrap().insert(key.clone(), statuses)),
                    Err(err) => drop(snapshot.status_problems.insert(key.clone(), format!("{err:#}"))),
                }
            }
            Prs::Keep(old) => snapshot.status_problems.extend(old.status_problems.get_key_value(key).map(|(key, problem)| (key.clone(), problem.clone()))),
        }
    }
    snapshot.statuses = backend.statuses.lock().unwrap().clone();
    read_repos(&mut snapshot, &config.repos.iter().collect::<Vec<_>>(), backend, &prs, jobs);
    snapshot
}

/// A watcher asks only for local Git state. PRs for these repos come from `previous`.
pub fn load_git_changes(config: &Config, backend: &Backend, changed: &BTreeSet<String>, previous: &Snapshot) -> Snapshot {
    let repos: Vec<_> = config.repos.iter().filter(|repo| changed.contains(&repo.id)).collect();
    let mut update = Snapshot::default();
    read_repos(&mut update, &repos, backend, &Prs::Keep(previous), READ_JOBS);
    update.keep_stale_from(previous);
    update
}

fn read_repos(snapshot: &mut Snapshot, repos: &[&config::Repo], backend: &Backend, prs: &Prs<'_>, jobs: usize) {
    // Each read is independent; assemble the result in settings order.
    let reads: Vec<RepoReads> = repos.iter().map(|_| RepoReads::default()).collect();
    let tasks: Vec<(usize, Read)> = (0..repos.len()).flat_map(|ix| Read::ALL.map(|read| (ix, read))).collect();
    each_bounded(jobs, &tasks, |&(ix, read)| reads[ix].run(read, repos[ix], backend, prs));
    let mut parts: Vec<RepoParts> = reads.into_iter().map(RepoReads::finish).collect();
    // Git can canonicalize HJ_DESK_STATE. Filter before drafting or building rows.
    let review_root = backend.state_dir.join("review");
    let canonical_review_root = review_root.canonicalize().ok();
    for part in &mut parts {
        part.worktrees.retain(|tree| {
            tree.is_main || !(tree.path.starts_with(&review_root) || canonical_review_root.as_ref().is_some_and(|root| tree.path.starts_with(root)))
        });
    }
    let asks: Vec<usize> = (0..parts.len()).filter(|&ix| repos[ix].base.is_none() && parts[ix].can_ask_default()).collect();
    let defaults: Vec<OnceLock<Result<Option<String>>>> = repos.iter().map(|_| OnceLock::new()).collect();
    each_bounded(jobs, &asks, |&ix| {
        drop(defaults[ix].set(git::default_branch_with_refs(backend.runner.as_ref(), &repos[ix].path, &parts[ix].branches)));
    });
    let worktrees: Vec<_> = parts
        .iter()
        .enumerate()
        .flat_map(|(ix, part)| part.worktrees.iter().filter(|tree| !tree.prunable).map(move |tree| (ix, tree.path.clone(), OnceLock::new())))
        .collect();
    each_bounded(jobs, &worktrees, |(_, path, result)| {
        let runner = backend.runner.as_ref();
        let _ = result.set((diff::draft_stat(runner, path).ok(), git::operation::Operation::read(runner, path)));
    });
    let mut operations = vec![BTreeMap::new(); parts.len()];
    for (ix, path, result) in worktrees {
        let Some((stat, operation)) = result.into_inner() else { continue };
        if let Some(operation) = read_part("Git operation", operation, &mut parts[ix].errors) {
            operations[ix].insert(path.clone(), operation);
        }
        if let Some(stat) = stat.filter(|stat| stat.files != 0) {
            parts[ix].data.drafts.insert(path, stat);
        }
    }
    for (((repo, part), default), operations) in repos.iter().zip(parts).zip(defaults).zip(operations) {
        let RepoParts { data, branches, worktrees, stashes, tags, remotes, undo, mut errors } = part;
        let path = &repo.path;
        let base = repo
            .base
            .clone()
            .or_else(|| default.into_inner().and_then(|result| read_part("Default branch", result, &mut errors)))
            .or_else(|| branches.iter().find(|branch| branch.is_head).map(|branch| branch.name.clone()))
            .unwrap_or_else(|| "main".into());
        snapshot.items.extend(workitem::build(&repo.id, &branches, &worktrees, &data.prs, &snapshot.terminals));
        let physical_path = if worktrees.is_empty() || worktrees.iter().any(|tree| &tree.path == path) {
            None
        } else {
            path.canonicalize().ok().filter(|dir| worktrees.iter().any(|tree| &tree.path == dir))
        };
        snapshot.envs.push(RepoEnv {
            id: repo.id.clone(),
            path: path.clone(),
            physical_path,
            base,
            forge: backend.forge_refs.get(&repo.id).cloned(),
            worktrees,
            server: repo.server.clone(),
            undo: undo.unwrap_or_default(),
            operations,
            tracking: Tracking::of(&branches, &remotes),
        });
        snapshot.repos.push(RepoData { branches, stashes, tags, remotes, error: (!errors.is_empty()).then(|| errors.join("\n")), ..data });
    }
}

/// One read `load` makes of a Repository, independent of the others.
#[derive(Clone, Copy)]
enum Read {
    PullRequests,
    Branches,
    Worktrees,
    Stashes,
    Tags,
    Remotes,
    Undo,
}

impl Read {
    const ALL: [Read; 7] = [Read::PullRequests, Read::Branches, Read::Worktrees, Read::Stashes, Read::Tags, Read::Remotes, Read::Undo];
}

/// The results of one Repository's reads, filled from several threads.
#[derive(Default)]
struct RepoReads {
    data: OnceLock<RepoData>,
    branches: OnceLock<Result<Vec<Branch>>>,
    worktrees: OnceLock<Result<Vec<Worktree>>>,
    stashes: OnceLock<Result<Vec<Stash>>>,
    tags: OnceLock<Result<Vec<Tag>>>,
    remotes: OnceLock<Result<Vec<Remote>>>,
    undo: OnceLock<Result<undo::Offers>>,
}

/// One Repository's reads, with the failed ones turned into `errors` in a fixed order.
struct RepoParts {
    data: RepoData,
    branches: Vec<Branch>,
    worktrees: Vec<Worktree>,
    stashes: Vec<Stash>,
    tags: Vec<Tag>,
    remotes: Vec<Remote>,
    undo: Result<undo::Offers>,
    errors: Vec<String>,
}

impl RepoReads {
    fn run(&self, read: Read, repo: &config::Repo, backend: &Backend, prs: &Prs<'_>) {
        let runner = backend.runner.as_ref();
        let path = &repo.path;
        // Each read runs once, so a `set` never finds the cell full.
        let _ = match read {
            Read::PullRequests => self.data.set(pull_requests(repo, backend, prs)).map_err(drop),
            Read::Branches => self.branches.set(git::branches(runner, path)).map_err(drop),
            Read::Worktrees => self.worktrees.set(git::worktrees(runner, path)).map_err(drop),
            Read::Stashes => self.stashes.set(git::stashes(runner, path)).map_err(drop),
            Read::Tags => self.tags.set(git::tags(runner, path)).map_err(drop),
            Read::Remotes => self.remotes.set(git::remotes(runner, path)).map_err(drop),
            Read::Undo => self.undo.set(undo::offers(runner, path)).map_err(drop),
        };
    }

    fn finish(self) -> RepoParts {
        fn take<T>(cell: OnceLock<Result<T>>) -> Result<T> {
            cell.into_inner().unwrap_or_else(|| Err(anyhow!("not read")))
        }
        let mut errors = Vec::new();
        let branches = read_part("Branches", take(self.branches), &mut errors);
        let worktrees = read_part("Worktrees", take(self.worktrees), &mut errors);
        let stashes = read_part("Stashes", take(self.stashes), &mut errors);
        let tags = read_part("Tags", take(self.tags), &mut errors);
        let remotes = read_part("Remotes", take(self.remotes), &mut errors);
        RepoParts { data: self.data.into_inner().unwrap_or_default(), branches, worktrees, stashes, tags, remotes, undo: take(self.undo), errors }
    }
}

impl RepoParts {
    fn can_ask_default(&self) -> bool {
        self.errors.is_empty() || !self.branches.is_empty() || !self.worktrees.is_empty()
    }
}

/// Runs `work` on every item, at most `jobs` at a time; with `jobs` 1, in order on this thread.
fn each_bounded<T: Sync>(jobs: usize, items: &[T], work: impl Fn(&T) + Sync) {
    if jobs <= 1 || items.len() <= 1 {
        items.iter().for_each(work);
        return;
    }
    let next = AtomicUsize::new(0);
    std::thread::scope(|scope| {
        for _ in 0..jobs.min(items.len()) {
            scope.spawn(|| {
                while let Some(item) = items.get(next.fetch_add(1, Ordering::Relaxed)) {
                    work(item);
                }
            });
        }
    });
}

/// A Repository's pull requests: fetched from its Forge, or kept from the previous Snapshot.
fn pull_requests(repo: &config::Repo, backend: &Backend, prs: &Prs<'_>) -> RepoData {
    let forge_ref = backend.forge_refs.get(&repo.id);
    let mut data = RepoData { id: repo.id.clone(), pr_error: backend.forge_problems.get(&repo.id).cloned(), ..RepoData::default() };
    match prs {
        Prs::Fetch => {
            if let Some(forge) = backend.forges.get(&repo.id) {
                match forge.pull_requests() {
                    Ok(requests) => {
                        data.prs = requests;
                        data.prs_fetched_at = Some(time::now());
                        data.forge_account = forge.account_id().map(str::to_owned);
                    }
                    Err(err) => data.pr_error = Some(format!("{err:#}")),
                }
            }
        }
        Prs::Keep(old) if old.repo_env(&repo.id).is_some_and(|env| env.path == repo.path && env.forge.as_ref() == forge_ref) => {
            if let Some(previous) = old.repos.iter().find(|r| r.id == repo.id) {
                data.prs.clone_from(&previous.prs);
                data.forge_account.clone_from(&previous.forge_account);
                data.prs_fetched_at = previous.prs_fetched_at;
                if data.pr_error.is_none() {
                    data.pr_error.clone_from(&previous.pr_error);
                }
            }
        }
        Prs::Keep(_) => {}
    }
    data
}

pub fn read_herdr(runner: &dyn Runner) -> Result<Vec<Terminal>> {
    let mut terminals = herdr::terminals(runner)?;
    terminals.retain(|terminal| !terminal.address.contains('/'));
    Ok(terminals)
}

pub fn read_herdr_spaces(runner: &dyn Runner) -> Result<Vec<herdr::Space>> {
    let output = runner.run(&herdr::list_spaces_cmd())?;
    // Closing the Herdr window doesn't stop its terminal feed.
    if herdr::no_window(&output) {
        return Ok(Vec::new());
    }
    herdr::parse_spaces(&output.ok()?)
}

fn read_part<T: Default>(label: &str, result: Result<T>, errors: &mut Vec<String>) -> T {
    match result {
        Ok(value) => value,
        Err(err) => {
            errors.push(format!("{label}: {err:#}"));
            T::default()
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SectionKind {
    Local,
    Remote,
    Stashes,
    Tags,
}

impl SectionKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Local => "Local",
            Self::Remote => "Remote",
            Self::Stashes => "Stashes",
            Self::Tags => "Tags",
        }
    }

    pub fn key(self, repo: &str) -> String {
        format!("{repo}/{}", self.label())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Row {
    Repo { repo: String },
    Section { repo: String, kind: SectionKind, count: usize },
    Item { repo: String, branch: String },
    ItemPr { repo: String, branch: String, pr: PullRequest },
    ItemAgent { repo: String, branch: String, terminal: Terminal },
    ItemServer { repo: String, branch: String, terminal: Terminal },
    Branch { repo: String, branch: Branch },
    Stash { repo: String, stash: Stash },
    Tag { repo: String, tag: Tag },
    Remote { repo: String, name: String, url: Option<String>, count: usize },
    Problem { repo: Option<String>, message: String },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SelectionKind {
    Repo,
    Item,
    ItemPr,
    Agent,
    Server,
    Local,
    RemoteBranch,
    Worktree,
    Stash,
    Tag,
    PullRequest,
    Remote,
    Commit,
}

impl SelectionKind {
    pub fn id(self) -> &'static str {
        match self {
            Self::Repo => "repo",
            Self::Item => "item",
            Self::ItemPr => "item-pr",
            Self::Agent => "agent",
            Self::Server => "server",
            Self::Local => "local",
            Self::RemoteBranch => "remote-branch",
            Self::Worktree => "worktree",
            Self::Stash => "stash",
            Self::Tag => "tag",
            Self::PullRequest => "pr",
            Self::Remote => "remote",
            Self::Commit => "commit",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Selection {
    /// A key from a branch or a commit, with no source Tracker.
    Ticket(TicketKey),
    TicketRow {
        key: TicketKey,
        source: TrackerSource,
    },
    InRepo {
        repo: String,
        kind: SelectionKind,
        name: String,
    },
}

impl Selection {
    pub fn branch_target(&self, snapshot: &Snapshot) -> Option<Target> {
        let Self::InRepo { repo, kind, name } = self else { return None };
        let branch = match kind {
            SelectionKind::Item => {
                let item = snapshot.item(repo, name)?;
                item.local.as_ref().or(item.remote.as_ref())?
            }
            SelectionKind::Local | SelectionKind::RemoteBranch => {
                let data = snapshot.repos.iter().find(|data| &data.id == repo)?;
                data.branches.iter().find(|b| &b.name == name && (b.kind == RefKind::Local) == (*kind == SelectionKind::Local))?
            }
            _ => return None,
        };
        Some(branch_target(repo, branch))
    }

    pub fn from_ticket(ticket: &Ticket) -> Self {
        match &ticket.source {
            Some(source) => Self::TicketRow { key: ticket.key.clone(), source: source.clone() },
            None => Self::Ticket(ticket.key.clone()),
        }
    }

    pub fn pull_request(repo: String, id: u64) -> Self {
        Self::InRepo { repo, kind: SelectionKind::PullRequest, name: id.to_string() }
    }

    pub fn ticket_ref(&self) -> Option<(&TicketKey, Option<&TrackerSource>)> {
        match self {
            Self::Ticket(key) => Some((key, None)),
            Self::TicketRow { key, source } => Some((key, Some(source))),
            Self::InRepo { .. } => None,
        }
    }

    pub fn repo(&self) -> Option<&str> {
        match self {
            Self::InRepo { repo, .. } => Some(repo),
            Self::Ticket(_) | Self::TicketRow { .. } => None,
        }
    }
}

impl Row {
    pub fn selection(&self) -> Option<Selection> {
        use SelectionKind as Kind;
        let (repo, kind, name) = match self {
            Self::Repo { repo } => (repo, Kind::Repo, repo.clone()),
            Self::Item { repo, branch } => (repo, Kind::Item, branch.clone()),
            Self::ItemPr { repo, pr, .. } => (repo, Kind::ItemPr, pr.id.to_string()),
            Self::ItemAgent { repo, terminal, .. } => (repo, Kind::Agent, terminal.address.clone()),
            Self::ItemServer { repo, terminal, .. } => (repo, Kind::Server, terminal.address.clone()),
            Self::Branch { repo, branch } => (repo, if branch.kind == RefKind::Local { Kind::Local } else { Kind::RemoteBranch }, branch.name.clone()),
            Self::Stash { repo, stash } => (repo, Kind::Stash, stash.sha.clone()),
            Self::Tag { repo, tag } => (repo, Kind::Tag, tag.name.clone()),
            Self::Remote { repo, name, .. } => (repo, Kind::Remote, name.clone()),
            Self::Section { .. } | Self::Problem { .. } => return None,
        };
        Some(Selection::InRepo { repo: repo.clone(), kind, name })
    }

    pub fn ref_name(&self) -> Option<(&str, &str)> {
        match self {
            Self::Item { repo, branch } => Some((repo, branch)),
            Self::Branch { repo, branch } => Some((repo, &branch.name)),
            Self::Tag { repo, tag } => Some((repo, &tag.name)),
            _ => None,
        }
    }
}

#[derive(Clone, Debug)]
pub struct UiState {
    pub collapsed: BTreeSet<String>,
    pub collapsed_repos: BTreeSet<String>,
    expanded_remotes: BTreeSet<(String, String)>,
    pub filter: String,
    pub work_filter: String,
    pub work_visible_only: bool,
    pub hidden: BTreeMap<String, BTreeSet<String>>,
    pub solo: Option<(String, String)>,
    pub selected: Option<Selection>,
    pub pr_closed_expanded: bool,
    /// A pending scroll request, consumed by the next rebuilt list that contains the ref.
    pub reveal: Option<(String, String)>,
}

impl Default for UiState {
    fn default() -> Self {
        Self {
            collapsed: BTreeSet::new(),
            collapsed_repos: BTreeSet::new(),
            expanded_remotes: BTreeSet::new(),
            filter: String::new(),
            work_filter: String::new(),
            work_visible_only: true,
            hidden: BTreeMap::new(),
            solo: None,
            selected: None,
            pr_closed_expanded: false,
            reveal: None,
        }
    }
}

impl UiState {
    pub fn work_branches_filtered(&self) -> bool {
        !self.work_filter.trim().is_empty()
    }

    pub(crate) fn remote_expanded(&self, repo: &str, remote: &str) -> bool {
        self.expanded_remotes.contains(&(repo.to_owned(), remote.to_owned()))
    }

    pub(crate) fn set_remote_expanded(&mut self, repo: &str, remote: &str, expanded: bool) -> bool {
        let key = (repo.to_owned(), remote.to_owned());
        if expanded { self.expanded_remotes.insert(key) } else { self.expanded_remotes.remove(&key) }
    }

    pub fn apply(&mut self, repo: &str, op: ViewOp) {
        match op {
            ViewOp::Hide(rev) => {
                if self.solo_in(repo) == Some(&rev) {
                    self.solo = None;
                }
                self.hidden.entry(repo.to_owned()).or_default().insert(rev);
            }
            ViewOp::Solo(rev) => {
                self.unhide(repo, &rev);
                self.solo = Some((repo.to_owned(), rev));
            }
            ViewOp::Reveal(rev) => {
                self.unhide(repo, &rev);
                if self.solo_in(repo).is_some_and(|solo| solo != rev) {
                    self.solo = None;
                }
                self.reveal = Some((repo.to_owned(), rev));
            }
            ViewOp::Diff { .. }
            | ViewOp::EditorDiff(_)
            | ViewOp::CopyImage(_)
            | ViewOp::SaveImage(_)
            | ViewOp::ShowPr { .. }
            | ViewOp::ShowTicket(_)
            | ViewOp::Review(_)
            | ViewOp::StartWithAgent(_) => {}
        }
    }

    fn unhide(&mut self, repo: &str, rev: &str) {
        if let Some(refs) = self.hidden.get_mut(repo) {
            refs.remove(rev);
            if refs.is_empty() {
                self.hidden.remove(repo);
            }
        }
    }

    fn solo_in(&self, repo: &str) -> Option<&str> {
        self.solo.as_ref().filter(|(id, _)| id == repo).map(|(_, rev)| rev.as_str())
    }

    fn is_hidden(&self, repo: &str, rev: &str) -> bool {
        self.hidden.get(repo).is_some_and(|refs| refs.contains(rev))
    }

    fn shows(&self, repo: &str, rev: &str) -> bool {
        !self.is_hidden(repo, rev) && self.solo_in(repo).is_none_or(|solo| solo == rev)
    }
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum PrGroup {
    Yours,
    ReviewRequested,
    Others,
    RecentlyClosed,
}

impl PrGroup {
    pub fn label(self) -> &'static str {
        match self {
            Self::Yours => "Yours",
            Self::ReviewRequested => "Review requested",
            Self::Others => "Others",
            Self::RecentlyClosed => "Recently closed",
        }
    }
}

/// Indexes into the Snapshot used to build the list; descriptions and reviews
/// stay in that Snapshot, including while the Work filter changes.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PrRow {
    repo: usize,
    index: usize,
}

impl PrRow {
    pub fn data(self, snapshot: &Snapshot) -> (&RepoData, &PullRequest) {
        let repo = &snapshot.repos[self.repo];
        (repo, &repo.prs[self.index])
    }

    pub fn target(self, snapshot: &Snapshot) -> Target {
        let (repo, pr) = self.data(snapshot);
        Target::PullRequest { repo: repo.id.clone(), pr: pr.clone() }
    }

    pub fn selection(self, snapshot: &Snapshot) -> Selection {
        let (repo, pr) = self.data(snapshot);
        Selection::pull_request(repo.id.clone(), pr.id)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PrListRow {
    Group(PrGroup, usize),
    PullRequest(PrRow),
}

#[derive(Default)]
pub struct PrList {
    pub open: usize,
    pub total: usize,
    pub rows: Vec<PrListRow>,
}

pub fn pull_request_rows(snapshot: &Snapshot, ui: &UiState, shows: impl Fn(&str) -> bool) -> PrList {
    let mut list = PrList::default();
    let mut groups: BTreeMap<_, Vec<_>> = BTreeMap::new();
    let words: Vec<_> = ui.filter.split_whitespace().map(str::to_lowercase).collect();
    for (ix, repo) in snapshot.repos.iter().enumerate().filter(|(_, repo)| shows(&repo.id)) {
        list.total += repo.prs.len();
        for (index, pr) in repo.prs.iter().enumerate() {
            let open = matches!(pr.state, PrState::Open | PrState::Draft);
            list.open += usize::from(open);
            if !words.is_empty() {
                let text = format!("{} {} {} #{} {}", pr.title, pr.source, pr.target, pr.id, repo.id).to_lowercase();
                if !words.iter().all(|word| text.contains(word)) {
                    continue;
                }
            }
            let account = repo.forge_account.as_deref();
            let group = if !open {
                PrGroup::RecentlyClosed
            } else if account.is_some() && pr.author_id.as_deref() == account {
                PrGroup::Yours
            } else if account.is_some() && pr.reviewers.iter().any(|r| r.account_id.as_deref() == account && r.state != Some(ReviewState::Approved)) {
                PrGroup::ReviewRequested
            } else {
                PrGroup::Others
            };
            groups.entry(group).or_default().push(PrRow { repo: ix, index });
        }
    }
    for (group, mut rows) in groups {
        list.rows.push(PrListRow::Group(group, rows.len()));
        if group == PrGroup::RecentlyClosed && !ui.pr_closed_expanded {
            continue;
        }
        rows.sort_unstable_by(|a, b| {
            let (repo_a, a) = a.data(snapshot);
            let (repo_b, b) = b.data(snapshot);
            b.updated_at.or(b.merged_at).cmp(&a.updated_at.or(a.merged_at)).then_with(|| b.id.cmp(&a.id)).then_with(|| repo_a.id.cmp(&repo_b.id))
        });
        list.rows.extend(rows.into_iter().map(PrListRow::PullRequest));
    }
    list
}

#[cfg(test)]
pub fn rows(snapshot: &Snapshot, ui: &UiState) -> Vec<Row> {
    rows_in(snapshot, ui, |_| true)
}

#[cfg(test)]
fn rows_in(snapshot: &Snapshot, ui: &UiState, shows: impl Fn(&str) -> bool) -> Vec<Row> {
    rows_with_branches(snapshot, ui, shows, |repo| {
        let items = snapshot.items.iter().enumerate().filter_map(|(ix, item)| (item.repo == repo.id).then_some(ix)).collect();
        std::borrow::Cow::Owned(BranchGroups::new(repo, 0..repo.branches.len(), items))
    })
}

/// Indices into `RepoData.branches`, in Snapshot order within each group.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BranchGroups {
    locals: Vec<usize>,
    remotes: BTreeMap<String, RemoteBranches>,
    pub items: Vec<usize>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct RemoteBranches {
    configured: Option<usize>,
    indices: Vec<usize>,
}

impl BranchGroups {
    pub fn new(repo: &RepoData, indices: impl IntoIterator<Item = usize>, items: Vec<usize>) -> Self {
        let mut locals = Vec::new();
        let mut remotes: BTreeMap<_, _> =
            repo.remotes.iter().enumerate().map(|(ix, remote)| (remote.name.clone(), RemoteBranches { configured: Some(ix), indices: Vec::new() })).collect();
        for ix in indices {
            match &repo.branches[ix].kind {
                RefKind::Local => locals.push(ix),
                RefKind::Remote { remote } => {
                    if let Some(group) = remotes.get_mut(remote) {
                        group.indices.push(ix);
                    } else {
                        remotes.insert(remote.clone(), RemoteBranches { configured: None, indices: vec![ix] });
                    }
                }
            }
        }
        Self { locals, remotes, items }
    }

    pub fn indices(&self) -> impl Iterator<Item = usize> + '_ {
        self.locals.iter().chain(self.remotes.values().flat_map(|group| &group.indices)).copied()
    }
}

/// A remote-only ref without activity belongs under Remote, not in a second
/// Work Item row. Real Work Items remain visible even if their tip is off-page.
pub fn active_work_item(item: &WorkItem) -> bool {
    item.worktree.is_some() || !item.prs.is_empty() || !item.agents.is_empty() || !item.servers.is_empty()
}

struct WorkFilter(Vec<String>);

impl WorkFilter {
    fn new(text: &str) -> Self {
        Self(text.split_whitespace().map(str::to_lowercase).collect())
    }

    fn matches<const N: usize>(&self, parts: &[&str; N]) -> bool {
        self.0.is_empty() || {
            let text = parts.map(|part| {
                if part.is_ascii() && !part.bytes().any(|byte| byte.is_ascii_uppercase()) {
                    std::borrow::Cow::Borrowed(part)
                } else {
                    std::borrow::Cow::Owned(part.to_lowercase())
                }
            });
            self.0.iter().all(|word| text.iter().any(|part| part.contains(word)))
        }
    }

    fn matches_item_name(&self, item: &WorkItem) -> bool {
        self.0.is_empty()
            || self.matches(&[
                &item.branch,
                item.remote.as_ref().map_or("", |branch| &branch.name),
                &item.worktree.as_ref().and_then(|tree| tree.path.file_name()).unwrap_or_default().to_string_lossy(),
            ])
    }

    fn matches_item(&self, item: &WorkItem, repo_matches: bool) -> bool {
        repo_matches || self.matches(&[&item.branch, item.local.as_ref().or(item.remote.as_ref()).map_or("", |branch| &branch.subject)])
    }

    fn matches_terminal(&self, branch: &str, terminal: &Terminal) -> bool {
        self.matches(&[
            branch,
            &terminal.address,
            terminal.name.as_deref().unwrap_or_default(),
            terminal.agent.as_deref().unwrap_or_default(),
            terminal.status.as_deref().unwrap_or_default(),
            &terminal.urls().join(" "),
        ])
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorktreeRow {
    pub repo: String,
    pub tree: Worktree,
}

impl WorktreeRow {
    pub fn selection(&self) -> Selection {
        Selection::InRepo { repo: self.repo.clone(), kind: SelectionKind::Worktree, name: self.tree.path.to_string_lossy().into_owned() }
    }

    pub fn target(&self) -> Target {
        Target::Worktree { repo: self.repo.clone(), tree: self.tree.clone() }
    }
}

#[derive(Default)]
pub struct WorktreeList {
    pub rows: Vec<WorktreeRow>,
    pub total: usize,
    pub errors: Vec<String>,
}

/// The Worktrees pane receives only Desk scope and the Desk-wide filter.
pub fn worktree_rows(snapshot: &Snapshot, repos: &[String], filter: &str) -> WorktreeList {
    let filter = WorkFilter::new(filter);
    let mut list = WorktreeList::default();
    for repo in repos {
        let Some(env) = snapshot.repo_env(repo) else { continue };
        // keep_stale_from can retain the last good Worktrees after a failed refresh.
        if let Some(error) = snapshot.repos.iter().find(|data| data.id == *repo).and_then(|data| data.error.as_deref()) {
            list.errors.push(format!("{repo}: {error}"));
        }
        let mut trees: Vec<_> = env.worktrees.iter().collect();
        trees.sort_by(|a, b| b.is_main.cmp(&a.is_main).then_with(|| a.path.cmp(&b.path)));
        let mut seen = BTreeSet::new();
        for tree in trees.into_iter().filter(|tree| seen.insert(&tree.path)) {
            list.total += 1;
            let branch = tree.branch.as_deref().unwrap_or("Detached HEAD");
            if filter.matches(&[repo, &tree.path.to_string_lossy(), branch, &tree.sha]) {
                list.rows.push(WorktreeRow { repo: repo.clone(), tree: tree.clone() });
            }
        }
    }
    list
}

pub fn terminal_activity_changes_work_filter(ui: &UiState, item: &WorkItem, previous: &Terminal, current: &Terminal) -> bool {
    if ui.filter.trim().is_empty()
        || (previous.status == current.status && previous.agent == current.agent)
        || (ui.collapsed_repos.contains(&item.repo) && !ui.work_branches_filtered())
        || !WorkFilter::new(&ui.work_filter).matches_item_name(item)
        || ui.is_hidden(&item.repo, &item.branch)
        || (!ui.shows(&item.repo, &item.branch) && !item.remote.as_ref().is_some_and(|remote| ui.shows(&item.repo, &remote.name)))
    {
        return false;
    }
    let filter = WorkFilter::new(&ui.filter);
    !filter.matches_item(item, filter.matches(&[&item.repo]))
        && filter.matches_terminal(&item.branch, previous) != filter.matches_terminal(&item.branch, current)
}

/// The rows of the repositories `shows` accepts by id, visiting only the indexed branch groups.
pub fn rows_with_branches<'a>(
    snapshot: &Snapshot,
    ui: &UiState,
    shows: impl Fn(&str) -> bool,
    branches: impl Fn(&RepoData) -> std::borrow::Cow<'a, BranchGroups>,
) -> Vec<Row> {
    let mut rows = Vec::new();
    let filter = WorkFilter::new(&ui.filter);
    let names = WorkFilter::new(&ui.work_filter);
    let searching = ui.work_branches_filtered();
    let pr_matches = |pr: &PullRequest| filter.matches(&[&pr.source, &pr.target, &pr.title, &format!("#{}", pr.id)]);
    if !searching && let Some(error) = &snapshot.herdr_error {
        rows.push(Row::Problem { repo: None, message: format!("Herdr: {error}") });
    }
    for repo in snapshot.repos.iter().filter(|repo| shows(&repo.id)) {
        let id = &repo.id;
        let repo_matches = filter.matches(&[id]);
        let start = rows.len();
        rows.push(Row::Repo { repo: id.clone() });
        for message in repo.error.iter().cloned() {
            rows.push(Row::Problem { repo: Some(id.clone()), message });
        }
        let after_headers = rows.len();
        if !searching && ui.collapsed_repos.contains(id) {
            continue;
        }
        let groups = branches(repo);
        for item in groups.items.iter().map(|&ix| &snapshot.items[ix]) {
            let branch = &item.branch;
            if ui.is_hidden(id, branch)
                || (!ui.shows(id, branch) && !item.remote.as_ref().is_some_and(|remote| ui.shows(id, &remote.name)))
                || !names.matches_item_name(item)
            {
                continue;
            }
            let parent_matches = filter.matches_item(item, repo_matches);
            let index = rows.len();
            rows.extend(item.prs.iter().filter(|pr| parent_matches || pr_matches(pr)).map(|pr| Row::ItemPr {
                repo: id.clone(),
                branch: branch.clone(),
                pr: pr.clone(),
            }));
            rows.extend(item.agents.iter().filter(|agent| parent_matches || filter.matches_terminal(branch, agent)).map(|terminal| Row::ItemAgent {
                repo: id.clone(),
                branch: branch.clone(),
                terminal: terminal.clone(),
            }));
            rows.extend(item.servers.iter().filter(|server| parent_matches || filter.matches_terminal(branch, server)).map(|terminal| Row::ItemServer {
                repo: id.clone(),
                branch: branch.clone(),
                terminal: terminal.clone(),
            }));
            if parent_matches || rows.len() > index {
                rows.insert(index, Row::Item { repo: id.clone(), branch: branch.clone() });
            }
        }

        section(
            &mut rows,
            id,
            SectionKind::Local,
            ui,
            groups
                .locals
                .iter()
                .map(|&ix| &repo.branches[ix])
                .filter(|branch| {
                    ui.shows(id, &branch.name) && names.matches(&[&branch.name]) && (repo_matches || filter.matches(&[&branch.name, &branch.subject]))
                })
                .map(|branch| Row::Branch { repo: id.clone(), branch: branch.clone() }),
        );
        remote_section(&mut rows, repo, &groups, ui, &filter, &names, repo_matches);
        section(
            &mut rows,
            id,
            SectionKind::Stashes,
            ui,
            repo.stashes
                .iter()
                .filter(|stash| ui.shows(id, &stash.name) && names.matches(&[&stash.name]) && (repo_matches || filter.matches(&[&stash.name, &stash.message])))
                .map(|stash| Row::Stash { repo: id.clone(), stash: stash.clone() }),
        );
        section(
            &mut rows,
            id,
            SectionKind::Tags,
            ui,
            repo.tags
                .iter()
                .filter(|tag| ui.shows(id, &tag.name) && names.matches(&[&tag.name]) && (repo_matches || filter.matches(&[&tag.name])))
                .map(|tag| Row::Tag { repo: id.clone(), tag: tag.clone() }),
        );
        // The header alone is not a match; retain folded or errored repositories.
        if (searching && rows.len() == after_headers) || (!repo_matches && rows.len() == start + 1) {
            rows.truncate(start);
        }
    }
    rows
}

fn remote_section(rows: &mut Vec<Row>, repo: &RepoData, groups: &BranchGroups, ui: &UiState, filter: &WorkFilter, names: &WorkFilter, repo_matches: bool) {
    let id = &repo.id;
    let searching = ui.work_branches_filtered();
    let section_expanded = searching || !ui.collapsed.contains(&SectionKind::Remote.key(id));
    let no_manual_hiding = !ui.hidden.contains_key(id) && ui.solo_in(id).is_none();
    let mut total = 0;
    let mut any_group = false;
    let header = rows.len();
    for (name, group) in &groups.remotes {
        let url = group.configured.map(|ix| repo.remotes[ix].url.as_str());
        let group_matches = repo_matches || filter.matches(&[name, url.unwrap_or_default()]);
        let expanded = section_expanded && (searching || ui.remote_expanded(id, name));
        let row = rows.len();
        let count = if !expanded && !searching && group_matches && no_manual_hiding {
            // A collapsed, unfiltered group needs only its already indexed length.
            group.indices.len()
        } else {
            let matching = group.indices.iter().map(|&ix| &repo.branches[ix]).filter(|branch| {
                ui.shows(id, &branch.name) && names.matches(&[&branch.name]) && (group_matches || filter.matches(&[&branch.name, &branch.subject]))
            });
            if expanded {
                rows.extend(matching.map(|branch| Row::Branch { repo: id.clone(), branch: branch.clone() }));
                rows.len() - row
            } else {
                matching.count()
            }
        };
        if count != 0 || (!searching && group_matches) {
            total += count;
            any_group = true;
            if section_expanded {
                rows.insert(row, Row::Remote { repo: id.clone(), name: name.clone(), url: url.map(str::to_owned), count });
            }
        }
    }
    if any_group {
        rows.insert(header, Row::Section { repo: id.clone(), kind: SectionKind::Remote, count: total });
    }
}

fn section(rows: &mut Vec<Row>, repo: &str, kind: SectionKind, ui: &UiState, children: impl Iterator<Item = Row>) {
    let mut children = children.peekable();
    if children.peek().is_none() {
        return;
    }
    let header = rows.len();
    rows.push(Row::Section { repo: repo.to_owned(), kind, count: 0 });
    let count = if !ui.work_branches_filtered() && ui.collapsed.contains(&kind.key(repo)) {
        children.count()
    } else {
        rows.extend(children);
        rows.len() - header - 1
    };
    rows[header] = Row::Section { repo: repo.to_owned(), kind, count };
}

pub fn branch_target(repo: &str, branch: &Branch) -> Target {
    Target::Branch { repo: repo.to_owned(), name: branch.name.clone(), kind: branch.kind.clone(), upstream: branch.upstream.clone(), sha: branch.sha.clone() }
}

pub fn target(row: &Row, snapshot: &Snapshot) -> Option<Target> {
    Some(match row {
        Row::Repo { repo } => Target::Repo { repo: repo.clone() },
        Row::Item { repo, branch } => {
            let item = snapshot.item(repo, branch)?;
            match item.local.as_ref().or(item.remote.as_ref()) {
                Some(branch) => branch_target(repo, branch),
                // A detached worktree has no branch to act on, only the worktree.
                None => Target::Worktree { repo: repo.clone(), tree: item.worktree.clone()? },
            }
        }
        Row::Branch { repo, branch } => branch_target(repo, branch),
        Row::Stash { repo, stash } => Target::Stash { repo: repo.clone(), name: stash.name.clone() },
        Row::Tag { repo, tag } => Target::Tag { repo: repo.clone(), name: tag.name.clone() },
        Row::ItemPr { repo, pr, .. } => Target::PullRequest { repo: repo.clone(), pr: pr.clone() },
        Row::ItemAgent { terminal, .. } => Target::Agent { terminal: terminal.clone() },
        Row::ItemServer { terminal, .. } => Target::Server { terminal: terminal.clone() },
        Row::Remote { repo, name, url, .. } => Target::Remote { repo: repo.clone(), name: name.clone(), url: url.clone()? },
        Row::Section { .. } | Row::Problem { .. } => return None,
    })
}

/// One payload type for branches, work items, and commit drags from the detail pane.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DragRef {
    pub repo: String,
    pub reference: RefTarget,
}

impl DragRef {
    pub fn for_branch(repo: &str, branch: &Branch) -> Self {
        Self { repo: repo.to_owned(), reference: RefTarget::Branch { name: branch.name.clone(), kind: branch.kind.clone() } }
    }
}

pub fn drag(row: &Row, snapshot: &Snapshot) -> Option<DragRef> {
    let (repo, branch) = match row {
        Row::Branch { repo, branch } => (repo, branch),
        Row::Item { repo, branch } => {
            let item = snapshot.item(repo, branch)?;
            (repo, item.local.as_ref().or(item.remote.as_ref())?)
        }
        _ => return None,
    };
    Some(DragRef::for_branch(repo, branch))
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TicketConnection {
    pub source: TrackerSource,
    pub tracker: Tracker,
}

impl TicketConnection {
    pub fn from_source(config: &Config, source: TrackerSource) -> Option<Self> {
        let tracker = config.desk(&source.desk)?.tracker(&source.id)?.clone();
        Some(Self { source, tracker })
    }

    fn matches(&self, config: &Config) -> bool {
        config.desk(&self.source.desk).and_then(|desk| desk.tracker(&self.source.id)) == Some(&self.tracker)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CachedTicketDetail {
    connection: TicketConnection,
    detail: TicketDetail,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TicketDetail {
    pub ticket: Ticket,
    pub comments: Vec<Comment>,
    pub transitions: Vec<Transition>,
}

pub fn load_ticket_detail(backend: &Backend, key: &TicketKey, source: Option<&TrackerSource>) -> Result<TicketDetail> {
    let tickets = backend.trackers.for_ticket(key, source)?;
    let (mut ticket, comments) = tickets.ticket_with_comments(key)?;
    ticket.source = source.cloned();
    Ok(TicketDetail { ticket, comments, transitions: tickets.transitions(key)? })
}

#[derive(Clone, Debug, Default)]
pub struct WorkDetail {
    pub dir: Option<PathBuf>,
    pub files: Vec<FileStatus>,
    pub commits: Vec<Commit>,
}

pub fn work_detail_dir<'a>(env: &'a RepoEnv, revision: &str) -> Option<&'a Path> {
    env.worktrees.iter().find(|tree| tree.branch.as_deref().unwrap_or(&tree.sha) == revision).map(|tree| tree.path.as_path())
}

pub fn load_work_detail(backend: &Backend, snapshot: &Snapshot, repo: &str, focus: Option<&str>, ui: &UiState, limit: usize) -> Result<WorkDetail> {
    let env = snapshot.repo_env(repo).ok_or_else(|| anyhow!("No repository {repo:?}"))?;
    let dir = focus.and_then(|revision| work_detail_dir(env, revision));
    let files = dir.map(|path| git::status(backend.runner.as_ref(), path)).transpose()?.unwrap_or_default();
    let commits = load_commits(backend, snapshot, repo, focus, ui, limit)?;
    Ok(WorkDetail { dir: dir.map(Path::to_path_buf), files, commits })
}

/// Starts walks only at visible refs; a hidden tip may still be reachable from a visible one.
pub fn load_commits(backend: &Backend, snapshot: &Snapshot, repo: &str, focus: Option<&str>, ui: &UiState, limit: usize) -> Result<Vec<Commit>> {
    let env = snapshot.repo_env(repo).ok_or_else(|| anyhow!("No repository {repo:?}"))?;
    let data = snapshot.repos.iter().find(|data| data.id == repo).ok_or_else(|| anyhow!("No repository data for {repo:?}"))?;
    let mut refs = Vec::new();
    let chosen = ui.solo_in(repo).or(focus);
    if chosen.is_some() || ui.hidden.contains_key(repo) {
        let shows = |name: &str| ui.shows(repo, name) && chosen.is_none_or(|rev| rev == name);
        refs.extend(data.branches.iter().filter(|branch| shows(&branch.name)).map(|branch| match branch.kind {
            RefKind::Local => format!("refs/heads/{}", branch.name),
            RefKind::Remote { .. } => format!("refs/remotes/{}", branch.name),
        }));
        refs.extend(data.tags.iter().filter(|tag| shows(&tag.name)).map(|tag| format!("refs/tags/{}", tag.name)));
        refs.extend(env.worktrees.iter().filter(|tree| tree.branch.is_none() && shows(&tree.sha)).map(|tree| tree.sha.clone()));
        if refs.is_empty() {
            return Ok(Vec::new());
        }
    }
    let revs: Vec<_> = refs.iter().map(String::as_str).collect();
    let mut commits = git::log(backend.runner.as_ref(), &env.path, &revs, limit)?;
    for commit in &mut commits {
        commit.refs.retain(|name| ui.shows(repo, name.strip_prefix("tag: ").unwrap_or(name)));
    }
    Ok(commits)
}

pub fn load_commit_files(backend: &Backend, snapshot: &Snapshot, repo: &str, sha: &str) -> Result<Vec<String>> {
    let env = snapshot.repo_env(repo).ok_or_else(|| anyhow!("No repository {repo:?}"))?;
    git::commit_files(backend.runner.as_ref(), &env.path, sha)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::demo::{self, MAIL, PAGING};
    use hj_desk_core::action::{Answers, menu, plan, worktree_dir};
    use hj_desk_core::exec;
    use hj_desk_core::forge::{MergeStrategy, NewPullRequest, PrState};
    use hj_desk_core::git::Change;

    /// Counts the commands running at once, around the demo's runner.
    struct Overlap {
        inner: Arc<dyn Runner>,
        now: Mutex<(usize, usize)>,
    }

    impl Runner for Overlap {
        fn run(&self, cmd: &Cmd) -> Result<hj_desk_core::run::Output> {
            let mut now = self.now.lock().unwrap();
            now.0 += 1;
            now.1 = now.1.max(now.0);
            drop(now);
            let out = self.inner.run(cmd);
            self.now.lock().unwrap().0 -= 1;
            out
        }
    }

    #[test]
    fn parallel_reads_build_the_same_snapshot_as_serial_ones() {
        let (mut config, mut backend) = demo::build().unwrap();
        let root = config.repos[0].path.parent().unwrap().to_owned();
        // A third Repository with no base, so the default-branch read runs too, and a missing one whose reads fail.
        let copy = root.join("shop-copy");
        backend.runner.run(&git::git(&root).args(["clone", "--quiet", "shop", "shop-copy"])).unwrap().ok().unwrap();
        config.repos.push(config::Repo { id: "shop-copy".into(), path: copy, base: None, forge: None, server: None, ..config.repos[0].clone() });
        config.repos.push(config::Repo { id: "gone".into(), path: root.join("gone"), base: None, forge: None, server: None, ..config.repos[0].clone() });
        let overlap = Arc::new(Overlap { inner: backend.runner.clone(), now: Mutex::new((0, 0)) });
        backend.runner = overlap.clone();
        let comparable = |mut snapshot: Snapshot| {
            // Fetch records the actual completion time; command order must not affect any other field.
            snapshot.repos.iter_mut().for_each(|repo| repo.prs_fetched_at = None);
            serde_json::to_value(&snapshot).unwrap()
        };
        let serial = comparable(load_with(&config, &backend, Prs::Fetch, 1));
        assert_eq!(overlap.now.lock().unwrap().1, 1, "jobs 1 reads one after another");
        let parallel = comparable(load(&config, &backend, Prs::Fetch));
        let most = overlap.now.lock().unwrap().1;
        assert!((2..=READ_JOBS).contains(&most), "{most} reads ran at once");
        assert_eq!(serial, parallel);
        let repos = serial["repos"].as_array().unwrap();
        assert_eq!(repos.iter().map(|repo| repo["id"].as_str().unwrap()).collect::<Vec<_>>(), ["shop", "pay", "shop-copy", "gone"]);
        assert!(!repos[2]["branches"].as_array().unwrap().is_empty());
        assert!(repos[3]["error"].as_str().unwrap().starts_with("Branches: "));
    }

    #[test]
    fn refresh_has_one_trailing_rerun_and_a_sticky_fetch() {
        use RefreshKind::*;
        let now = Instant::now();
        let mut queue = RefreshQueue::default();
        assert_eq!(queue.request(Keep, now), Some(Keep.into()));
        assert!(queue.running());
        assert_eq!(queue.request(Keep, now), None);
        assert_eq!(queue.request(Fetch, now), None);
        assert_eq!(queue.request(Keep, now), None);
        assert_eq!(queue.complete(now), Some(Fetch.into()));
        assert!(queue.running());
        assert_eq!(queue.request(Keep, now), None);
        assert_eq!(queue.request(Keep, now), None);
        assert_eq!(queue.complete(now), Some(Keep.into()));
        assert_eq!(queue.complete(now), None);
        assert!(!queue.running());
    }

    #[test]
    fn pending_git_refreshes_union_ids_and_full_refreshes_dominate() {
        let git = |ids: &[&str]| RefreshRequest::Git(ids.iter().map(|id| (*id).to_owned()).collect());
        let now = Instant::now();
        let mut queue = RefreshQueue::default();
        assert_eq!(queue.request(git(&["r1"]), now), Some(git(&["r1"])));
        assert_eq!(queue.request(git(&["r2"]), now), None);
        assert_eq!(queue.request(git(&["r2", "r3"]), now), None);
        assert_eq!(queue.complete(now), Some(git(&["r2", "r3"])));
        assert_eq!(queue.request(git(&["r2"]), now), None);
        assert_eq!(queue.request(RefreshKind::Keep, now), None);
        assert_eq!(queue.request(git(&["r3"]), now), None);
        assert_eq!(queue.complete(now), Some(RefreshKind::Keep.into()));
        assert_eq!(queue.complete(now), None);
    }

    #[test]
    fn config_reload_supersedes_queued_refreshes() {
        use RefreshKind::*;
        let now = Instant::now();
        let mut queue = RefreshQueue::default();
        assert_eq!(queue.request(Fetch, now), Some(Fetch.into()));
        assert_eq!(queue.request(Reload, now), None);
        assert_eq!(queue.request(Fetch, now), None);
        assert_eq!(queue.complete(now), Some(Reload.into()));
        assert_eq!(queue.complete(now), None);
    }

    #[test]
    fn refresh_status_has_one_boundary_per_read_and_none_while_idle() {
        use RefreshKind::*;
        let now = Instant::now();
        let mut queue = RefreshQueue::default();
        for (request, delay, label) in [
            (Reload.into(), 300, "Connecting…"),
            (Fetch.into(), 300, "Refreshing…"),
            (Keep.into(), 2000, "Reading repositories…"),
            (RefreshRequest::Git(BTreeSet::from(["shop".into()])), 2000, "Reading repositories…"),
        ] {
            queue.request(request, now);
            let at = now + Duration::from_millis(delay);
            let before = at - Duration::from_millis(1);
            assert_eq!(queue.shown(before), None);
            assert_eq!(queue.next_boundary(before), Some(at));
            assert_eq!(queue.shown(at), Some(label));
            assert_eq!(queue.next_boundary(at), None);
            queue.complete(at);
            assert_eq!(queue.shown(at), None);
            assert_eq!(queue.next_boundary(at), None);
        }
    }

    #[test]
    fn refresh_status_only_carries_the_reload_start_into_fetch() {
        use RefreshKind::*;
        let start = Instant::now();
        let mut queue = RefreshQueue::default();
        queue.request(Reload, start);
        let handoff = start + Duration::from_millis(230);
        queue.request(Fetch, handoff);
        queue.complete(handoff);
        assert_eq!(queue.next_boundary(handoff), Some(start + Duration::from_millis(300)));
        let later = start + Duration::from_secs(3);
        queue.request(Keep, later);
        queue.complete(later);
        assert_eq!(queue.shown(later), None);
        assert_eq!(queue.next_boundary(later), Some(later + Duration::from_secs(2)));
    }

    #[test]
    fn cache_writer_discards_superseded_snapshots_and_keeps_all_pending_views() {
        let (config, backend) = demo::build().unwrap();
        let config = Arc::new(config);
        let base = load(&config, &backend, Prs::Fetch);
        let dir = &backend.state_dir;
        let shop = config.desk("Shop").unwrap();
        let pay = config.desk("Pay").unwrap();
        let queue = Mutex::new(CacheWrites::default());
        let staged = |generation: &str| {
            let mut data = base.clone();
            data.herdr_error = Some(generation.into());
            Arc::new(data)
        };
        let batch = |snapshot| CacheBatch::new(dir.clone(), config.clone(), snapshot);
        let view = |ix: usize, fetched_at| {
            let view = &shop.views[ix];
            let result = TicketView {
                tracker_id: view.tracker.clone(),
                tracker: shop.tracker(&view.tracker).unwrap().clone(),
                query: view.query.clone(),
                group_by: view.group_by,
                fetched_at,
                tickets: Vec::new(),
            };
            BTreeMap::from([(view.id.clone(), Arc::new(result))])
        };
        let mut active = batch(staged("first"));
        active.mark_snapshot(shop.name.clone());
        assert!(queue.lock().unwrap().enqueue(active));

        let (writing, first_active) = std::sync::mpsc::channel();
        let (resume, wait) = std::sync::mpsc::channel();
        let writes = std::thread::scope(|scope| {
            let shared = &queue;
            let worker = scope.spawn(move || {
                let mut writes = Vec::new();
                CacheWrites::drain_with(shared, |batch| {
                    writes.push((batch.snapshot.herdr_error.clone().unwrap(), batch.desks.keys().cloned().collect::<Vec<_>>()));
                    if writes.len() == 1 {
                        writing.send(()).unwrap();
                        wait.recv().unwrap();
                    }
                    batch.publish();
                });
                writes
            });
            first_active.recv_timeout(std::time::Duration::from_secs(5)).unwrap();
            let discarded = staged("superseded");
            let weak = Arc::downgrade(&discarded);
            let mut older = batch(discarded);
            older.mark_snapshot(pay.name.clone());
            older.mark_views(shop.name.clone(), view(0, 1));
            older.mark_views(shop.name.clone(), view(1, 2));
            let started_older = queue.lock().unwrap().enqueue(older);
            let mut latest = batch(staged("latest"));
            latest.mark_snapshot(shop.name.clone());
            latest.mark_views(shop.name.clone(), view(0, 3));
            let started_latest = queue.lock().unwrap().enqueue(latest);
            let discarded = weak.upgrade().is_none();
            resume.send(()).unwrap();
            assert!(!started_older && !started_latest, "a blocked writer already owns the queue");
            assert!(discarded, "superseded Snapshot must not be retained until IO ends");
            worker.join().unwrap()
        });
        assert_eq!(writes, [("first".to_owned(), vec!["Shop".to_owned()]), ("latest".to_owned(), vec!["Pay".to_owned(), "Shop".to_owned()]),]);
        let shop_cache = load_cache(dir, &config, shop).unwrap().data;
        assert_eq!(shop_cache.herdr_error.as_deref(), Some("latest"));
        assert_eq!(shop_cache.ticket_views[&shop.views[0].id].fetched_at, 3);
        assert_eq!(shop_cache.ticket_views[&shop.views[1].id].fetched_at, 2);
        assert_eq!(load_cache(dir, &config, pay).unwrap().data.herdr_error.as_deref(), Some("latest"));
        assert!(!queue.lock().unwrap().running);
    }

    #[test]
    fn saved_slack_token_connects_a_desk_without_deploy_rules() {
        let (_, fixture) = demo::build().unwrap();
        let config = Config { desks: vec![Desk { name: "inbox".into(), ..Desk::default() }], ..Config::default() };
        let token = "xoxp-test";
        let secret = hj_desk_providers::scoped(hj_desk_providers::SLACK_TOKEN, "inbox");
        hj_desk_providers::secret::store(fixture.runner.as_ref(), &secret, token).unwrap();

        let connected = Backend::connect(&config, fixture.runner.clone(), fixture.config_path.clone());

        assert!(connected.slack.contains_key("inbox"));
        assert!(connected.slack_problems.is_empty());
    }

    #[test]
    fn a_rebuilt_demo_backend_follows_a_renamed_desk_and_keeps_its_state() {
        let (mut config, backend) = demo::build().unwrap();
        backend.forges["shop"].merge(7, MergeStrategy::Squash).unwrap();
        let name = "demo.reconnect";
        let value = "fixture value";
        hj_desk_providers::secret::store(backend.runner.as_ref(), name, value).unwrap();
        let status = git::git(&config.repo("shop").unwrap().path).args(["status", "--short"]);
        backend.runner.run(&status).unwrap().ok().unwrap();
        let before = backend.git.logs.snapshot("Shop", true);
        assert!(!before.is_empty());
        config.desk_mut("Shop").unwrap().name = "Storefront".into();

        let rebuilt = (backend.reconnect)(&config);

        assert!(rebuilt.trackers.in_desk("Storefront").is_ok());
        assert!(rebuilt.trackers.in_desk("Shop").is_err());
        assert_eq!(rebuilt.slack.keys().collect::<Vec<_>>(), ["Storefront"]);
        let merged = rebuilt.forges["shop"].pull_requests().unwrap().into_iter().find(|pr| pr.id == 7).unwrap();
        assert_eq!(merged.state, PrState::Merged, "the demo's pull requests outlive the rebuild");
        assert_eq!(hj_desk_providers::secret::read(rebuilt.runner.as_ref(), name).unwrap().as_deref(), Some(value));
        assert_eq!(rebuilt.git.logs.snapshot("Shop", true), before, "the recorded history outlives the rebuild");
        rebuilt.runner.run(&status).unwrap().ok().unwrap();
        assert_eq!(rebuilt.git.logs.snapshot("Storefront", true).len(), 1, "new Git reads use the rebuilt Desk scope");
        assert_eq!(rebuilt.git.logs.snapshot("Shop", true), before);
    }

    #[test]
    fn rows_can_be_limited_to_the_repositories_of_one_project() {
        let (mut config, backend) = demo::build().unwrap();
        let snapshot = load(&config, &backend, Prs::Fetch);
        let repos = |config: &Config, project: &str| {
            rows_in(&snapshot, &UiState::default(), |id| config.repo(id).is_some_and(|repo| repo.in_project(project)))
                .into_iter()
                .filter_map(|row| if let Row::Repo { repo } = row { Some(repo) } else { None })
                .collect::<Vec<_>>()
        };
        assert_eq!((repos(&config, "ABC"), repos(&config, "PAY")), (vec!["shop".to_owned()], vec!["pay".to_owned()]));
        config.repos[1].projects.clear();
        assert_eq!(repos(&config, "ABC"), ["shop", "pay"], "a repository that names no project goes with every project");
        let in_desk = |name: &str| config.repos.iter().filter(|repo| repo.in_desk(config.desk(name).unwrap())).map(|repo| repo.id.as_str()).collect::<Vec<_>>();
        assert_eq!((in_desk("Shop"), in_desk("Pay")), (vec!["shop"], vec!["pay"]), "each tab shows the repositories it lists, whatever their projects");
    }

    #[test]
    fn a_snapshot_carries_each_project_workflow_and_keeps_it_between_fetches() {
        let (config, backend) = demo::build().unwrap();
        let fetched = load(&config, &backend, Prs::Fetch);
        let names = |snapshot: &Snapshot, project: &str| snapshot.statuses[project].iter().map(|status| status.name.clone()).collect::<Vec<_>>();
        assert_eq!(names(&fetched, "PAY"), ["할 일", "진행 중", "QA", "완료"]);
        assert!(names(&fetched, "ABC").contains(&"dev 반영".to_owned()));
        let kept = load(&config, &backend, Prs::Keep(&fetched));
        assert_eq!(kept.statuses, fetched.statuses);
        assert!(kept.status_problems.is_empty());
    }

    #[test]
    fn real_plans_use_repo_lanes_even_when_git_has_no_cwd() {
        let (config, backend) = demo::build().unwrap();
        let snapshot = load(&config, &backend, Prs::Fetch);
        let env = snapshot.env(&config);
        let shop = Lane::Repo("shop".into());
        let mail = snapshot.item("shop", MAIL).unwrap();
        let tree = mail.worktree.as_ref().unwrap();
        let worktree = Target::Worktree { repo: "shop".into(), tree: tree.clone() };
        let remove = plan("worktree.remove", &worktree, &Answers::new(), &env).unwrap();
        assert_eq!(lane(&worktree, &remove, &snapshot), shop);
        let changes = Target::Changes { dir: tree.path.clone() };
        let commit = plan("changes.commit", &changes, &Answers::from([("message".into(), "Update mail".into())]), &env).unwrap();
        assert_eq!(lane(&changes, &commit, &snapshot), shop);
        let key = TicketKey::parse("ABC-134").unwrap();
        let detail = load_ticket_detail(&backend, &key, None).unwrap();
        let ticket = Target::Ticket { ticket: detail.ticket, transitions: detail.transitions };
        let start = menu(&ticket, &env).into_iter().find(|item| item.id == "work.start:shop").unwrap();
        let answers = start.form.iter().map(|field| (field.key.clone(), field.initial.clone())).collect();
        let steps = plan(&start.id, &ticket, &answers, &env).unwrap();
        assert_eq!(lane(&ticket, &steps, &snapshot), shop);
        let open = plan("ticket.open", &ticket, &Answers::new(), &env).unwrap();
        assert_eq!(lane(&ticket, &open, &snapshot), Lane::Free);
        let unknown = [Step::Run(Cmd::new("unknown"))];
        assert_eq!(lane(&ticket, &unknown, &snapshot), Lane::Shared);
    }

    #[test]
    fn a_start_plan_for_two_repositories_uses_the_shared_lane() {
        let (mut config, backend) = demo::build().unwrap();
        let snapshot = load(&config, &backend, Prs::Fetch);
        let shop = config.desks.iter_mut().find(|desk| desk.repos == ["shop"]).unwrap();
        shop.repos.push("pay".into());
        config.repos.iter_mut().find(|repo| repo.id == "pay").unwrap().projects.push("ABC".into());
        let detail = load_ticket_detail(&backend, &TicketKey::parse("ABC-134").unwrap(), None).unwrap();
        let target = Target::Ticket { ticket: detail.ticket, transitions: detail.transitions };
        let env = snapshot.env(&config);
        let start = menu(&target, &env).into_iter().find(|item| item.id == "work.start").unwrap();
        let mut answers = start.form.into_iter().map(|field| (field.key, field.initial)).collect::<Answers>();
        answers.insert("agent".into(), "none".into());
        let steps = plan(&start.id, &target, &answers, &env).unwrap();
        assert_eq!(lane(&target, &steps, &snapshot), Lane::Shared);
        answers.insert("repo:shop".into(), "false".into());
        let steps = plan(&start.id, &target, &answers, &env).unwrap();
        assert_eq!(lane(&target, &steps, &snapshot), Lane::Repo("pay".into()));
    }

    #[test]
    fn demo_rows_join_worktrees_agents_servers_and_pull_requests() {
        let (config, backend) = demo::build().unwrap();
        let mut snapshot = load(&config, &backend, Prs::Fetch);
        snapshot.set_terminals(&read_herdr(backend.runner.as_ref()).unwrap());
        let rows = rows(&snapshot, &UiState::default());
        let item_row = |name| rows.iter().any(|row| matches!(row, Row::Item { repo, branch } if repo == "shop" && branch == name));
        assert!(item_row(MAIL) && item_row(PAGING));
        let mail = snapshot.item("shop", MAIL).unwrap();
        assert_eq!(mail.worktree_path(), Some(&worktree_dir(snapshot.repo_env("shop").unwrap(), MAIL)));
        assert_eq!(mail.local.as_ref().unwrap().ahead, 1);
        assert_eq!(mail.agents.len(), 1);
        assert_eq!(mail.agents[0].status.as_deref(), Some("blocked"));
        assert_eq!(mail.servers.len(), 1);
        assert_eq!(mail.servers[0].urls(), ["https://shop-local.test:3394/"]);
        assert!(rows.iter().any(
            |row| matches!(row, Row::ItemAgent { repo, branch, terminal } if repo == "shop" && branch == MAIL && terminal.status.as_deref() == Some("blocked"))
        ));
        assert!(rows.iter().any(|row| matches!(row, Row::ItemServer { repo, branch, .. } if repo == "shop" && branch == MAIL)));
        assert!(rows.iter().any(|row| matches!(row, Row::ItemPr { repo, branch, pr } if repo == "shop" && branch == PAGING && pr.id == 7)));
        assert_eq!(
            rows.iter()
                .filter_map(|row| match row {
                    Row::Section { repo, kind, .. } if repo == "shop" => Some(kind.label()),
                    _ => None,
                })
                .collect::<Vec<_>>(),
            ["Local", "Remote", "Stashes", "Tags"]
        );
        assert!(worktree_rows(&snapshot, &["shop".into()], MAIL).rows.iter().any(|row| Some(&row.tree.path) == mail.worktree_path()));
        assert!(!rows.iter().any(|row| matches!(row, Row::Section { count: 0, .. } | Row::Problem { .. })));

        let detail = load_work_detail(&backend, &snapshot, "shop", Some(MAIL), &UiState::default(), 50).unwrap();
        assert_eq!(detail.dir.as_ref(), mail.worktree_path());
        assert!(detail.files.iter().any(|file| file.path == "src/mail.ts" && file.staged == Some(Change::Added)));
        assert!(detail.files.iter().any(|file| file.path == "README.md" && file.unstaged == Some(Change::Modified)));
        let files = load_commit_files(&backend, &snapshot, "shop", &detail.commits[0].sha).unwrap();
        assert_eq!(files, ["src/reset.ts"]);
        let ticket = load_ticket_detail(&backend, &TicketKey::parse("ABC-136").unwrap(), None).unwrap();
        assert_eq!(ticket.ticket.title, "Password reset mail links to staging");
        assert!(!ticket.transitions.is_empty());
    }

    #[test]
    fn a_review_of_a_commit_runs_in_a_review_worktree_that_is_not_in_the_work_list() {
        let (config, backend) = demo::build().unwrap();
        let repo = &config.repos.iter().find(|repo| repo.id == "shop").unwrap().path;
        let sha = backend.runner.run(&git::git(repo).args(["rev-parse", "HEAD"])).unwrap().ok().unwrap();
        let sha = sha.trim();
        let folder = hj_desk_core::review::worktree_path(&backend.state_dir, "shop", sha).unwrap();
        let add = hj_desk_core::review::add_worktree_cmd(repo, &backend.state_dir, "shop", sha).unwrap();
        backend.runner.run(&add).unwrap().ok().unwrap();
        let folder = folder.canonicalize().unwrap();
        assert!(git::worktrees(backend.runner.as_ref(), repo).unwrap().iter().any(|tree| tree.path == folder));

        let snapshot = load(&config, &backend, Prs::Fetch);
        assert!(!snapshot.repo_env("shop").unwrap().worktrees.iter().any(|tree| tree.path == folder));
        assert!(!snapshot.items.iter().any(|item| item.worktree_path() == Some(&folder)));
        assert!(!worktree_rows(&snapshot, &["shop".into()], "").rows.iter().any(|row| row.tree.path == folder));
    }

    #[test]
    fn work_no_ticket_names_shows_with_its_agents() {
        let (config, backend) = demo::build().unwrap();
        let mut snapshot = load(&config, &backend, Prs::Fetch);
        snapshot.set_terminals(&read_herdr(backend.runner.as_ref()).unwrap());
        let rows = rows(&snapshot, &UiState::default());
        let agent_under = |repo_id: &str, name: &str, address: &str| {
            rows.iter().any(|row| matches!(row, Row::ItemAgent { repo, branch, terminal } if repo == repo_id && branch == name && terminal.address == address))
        };

        let spike = snapshot.item("shop", "spike/search-ranking").unwrap();
        assert!(spike.tickets.is_empty() && spike.worktree.is_some());
        assert!(agent_under("shop", "spike/search-ranking", "demo-spike"), "an agent in a subfolder of a ticketless worktree");
        let menu_of = |name: &str| target(&Row::Item { repo: spike.repo.clone(), branch: name.into() }, &snapshot);
        assert!(matches!(menu_of("spike/search-ranking"), Some(Target::Branch { .. })));

        let tried = snapshot.items.iter().find(|item| item.repo == "pay" && item.is_detached()).unwrap();
        assert!(tried.title().starts_with("try-refund · detached "), "{}", tried.title());
        assert!(agent_under("pay", &tried.branch, "demo-try"), "an agent in a worktree at no branch");
        let row = Row::Item { repo: "pay".into(), branch: tried.branch.clone() };
        assert!(rows.contains(&row));
        assert!(matches!(target(&row, &snapshot), Some(Target::Worktree { tree, .. }) if tree.path.ends_with("pay.worktrees/try-refund")));
    }

    #[test]
    fn filter_and_collapse_remove_rows_without_changing_the_snapshot() {
        let (config, backend) = demo::build().unwrap();
        let snapshot = load(&config, &backend, Prs::Fetch);
        let mut ui = UiState::default();
        let all_count = rows(&snapshot, &ui).len();
        ui.filter = "abc-140 PAGING".into();
        let filtered = rows(&snapshot, &ui);
        assert!(filtered.len() < all_count);
        assert!(filtered.iter().any(|row| matches!(row, Row::Item { branch, .. } if branch == PAGING)));
        assert!(!filtered.iter().any(|row| matches!(row, Row::Item { branch, .. } if branch == MAIL)));
        assert!(filtered.iter().any(|row| matches!(row, Row::Branch { repo, branch } if repo == "shop" && branch.kind == RefKind::Local)));
        ui.collapsed.insert(SectionKind::Local.key("shop"));
        let collapsed = rows(&snapshot, &ui);
        assert!(collapsed.iter().any(|row| matches!(row, Row::Section { repo, kind: SectionKind::Local, count: 1 } if repo == "shop")));
        assert!(!collapsed.iter().any(|row| matches!(row, Row::Branch { repo, branch } if repo == "shop" && branch.kind == RefKind::Local)));
        assert!(collapsed.iter().any(|row| matches!(row, Row::Remote { repo, name, .. } if repo == "shop" && name == "origin")));
        assert!(!collapsed.iter().any(|row| matches!(row, Row::Branch { repo, branch } if repo == "shop" && matches!(branch.kind, RefKind::Remote { .. }))));
        ui.set_remote_expanded("shop", "origin", true);
        assert!(
            rows(&snapshot, &ui)
                .iter()
                .any(|row| matches!(row, Row::Branch { repo, branch } if repo == "shop" && matches!(branch.kind, RefKind::Remote { .. })))
        );
    }

    #[test]
    fn hide_and_solo_change_visible_refs_and_commit_walks() {
        let (config, backend) = demo::build().unwrap();
        let snapshot = load(&config, &backend, Prs::Fetch);
        let mut ui = UiState::default();
        let mail = &snapshot.item("shop", MAIL).unwrap().local.as_ref().unwrap().sha;
        let paging = &snapshot.item("shop", PAGING).unwrap().local.as_ref().unwrap().sha;
        let has = |commits: &[Commit], sha: &str| commits.iter().any(|commit| commit.sha == sha);
        let commits = |ui: &UiState| load_commits(&backend, &snapshot, "shop", None, ui, 50).unwrap();
        let all = commits(&ui);
        assert!(has(&all, mail) && has(&all, paging));

        ui.apply("shop", ViewOp::Hide(MAIL.into()));
        let hidden = commits(&ui);
        assert!(!has(&hidden, mail) && has(&hidden, paging));
        assert!(!rows(&snapshot, &ui).iter().any(|row| matches!(row, Row::Item { branch, .. } if branch == MAIL)));

        ui.apply("shop", ViewOp::Solo(MAIL.into()));
        let solo = commits(&ui);
        assert!(has(&solo, mail) && !has(&solo, paging));
        assert!(solo.iter().flat_map(|commit| &commit.refs).all(|name| name == MAIL));
        assert!(!rows(&snapshot, &ui).iter().any(|row| matches!(row, Row::Item { branch, .. } if branch == PAGING)));

        ui.apply("shop", ViewOp::Reveal(PAGING.into()));
        assert_eq!(ui.reveal, Some(("shop".into(), PAGING.into())));
        assert!(has(&commits(&ui), paging));

        let has_main = |repo_id: &str, ui: &UiState| {
            rows(&snapshot, ui).iter().any(|row| matches!(row, Row::Branch { repo, branch } if repo == repo_id && branch.name == "main"))
        };
        ui.apply("shop", ViewOp::Hide("main".into()));
        assert!(!has_main("shop", &ui));
        assert!(has_main("pay", &ui));
        ui.apply("shop", ViewOp::Solo(MAIL.into()));
        assert!(has_main("pay", &ui));
    }

    #[test]
    fn branch_menu_creates_a_worktree_visible_on_the_next_load() {
        let (config, backend) = demo::build().unwrap();
        let before = load(&config, &backend, Prs::Fetch);
        let row = rows(&before, &UiState::default())
            .into_iter()
            .find(|row| matches!(row, Row::Branch { repo, branch } if repo == "shop" && branch.name == PAGING))
            .unwrap();
        let target = target(&row, &before).unwrap();
        assert!(matches!(&target, Target::Branch { repo, name, .. } if repo == "shop" && name == PAGING));
        assert_eq!(drag(&row, &before), Some(DragRef { repo: "shop".into(), reference: RefTarget::Branch { name: PAGING.into(), kind: RefKind::Local } }));
        let env = before.env(&config);
        let choices = menu(&target, &env);
        assert!(choices.iter().any(|item| item.id == "branch.checkout"));
        let create = choices.iter().find(|item| item.id == "worktree.create").unwrap();
        assert_eq!(create.disabled, None);
        let answers: Answers = create.form.iter().map(|field| (field.key.clone(), field.initial.clone())).collect();
        let steps = plan(&create.id, &target, &answers, &env).unwrap();
        let report = exec::run(&steps, &backend.services());
        assert_eq!(report.failed, None);
        let expected = worktree_dir(before.repo_env("shop").unwrap(), PAGING);
        assert!(expected.is_dir());
        let after = load(&config, &backend, Prs::Keep(&before));
        assert_eq!(after.item("shop", PAGING).unwrap().worktree_path(), Some(&expected));
        assert!(worktree_rows(&after, &["shop".into()], "").rows.iter().any(|row| row.tree.path == expected));
    }

    #[test]
    fn demo_remote_actions_reject_any_url_but_the_fixture_origin() {
        let (config, backend) = demo::build().unwrap();
        let snapshot = load(&config, &backend, Prs::Fetch);
        let shop = config.repo("shop").unwrap();
        let other = config.repo("pay").unwrap();
        let remotes = || git::remotes(backend.runner.as_ref(), &shop.path).unwrap();
        let before = remotes();
        let env = snapshot.env(&config);
        let edit = Target::Remote { repo: shop.id.clone(), name: before[0].name.clone(), url: before[0].url.clone() };
        let add = Target::Repo { repo: shop.id.clone() };
        let mut answers = Answers::from([("name".into(), "other".into()), ("url".into(), other.path.to_string_lossy().into_owned())]);
        for (id, target) in [("remote.edit", &edit), ("remote.add", &add)] {
            assert!(menu(target, &env).iter().any(|item| item.id == id && item.disabled.is_none()));
            let steps = plan(id, target, &answers, &env).unwrap();
            let report = exec::run(&steps, &backend.services());
            assert!(report.done.is_empty());
            assert_eq!(report.failed.unwrap().1, "the demo only allows its own local Git remote");
            assert_eq!(remotes(), before);
        }
        answers.insert("url".into(), before[0].url.clone());
        let steps = plan("remote.edit", &edit, &answers, &env).unwrap();
        assert!(exec::run(&steps, &backend.services()).ok());
    }

    #[test]
    fn keep_reuses_pull_requests_without_calling_the_forge() {
        struct NeverCall;
        impl Forge for NeverCall {
            fn id(&self) -> &str {
                panic!("Keep must not call the forge")
            }
            fn pull_requests(&self) -> Result<Vec<PullRequest>> {
                panic!("Keep must not call the forge")
            }
            fn create(&self, _: &NewPullRequest) -> Result<PullRequest> {
                panic!("Keep must not call the forge")
            }
            fn merge(&self, _: u64, _: MergeStrategy) -> Result<()> {
                panic!("Keep must not call the forge")
            }
            fn approve(&self, _: u64) -> Result<()> {
                panic!("Keep must not call the forge")
            }
            fn decline(&self, _: u64) -> Result<()> {
                panic!("Keep must not call the forge")
            }
            fn comment(&self, _: u64, _: &str) -> Result<()> {
                panic!("Keep must not call the forge")
            }
            fn compare_url(&self, _: &str, _: &str) -> String {
                panic!("Keep must not call the forge")
            }
        }
        let (config, mut backend) = demo::build().unwrap();
        let fetched = load(&config, &backend, Prs::Fetch);
        backend.forges.insert("shop".into(), Box::new(NeverCall));
        let kept = load(&config, &backend, Prs::Keep(&fetched));
        let prs = |snapshot: &Snapshot| snapshot.item("shop", PAGING).unwrap().prs.clone();
        assert_eq!(prs(&kept), prs(&fetched));
        assert_eq!(prs(&kept)[0].id, 7);
    }
}
