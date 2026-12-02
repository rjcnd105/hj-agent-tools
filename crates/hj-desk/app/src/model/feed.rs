//! Bounded Summary reads after Views and pull requests have settled.

use super::{Backend, Snapshot, TicketConnection, each_bounded};
use anyhow::Result;
use hj_desk_core::config::{Config, Desk, SummaryRules, Tracker};
use hj_desk_core::feed::{self, FEED_PER_DESK_CAP, FeedItem, FeedKind, FeedTarget, RECENT_TICKET_LIMIT, RecentTicketScope, TicketCommentEntry};
use hj_desk_core::forge::{BuildState, Forge, ForgeRef, PrState, PullRequest};
use hj_desk_core::ticket::{ReadOnlyTicketProvider, Status, Ticket, TicketKey, TicketProvider, TrackerSource};
use hj_desk_providers::{jira::RECENT_ISSUE_LIMIT, time};
use serde::{Deserialize, Serialize};
use std::borrow::Borrow;
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::OnceLock;

#[cfg(test)]
mod tests;

const FEED_JOBS: usize = 4;
const MAX_FEED_REQUESTS_TOTAL: usize = 24;
const DISCOVERY_COOLDOWN: i64 = 60;

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum FeedOrigin {
    Tracker(TrackerSource),
    Repo(String),
}

impl FeedOrigin {
    pub fn of(item: &FeedItem) -> Self {
        match &item.target {
            FeedTarget::Ticket { source, .. } => Self::Tracker(source.clone()),
            FeedTarget::PullRequest { repo, .. } => Self::Repo(repo.clone()),
        }
    }

    fn problem_key(&self) -> String {
        let segment = |part: &str| part.replace('%', "%25").replace('/', "%2F");
        match self {
            Self::Tracker(source) => format!("tracker/{}/{}", segment(&source.desk), segment(&source.id)),
            Self::Repo(repo) => format!("repo/{}", segment(repo)),
        }
    }

    pub fn belongs_to(&self, config: &Config, desk: &Desk) -> bool {
        match self {
            Self::Tracker(source) => source.desk == desk.name && desk.tracker(&source.id).is_some(),
            Self::Repo(id) => config.repo(id).is_some_and(|repo| repo.in_desk(desk)),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub(crate) enum FeedConnection {
    Tracker { tracker: Tracker },
    Repo { path: PathBuf, configured: Option<ForgeRef>, resolved: Option<ForgeRef> },
}

type Bindings = BTreeMap<String, FeedConnection>;

impl FeedConnection {
    fn identify(origin: &FeedOrigin, config: &Config, backend: &Backend) -> Option<Self> {
        match origin {
            FeedOrigin::Tracker(source) => Some(Self::Tracker { tracker: config.desk(&source.desk)?.tracker(&source.id)?.clone() }),
            FeedOrigin::Repo(id) => {
                let repo = config.repo(id)?;
                Some(Self::Repo { path: repo.path.clone(), configured: repo.forge.clone(), resolved: backend.forge_refs.get(id).cloned() })
            }
        }
    }

    fn matches_cached_config(&self, origin: &FeedOrigin, config: &Config) -> bool {
        match (self, origin) {
            (Self::Tracker { tracker }, FeedOrigin::Tracker(source)) => config.desk(&source.desk).and_then(|desk| desk.tracker(&source.id)) == Some(tracker),
            (Self::Repo { path, configured, resolved: Some(resolved) }, FeedOrigin::Repo(id)) => {
                config.repo(id).is_some_and(|repo| &repo.path == path && &repo.forge == configured && configured.as_ref().is_none_or(|forge| forge == resolved))
            }
            _ => false,
        }
    }
}

fn retain_bound(items: &mut Vec<FeedItem>, config: &Config, bindings: &Bindings) {
    items.retain_mut(|item| {
        let origin = FeedOrigin::of(item);
        if !bindings.contains_key(&origin.problem_key()) {
            return false;
        }
        if let FeedOrigin::Repo(repo) = origin
            && let Some(desk) = repo_desk(config, &repo)
        {
            item.desk = desk.to_owned();
        }
        true
    });
}

fn desk_origins(desk: &Desk) -> impl Iterator<Item = FeedOrigin> + '_ {
    let trackers = desk.trackers.iter().map(|tracker| FeedOrigin::Tracker(TrackerSource::new(&desk.name, &tracker.id)));
    trackers.chain(desk.repos.iter().cloned().map(FeedOrigin::Repo))
}

fn valid_keys(bindings: &Bindings, config: &Config, desk: &Desk) -> BTreeSet<String> {
    desk_origins(desk)
        .filter_map(|origin| {
            let key = origin.problem_key();
            bindings.get(&key).is_some_and(|binding| binding.matches_cached_config(&origin, config)).then_some(key)
        })
        .collect()
}

pub(super) fn scope_snapshot(snapshot: &mut Snapshot, config: &Config, desk: &Desk) {
    let valid = valid_keys(&snapshot.feed_connections, config, desk);
    snapshot.feed_connections.retain(|key, _| valid.contains(key));
    snapshot.feed_problems.retain(|key, _| valid.contains(key));
    snapshot.feed_observations.retain(|key, _| valid.contains(key));
    finish_scope(snapshot, config);
}

pub(super) fn copy_for_desk(source: &Snapshot, snapshot: &mut Snapshot, config: &Config, desk: &Desk) {
    let valid = valid_keys(&source.feed_connections, config, desk);
    snapshot.feed_connections = source.feed_connections.iter().filter(|(key, _)| valid.contains(*key)).map(|(k, v)| (k.clone(), v.clone())).collect();
    snapshot.feed_problems = source.feed_problems.iter().filter(|(key, _)| valid.contains(*key)).map(|(k, v)| (k.clone(), v.clone())).collect();
    snapshot.feed_observations = source.feed_observations.iter().filter(|(key, _)| valid.contains(*key)).map(|(k, v)| (k.clone(), *v)).collect();
    snapshot.feed = source.feed.iter().filter(|item| valid.contains(&FeedOrigin::of(item).problem_key())).cloned().collect();
    snapshot.feed_fetched_at = source.feed_fetched_at;
    snapshot.feed_rules.clone_from(&source.feed_rules);
    finish_scope(snapshot, config);
}

fn finish_scope(snapshot: &mut Snapshot, config: &Config) {
    retain_bound(&mut snapshot.feed, config, &snapshot.feed_connections);
    retain_allowed(&mut snapshot.feed, &snapshot.feed_rules, &config.summary, |_| {});
    snapshot.feed.sort_unstable_by(feed::order);
    snapshot.feed.truncate(FEED_PER_DESK_CAP);
    if snapshot.feed_connections.is_empty() {
        snapshot.feed_fetched_at = None;
    }
}

/// A cold Desk has not re-identified its inferred Forges. Their history
/// belongs only to the staged feed until connect can verify the remote.
pub(super) fn withhold_inferred(snapshot: &mut Snapshot, config: &Config) {
    snapshot.feed_connections.retain(|_, binding| !matches!(binding, FeedConnection::Repo { configured: None, .. }));
    retain_bound(&mut snapshot.feed, config, &snapshot.feed_connections);
    snapshot.feed_problems.retain(|key, _| snapshot.feed_connections.contains_key(key));
    snapshot.feed_observations.retain(|key, _| snapshot.feed_connections.contains_key(key));
    if snapshot.feed_connections.is_empty() {
        snapshot.feed_fetched_at = None;
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct TicketStamp(String, u32);

impl TicketStamp {
    fn of(ticket: &Ticket) -> Self {
        Self(ticket.updated.clone(), ticket.comment_count)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct PrStamp(u64, Option<i64>, Option<i64>, u32, u32, PrState, Option<BuildState>);

#[derive(Clone, Debug, PartialEq, Eq)]
enum Fingerprint {
    Jira { tracker: Tracker, issues: BTreeMap<TicketKey, TicketStamp> },
    Linear { tracker: Tracker, projects: Vec<String>, latest: Option<i64>, watched: Vec<TicketKey> },
    Repo { forge: ForgeRef, prs: Vec<PrStamp> },
}

#[derive(Clone, Debug)]
struct Discovered {
    at: i64,
    tickets: Vec<Ticket>,
}

type TicketStatuses = BTreeMap<TrackerSource, BTreeMap<TicketKey, (i64, Status)>>;

#[derive(Clone, Debug, Default)]
struct ReadCursor {
    discovery: Option<FeedOrigin>,
    comments: Option<FeedOrigin>,
    forge: Option<FeedOrigin>,
}

fn cycle_after(sources: &mut [FeedOrigin], last: Option<&FeedOrigin>) {
    if let Some(index) = last.and_then(|last| sources.iter().position(|source| source == last)) {
        let next = (index + 1) % sources.len();
        sources.rotate_left(next);
    }
}

fn retain_allowed(items: &mut Vec<FeedItem>, before: &SummaryRules, after: &SummaryRules, mut removed: impl FnMut(&FeedItem)) {
    // Ticket history does not encode whether a ticket matched a View, a watch,
    // or extra JQL. Rebuild it from the remaining sources when one is removed.
    let ticket_sources_removed = before.include_assigned_tickets && !after.include_assigned_tickets
        || before.include_watched_tickets && !after.include_watched_tickets
        || before.extra_jql().is_some_and(|old| Some(old) != after.extra_jql());
    items.retain(|item| {
        let allowed = after.includes(&item.kind) && !(ticket_sources_removed && matches!(item.target, FeedTarget::Ticket { .. }));
        if !allowed {
            removed(item);
        }
        allowed
    });
}

#[derive(Clone, Debug, Default)]
pub struct FeedRefresh {
    pub items: Vec<FeedItem>,
    pub fetched_at: Option<i64>,
    pub problems: BTreeMap<String, String>,
    bindings: Bindings,
    observations: BTreeMap<String, u64>,
    fingerprints: BTreeMap<FeedOrigin, Fingerprint>,
    rules: SummaryRules,
    discovered: BTreeMap<TrackerSource, Discovered>,
    ticket_statuses: TicketStatuses,
    // Temporarily filtered status cards retain their original evidence. A new
    // read must establish current eligibility before showing them again.
    hidden_status_cards: Vec<FeedItem>,
    read_cursor: ReadCursor,
}

impl FeedRefresh {
    /// A disk Snapshot starts with no fingerprints: it can display cached rows,
    /// but cannot assume that this connection has completed a provider read.
    pub fn from_snapshot(snapshot: &Snapshot) -> Self {
        Self::from_snapshots([snapshot], &snapshot.feed_rules, time::now())
    }

    pub fn from_snapshots<'a>(snapshots: impl IntoIterator<Item = &'a Snapshot>, rules: &SummaryRules, now: i64) -> Self {
        let mut result = Self { rules: rules.clone(), ..Self::default() };
        for snapshot in snapshots {
            let mut cached = Self::cached_snapshot(snapshot);
            cached.update_rules(rules);
            result.merge_history(cached);
        }
        result.items = feed::merge_and_sort_since(result.items, rules.since(now), usize::MAX);
        result
    }

    pub fn cached_snapshot(snapshot: &Snapshot) -> Self {
        Self {
            items: snapshot.feed.clone(),
            fetched_at: snapshot.feed_fetched_at,
            problems: snapshot.feed_problems.clone(),
            bindings: snapshot.feed_connections.clone(),
            observations: snapshot.feed_observations.clone(),
            rules: snapshot.feed_rules.clone(),
            ..Self::default()
        }
    }

    pub fn update_rules(&mut self, rules: &SummaryRules) {
        if self.rules != *rules {
            let hidden = &mut self.hidden_status_cards;
            retain_allowed(&mut self.items, &self.rules, rules, |item| {
                if matches!(item.kind, FeedKind::TicketStatus { .. }) {
                    hidden.push(item.clone());
                }
            });
            hidden.sort_unstable_by(feed::order);
            let mut seen = BTreeSet::new();
            let mut per_desk = BTreeMap::<_, usize>::new();
            hidden.retain(|item| {
                let count = per_desk.entry(item.desk.clone()).or_default();
                if *count >= FEED_PER_DESK_CAP || !seen.insert(item.id.clone()) {
                    return false;
                }
                *count += 1;
                true
            });
            self.fingerprints.clear();
            self.read_cursor = ReadCursor::default();
            if self.rules.include_watched_tickets != rules.include_watched_tickets
                || self.rules.extra_jql() != rules.extra_jql()
                || self.rules.days() != rules.days()
            {
                self.discovered.clear();
            }
            self.rules.clone_from(rules);
        }
    }

    /// Restore in-memory history after Backend resolves Repo origins.
    /// Validate each source before merging: shared Repo copies can have
    /// different origins if the last publication stopped partway through.
    pub fn restore_after_connect(config: &Config, backend: &Backend, history: impl IntoIterator<Item = Self>, now: i64) -> Self {
        let live = live_bindings(config, backend);
        let mut restored = Self { rules: config.summary.clone(), ..Self::default() };
        for mut cached in history {
            cached.verify(config, &live);
            cached.update_rules(&config.summary);
            restored.merge_history(cached);
        }
        restored.items = feed::merge_and_sort_since(restored.items, config.summary.since(now), usize::MAX);
        restored
    }

    fn merge_history(&mut self, mut cached: Self) {
        self.items.extend(cached.items);
        self.fetched_at = self.fetched_at.max(cached.fetched_at);
        for key in cached.bindings.keys() {
            let incoming = cached.observations.get(key).copied().unwrap_or_default();
            let current = self.observations.get(key).copied().unwrap_or_default();
            // A shared Repo's copies can be written at different times. A
            // View-only publication advances neither success nor failure.
            // Older v5 copies have no observation; prefer a known error on ties.
            if incoming > current || (incoming == current && cached.problems.get(key) > self.problems.get(key)) {
                if incoming != 0 {
                    self.observations.insert(key.clone(), incoming);
                }
                if let Some(problem) = cached.problems.remove(key) {
                    self.problems.insert(key.clone(), problem);
                } else {
                    self.problems.remove(key);
                }
            }
        }
        self.bindings.extend(cached.bindings);
    }

    fn observe(&mut self, key: String, problem: Option<String>) {
        let sequence = self.observations.entry(key.clone()).or_default();
        *sequence = sequence.saturating_add(1);
        if let Some(problem) = problem {
            self.problems.insert(key, problem);
        } else {
            self.problems.remove(&key);
        }
    }

    pub fn retain_connections(&mut self, config: &Config, backend: &Backend) {
        let live = live_bindings(config, backend);
        self.verify(config, &live);
        self.bindings = live;
    }

    fn verify(&mut self, config: &Config, live: &Bindings) {
        self.bindings.retain(|key, old| live.get(key) == Some(old));
        retain_bound(&mut self.items, config, &self.bindings);
        retain_bound(&mut self.hidden_status_cards, config, &self.bindings);
        self.problems.retain(|key, _| self.bindings.contains_key(key));
        self.observations.retain(|key, _| self.bindings.contains_key(key));
        self.fingerprints.retain(|origin, _| self.bindings.contains_key(&origin.problem_key()));
        let connected = |source: &TrackerSource| self.bindings.contains_key(&FeedOrigin::Tracker(source.clone()).problem_key());
        self.discovered.retain(|source, _| connected(source));
        self.ticket_statuses.retain(|source, _| connected(source));
        if self.bindings.is_empty() {
            self.fetched_at = None;
        }
    }

    pub fn has_problem_in(&self, config: &Config, desk: &Desk) -> bool {
        origins(config, &desk.name).iter().any(|source| source.belongs_to(config, desk) && self.problems.contains_key(&source.problem_key()))
    }

    /// Fingerprints are kept in memory, not part of the persisted Snapshot.
    pub fn changes_snapshot(&self, snapshot: &Snapshot) -> bool {
        self.items != snapshot.feed
            || self.fetched_at != snapshot.feed_fetched_at
            || self.problems != snapshot.feed_problems
            || self.bindings != snapshot.feed_connections
            || self.observations != snapshot.feed_observations
            || self.rules != snapshot.feed_rules
    }

    /// Per-source changes belong to every Desk that includes that source,
    /// including the persisted copies of a shared Repository's feed.
    pub fn dirty_desks(&self, snapshot: &Snapshot, config: &Config) -> Vec<String> {
        fn changed_keys<V: PartialEq>(keys: &mut BTreeSet<String>, before: &BTreeMap<String, V>, after: &BTreeMap<String, V>) {
            keys.extend(before.keys().filter(|key| !after.contains_key(*key)).cloned());
            keys.extend(after.iter().filter(|(key, value)| before.get(*key) != Some(*value)).map(|(key, _)| key.clone()));
        }
        let before: BTreeMap<_, _> = snapshot.feed.iter().map(|item| (item.id.as_str(), item)).collect();
        let after: BTreeMap<_, _> = self.items.iter().map(|item| (item.id.as_str(), item)).collect();
        let mut keys = BTreeSet::new();
        for (rows, other) in [(&after, &before), (&before, &after)] {
            keys.extend(rows.iter().filter(|(id, row)| other.get(*id) != Some(*row)).map(|(_, row)| FeedOrigin::of(row).problem_key()));
        }
        changed_keys(&mut keys, &snapshot.feed_connections, &self.bindings);
        changed_keys(&mut keys, &snapshot.feed_observations, &self.observations);
        changed_keys(&mut keys, &snapshot.feed_problems, &self.problems);
        if self.rules != snapshot.feed_rules || (keys.is_empty() && self.fetched_at != snapshot.feed_fetched_at) {
            keys.extend(self.bindings.keys().cloned());
        }
        config.desks.iter().filter(|desk| desk_origins(desk).any(|origin| keys.contains(&origin.problem_key()))).map(|desk| desk.name.clone()).collect()
    }

    pub fn apply(&self, snapshot: &mut Snapshot) {
        snapshot.feed.clone_from(&self.items);
        snapshot.feed_fetched_at = self.fetched_at;
        snapshot.feed_problems.clone_from(&self.problems);
        snapshot.feed_connections.clone_from(&self.bindings);
        snapshot.feed_observations.clone_from(&self.observations);
        snapshot.feed_rules.clone_from(&self.rules);
    }
}

fn live_bindings(config: &Config, backend: &Backend) -> Bindings {
    origins(config, "").into_iter().filter_map(|origin| Some((origin.problem_key(), FeedConnection::identify(&origin, config, backend)?))).collect()
}

pub enum ManualFeedScope {
    All,
    Desk(String),
}

pub struct FeedRequest<'a, T = Ticket> {
    pub active_desk: &'a str,
    /// Results of settled Views, already grouped by the connection that read them.
    pub tickets: &'a BTreeMap<TrackerSource, Vec<T>>,
    pub snapshot: &'a Snapshot,
    pub previous: &'a FeedRefresh,
    /// A post-write refresh only checks the touched Tracker or Forge.
    pub only: Option<&'a FeedOrigin>,
    pub now: i64,
}

fn repo_desk<'a>(config: &'a Config, id: &str) -> Option<&'a str> {
    let repo = config.repo(id)?;
    config.desks.iter().find(|desk| repo.in_desk(desk)).map(|desk| desk.name.as_str())
}

fn origins(config: &Config, active: &str) -> Vec<FeedOrigin> {
    let first = config.desks.iter().filter(|desk| desk.name == active);
    let rest = config.desks.iter().filter(|desk| desk.name != active);
    let mut seen = BTreeSet::new();
    first
        .chain(rest)
        .flat_map(|desk| {
            let trackers = desk.trackers.iter().map(|tracker| FeedOrigin::Tracker(TrackerSource::new(&desk.name, &tracker.id)));
            let repos = config.repos.iter().filter(move |repo| repo.in_desk(desk)).map(|repo| FeedOrigin::Repo(repo.id.clone()));
            trackers.chain(repos)
        })
        .filter(|source| seen.insert(source.clone()))
        .collect()
}

type TicketIndex<'a> = BTreeMap<&'a TicketKey, Candidate<'a>>;

#[derive(Clone, Copy)]
struct Candidate<'a> {
    ticket: &'a Ticket,
    at: Option<i64>,
}

fn ticket_scope<'a, T: Borrow<Ticket>>(
    config: &Config,
    tickets: &'a BTreeMap<TrackerSource, Vec<T>>,
    source: &TrackerSource,
    discovered: &'a [Ticket],
) -> (Vec<String>, TicketIndex<'a>) {
    let projects: Vec<_> = config
        .desk(&source.desk)
        .into_iter()
        .flat_map(|desk| &desk.projects)
        .filter(|project| project.tracker == source.id)
        .map(|project| project.key.clone())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let mut newest = TicketIndex::new();
    for ticket in config
        .summary
        .include_assigned_tickets
        .then(|| tickets.get(source))
        .flatten()
        .into_iter()
        .flatten()
        .map(Borrow::borrow)
        .filter(|ticket| projects.is_empty() || projects.binary_search_by(|project| project.as_str().cmp(ticket.key.project())).is_ok())
        .chain(discovered)
    {
        let candidate = Candidate { ticket, at: time::epoch_seconds(&ticket.updated) };
        let order = |row: Candidate<'_>| (row.at, row.ticket.comment_count);
        if newest.get(&ticket.key).is_none_or(|old| order(candidate) >= order(*old)) {
            newest.insert(&ticket.key, candidate);
        }
    }
    (projects, newest)
}

enum Read<'a> {
    Tickets(ReadOnlyTicketProvider, RecentTicketScope),
    Repo(&'a dyn Forge, &'a [PullRequest]),
}

struct Job<'a> {
    origin: FeedOrigin,
    desk: &'a str,
    stamp: Fingerprint,
    read: Read<'a>,
    result: OnceLock<Result<Vec<FeedItem>>>,
}

impl Job<'_> {
    fn run(&self, since: i64) {
        let result = match (&self.read, &self.origin) {
            (Read::Tickets(provider, scope), FeedOrigin::Tracker(source)) => provider
                .recent_comments(scope, since, FEED_PER_DESK_CAP)
                .map(|entries| entries.into_iter().take(FEED_PER_DESK_CAP).map(|entry| FeedItem::ticket_comment(source, entry)).collect()),
            (Read::Repo(forge, prs), FeedOrigin::Repo(repo)) => forge
                .recent_activity(prs, since, FEED_PER_DESK_CAP)
                .map(|entries| entries.into_iter().take(FEED_PER_DESK_CAP).map(|entry| FeedItem::pr_activity(self.desk, repo, entry)).collect()),
            _ => unreachable!("read and origin are planned together"),
        };
        let _ = self.result.set(result);
    }
}

fn collect_ticket_statuses(refresh: &mut FeedRefresh, ticket_sets: BTreeMap<&TrackerSource, TicketIndex<'_>>, since: i64, derived: &mut Vec<FeedItem>) {
    let items = &mut refresh.items;
    refresh.hidden_status_cards.retain(|item| {
        if item.at < since {
            return false;
        }
        if let FeedTarget::Ticket { source, key, .. } = &item.target
            && ticket_sets.get(source).is_some_and(|tickets| tickets.contains_key(key))
        {
            items.push(item.clone());
            return false;
        }
        true
    });
    // Restored history supplies any known baselines; in memory also remember
    // states that did not produce a card (for example when first seen with a comment).
    for item in &refresh.items {
        if let (FeedTarget::Ticket { source, key, .. }, FeedKind::TicketStatus { status, category }) = (&item.target, &item.kind)
            && let Some(tickets) = ticket_sets.get(source)
            && tickets.contains_key(key)
        {
            let states = refresh.ticket_statuses.entry(source.clone()).or_default();
            if states.get(key).is_none_or(|(at, _)| *at < item.at) {
                states.insert(key.clone(), (item.at, Status { name: status.clone(), category: *category }));
            }
        }
    }
    for (source, tickets) in ticket_sets {
        let states = refresh.ticket_statuses.entry(source.clone()).or_default();
        states.retain(|key, _| tickets.contains_key(key));
        for Candidate { ticket, at } in tickets.into_values() {
            let Some(at) = at else { continue };
            let prior = states.get(&ticket.key);
            if prior.is_some_and(|(previous_at, _)| *previous_at > at) {
                continue;
            }
            if prior.is_none_or(|(_, status)| *status != ticket.status) {
                // A known transition is not an inference: a concurrent comment
                // should not suppress it. First observations keep the old heuristic.
                derived.extend(if prior.is_some() {
                    feed::ticket_transition(source, ticket, at, since)
                } else {
                    feed::ticket_update(source, ticket, at, since, &refresh.items)
                });
            }
            states.insert(ticket.key.clone(), (at, ticket.status.clone()));
        }
    }
}

fn cached_comments(snapshot: &Snapshot, connection: &TicketConnection, ticket: &Ticket, since: i64) -> Option<Vec<FeedItem>> {
    let cached = snapshot.ticket_details.iter().find(|entry| &entry.connection == connection && entry.detail.ticket.key == ticket.key)?;
    if TicketStamp::of(&cached.detail.ticket) != TicketStamp::of(ticket) {
        return None;
    }
    let mut comments: Vec<_> = cached
        .detail
        .comments
        .iter()
        .filter_map(|comment| {
            let at = time::epoch_seconds(&comment.created).filter(|at| *at >= since)?;
            Some((at, comment))
        })
        .collect();
    comments.sort_by_key(|(at, _)| std::cmp::Reverse(*at));
    Some(
        comments
            .into_iter()
            .take(3)
            .map(|(at, comment)| {
                FeedItem::ticket_comment(
                    &connection.source,
                    TicketCommentEntry {
                        key: ticket.key.clone(),
                        ticket_title: ticket.title.clone(),
                        ticket_url: ticket.url.clone(),
                        comment: comment.clone(),
                        at,
                    },
                )
            })
            .collect(),
    )
}

/// Run off the UI thread. View/PR data is supplied by the existing refresh, so
/// planning a read cannot start another View search or PR-list request.
#[cfg(test)]
pub fn load_feed(config: &Config, backend: &Backend, request: FeedRequest<'_>) -> FeedRefresh {
    load_feed_coalesced(config, backend, request, true, &BTreeSet::new(), None)
}

/// Admit all coalesced sources under one job and HTTP budget. A normal request
/// can still skip unchanged sources; a touched source must be read again.
pub fn load_feed_coalesced<T: Borrow<Ticket>>(
    config: &Config,
    backend: &Backend,
    request: FeedRequest<'_, T>,
    all: bool,
    touched: &BTreeSet<FeedOrigin>,
    manual: Option<&ManualFeedScope>,
) -> FeedRefresh {
    let FeedRequest { active_desk, tickets, snapshot, previous, only, now } = request;
    let rules = &config.summary;
    let since = rules.since(now);
    let mut refresh = previous.clone();
    let mut sources = origins(config, active_desk);
    if !touched.is_empty() {
        sources.sort_by_key(|origin| !touched.contains(origin));
    }
    refresh.retain_connections(config, backend);
    refresh.update_rules(rules);
    let includes_origin = |origin: &FeedOrigin| {
        if let Some(manual) = manual {
            return match manual {
                ManualFeedScope::All => true,
                ManualFeedScope::Desk(desk) => config.desk(desk).is_some_and(|desk| origin.belongs_to(config, desk)),
            };
        }
        only.is_none_or(|wanted| wanted == origin) && (all || touched.contains(origin))
    };
    let forced = |origin: &FeedOrigin| manual.is_some() || only.is_some() || touched.contains(origin);
    let mut room = MAX_FEED_REQUESTS_TOTAL;
    let mut discovered = std::mem::take(&mut refresh.discovered);
    let mut discovery_errors = BTreeSet::new();
    let discovery_enabled = (rules.ticket_comments || rules.ticket_status_changes) && (rules.include_watched_tickets || rules.extra_jql().is_some());
    let forge_enabled = rules.include_prs && (rules.pr_comments || rules.pr_reviews || rules.pr_state_changes || rules.pr_build_failures);
    let rotate = discovery_enabled && only.is_none() && touched.is_empty();
    if discovery_enabled {
        // Discovery may use at most half when direct activity also needs a
        // turn. Keep each read class moving when manual clicks bypass stamps.
        let forge_in_scope = forge_enabled && sources.iter().any(|origin| matches!(origin, FeedOrigin::Repo(_)) && includes_origin(origin));
        let limit = if rules.ticket_comments || forge_in_scope { room / 2 } else { room };
        let mut discovery_sources = sources.clone();
        if rotate {
            cycle_after(&mut discovery_sources, refresh.read_cursor.discovery.as_ref());
        }
        let mut reads = Vec::new();
        for origin in discovery_sources.iter().filter(|origin| includes_origin(origin)) {
            let FeedOrigin::Tracker(source) = origin else { continue };
            let tracker = config.desk(&source.desk).and_then(|desk| desk.tracker(&source.id));
            if tracker.is_none_or(|tracker| !rules.include_watched_tickets && !matches!(tracker, Tracker::Jira { .. }))
                || (!forced(origin) && discovered.get(source).is_some_and(|batch| now.saturating_sub(batch.at) < DISCOVERY_COOLDOWN))
            {
                continue;
            }
            match backend.trackers.for_summary(source) {
                Ok(provider) => reads.push((origin, source, provider, OnceLock::new())),
                Err(error) => {
                    discovery_errors.insert(origin.clone());
                    refresh.observe(origin.problem_key(), Some(feed::excerpt(&error.to_string())));
                }
            }
            if reads.len() == limit {
                break;
            }
        }
        if rotate && let Some((origin, _, _, _)) = reads.last() {
            refresh.read_cursor.discovery = Some((*origin).clone());
        }
        room -= reads.len();
        each_bounded(FEED_JOBS, &reads, |(_, _, provider, result)| {
            let _ = result.set(provider.recent_summary_tickets(rules, since));
        });
        for (origin, source, _, result) in reads {
            match result.into_inner().expect("all planned discovery jobs ran") {
                Ok(tickets) => {
                    let tickets = tickets.into_iter().take(RECENT_TICKET_LIMIT).collect();
                    discovered.insert(source.clone(), Discovered { at: now, tickets });
                    refresh.observe(origin.problem_key(), None);
                    refresh.fetched_at = Some(now);
                }
                Err(error) => {
                    discovery_errors.insert(origin.clone());
                    refresh.observe(origin.problem_key(), Some(feed::excerpt(&error.to_string())));
                }
            }
        }
    }
    let mut forge_room = room;
    if discovery_enabled {
        // Reserve a small Forge turn ahead of Jira's per-issue reads; only
        // actual jobs spend it, and the remaining room goes to comments.
        sources.sort_by_key(|origin| !matches!(origin, FeedOrigin::Repo(_)));
        let split = sources.partition_point(|origin| matches!(origin, FeedOrigin::Repo(_)));
        let (repos, trackers) = sources.split_at_mut(split);
        if rotate {
            cycle_after(repos, refresh.read_cursor.forge.as_ref());
            cycle_after(trackers, refresh.read_cursor.comments.as_ref());
        }
        if rules.ticket_comments {
            forge_room = forge_room.min(FEED_JOBS);
        }
    }
    let mut jobs = Vec::new();
    let mut ticket_sets = BTreeMap::new();
    let mut repo_sets = Vec::new();
    for origin in &sources {
        if !includes_origin(origin) {
            continue;
        }
        let forced = forced(origin);
        let previous_stamp = refresh.fingerprints.get(origin);
        let (desk, read, stamp) = match origin {
            FeedOrigin::Tracker(source) => {
                let Some(connection) = TicketConnection::from_source(config, source.clone()) else { continue };
                let additional = discovered.get(source).map_or(&[][..], |batch| batch.tickets.as_slice());
                let (projects, candidates) = ticket_scope(config, tickets, source, additional);
                let candidates = ticket_sets.entry(source).or_insert(candidates);
                if !rules.ticket_comments || (!rules.include_assigned_tickets && candidates.is_empty()) {
                    continue;
                }
                let provider = match backend.trackers.for_summary(source) {
                    Ok(provider) => provider,
                    Err(error) => {
                        refresh.observe(origin.problem_key(), Some(feed::excerpt(&error.to_string())));
                        continue;
                    }
                };
                match &connection.tracker {
                    Tracker::Jira { .. } => {
                        let mut issues = match previous_stamp {
                            Some(Fingerprint::Jira { tracker, issues }) if *tracker == connection.tracker => issues.clone(),
                            _ => BTreeMap::new(),
                        };
                        issues.retain(|key, _| candidates.contains_key(key));
                        let mut pending = Vec::new();
                        for &Candidate { ticket, at } in candidates.values() {
                            let Some(at) = at.filter(|at| *at >= since || forced) else { continue };
                            if !forced && issues.get(&ticket.key).is_some_and(|stamp| stamp.0 == ticket.updated && stamp.1 == ticket.comment_count) {
                                continue;
                            }
                            if ticket.comment_count == 0 && !forced {
                                issues.insert(ticket.key.clone(), TicketStamp::of(ticket));
                            } else if !forced && let Some(items) = cached_comments(snapshot, &connection, ticket, since) {
                                refresh.items.extend(items);
                                issues.insert(ticket.key.clone(), TicketStamp::of(ticket));
                            } else if room > 0 {
                                pending.push((std::cmp::Reverse(at), &ticket.key, ticket));
                            }
                        }
                        pending.sort_unstable_by_key(|&(at, key, _)| (at, key));
                        pending.truncate(room.min(RECENT_ISSUE_LIMIT));
                        // Keep the stamps of settled tickets even if this batch
                        // fails; only the attempted keys need a retry.
                        let tracker = connection.tracker;
                        for &(_, key, _) in &pending {
                            issues.remove(key);
                        }
                        if pending.is_empty() {
                            refresh.fingerprints.insert(origin.clone(), Fingerprint::Jira { tracker, issues });
                            continue;
                        }
                        refresh.fingerprints.insert(origin.clone(), Fingerprint::Jira { tracker: tracker.clone(), issues: issues.clone() });
                        room -= pending.len();
                        issues.extend(pending.iter().map(|&(_, key, ticket)| (key.clone(), TicketStamp::of(ticket))));
                        let scope = RecentTicketScope {
                            projects,
                            candidates: pending.into_iter().map(|(_, _, ticket)| ticket.clone()).collect(),
                            only_candidates: !rules.include_assigned_tickets,
                        };
                        (&*source.desk, Read::Tickets(provider, scope), Fingerprint::Jira { tracker, issues })
                    }
                    Tracker::Linear { .. } => {
                        let latest = candidates.values().filter_map(|candidate| candidate.at).max();
                        let watched = additional.iter().map(|ticket| ticket.key.clone()).collect();
                        let stamp = Fingerprint::Linear { tracker: connection.tracker, projects: projects.clone(), latest, watched };
                        if room == 0 || (!forced && previous_stamp == Some(&stamp)) {
                            continue;
                        }
                        room -= 1;
                        let scope = RecentTicketScope { projects, candidates: additional.to_vec(), only_candidates: !rules.include_assigned_tickets };
                        (&*source.desk, Read::Tickets(provider, scope), stamp)
                    }
                }
            }
            FeedOrigin::Repo(id) => {
                if !forge_enabled {
                    continue;
                }
                let Some(data) = snapshot.repos.iter().find(|data| data.id == *id) else { continue };
                let Some(desk) = repo_desk(config, id) else { continue };
                if let Some(problem) = &data.pr_error {
                    refresh.observe(origin.problem_key(), Some(feed::excerpt(problem)));
                    refresh.fingerprints.remove(origin);
                    continue;
                }
                repo_sets.push((desk, id.as_str(), data.prs.as_slice()));
                let (Some(forge), Some(forge_ref)) = (backend.forges.get(id), backend.forge_refs.get(id)) else { continue };
                let mut prs: Vec<_> =
                    data.prs.iter().map(|pr| PrStamp(pr.id, pr.updated_at, pr.merged_at, pr.comments, pr.approvals, pr.state, pr.build)).collect();
                prs.sort_unstable_by_key(|pr| pr.0);
                let stamp = Fingerprint::Repo { forge: forge_ref.clone(), prs };
                if data.prs.is_empty() || room == 0 || forge_room == 0 || (!forced && previous_stamp == Some(&stamp)) {
                    continue;
                }
                room -= 1;
                forge_room -= 1;
                (desk, Read::Repo(forge.as_ref(), &data.prs), stamp)
            }
        };
        if rotate {
            let last = match origin {
                FeedOrigin::Tracker(_) => &mut refresh.read_cursor.comments,
                FeedOrigin::Repo(_) => &mut refresh.read_cursor.forge,
            };
            *last = Some(origin.clone());
        }
        jobs.push(Job { origin: origin.clone(), desk, stamp, read, result: OnceLock::new() });
    }
    each_bounded(FEED_JOBS, &jobs, |job| job.run(since));
    for job in jobs {
        let key = job.origin.problem_key();
        match job.result.into_inner().expect("all planned Summary jobs ran") {
            Ok(items) => {
                refresh.items.extend(items.into_iter().filter(|item| rules.includes(&item.kind)));
                if !discovery_errors.contains(&job.origin) {
                    refresh.observe(key, None);
                }
                refresh.fingerprints.insert(job.origin, job.stamp);
                refresh.fetched_at = Some(now);
            }
            Err(error) => {
                // A forced attempt can fail even if the prior fingerprint
                // matched. Invalidate it so the next general refresh retries.
                if !matches!(job.stamp, Fingerprint::Jira { .. }) {
                    refresh.fingerprints.remove(&job.origin);
                }
                refresh.observe(key, Some(feed::excerpt(&error.to_string())));
            }
        }
    }
    let mut derived = Vec::new();
    if rules.ticket_status_changes {
        collect_ticket_statuses(&mut refresh, ticket_sets, since, &mut derived);
    }
    refresh.discovered = discovered;
    for (desk, repo, prs) in repo_sets {
        derived.extend(prs.iter().flat_map(|pr| feed::pr_updates(desk, repo, pr, since, &refresh.items)).filter(|item| rules.includes(&item.kind)));
    }
    let sorted = feed::merge_and_sort_since(refresh.items.into_iter().chain(derived), since, usize::MAX);
    // Keep what can appear in a Desk's persisted slice, including a shared Repo
    // even when its primary Desk already hit its cap.
    let keep: BTreeSet<_> = config
        .desks
        .iter()
        .flat_map(|desk| sorted.iter().filter(move |item| FeedOrigin::of(item).belongs_to(config, desk)).take(FEED_PER_DESK_CAP).map(|item| item.id.as_str()))
        .collect();
    refresh.items = sorted.iter().filter(|item| keep.contains(item.id.as_str())).cloned().collect();
    refresh
}
