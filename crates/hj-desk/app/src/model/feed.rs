//! Bounded Summary reads after Views and pull requests have settled.

use super::{Backend, Slack, Snapshot, TicketConnection, each_bounded};
use anyhow::Result;
use hj_desk_core::config::{Config, Desk, SummaryRules, Tracker};
use hj_desk_core::feed::{
    self, CategoryCap, FEED_PER_CATEGORY_CAP, FeedItem, FeedKind, FeedTarget, RECENT_TICKET_LIMIT, RecentTicketScope, SummaryIdentityLookup, TicketCommentEntry,
};
use hj_desk_core::forge::{BuildState, Forge, ForgeRef, PrState, PullRequest};
use hj_desk_core::ticket::{ReadOnlyTicketProvider, Status, Ticket, TicketKey, TicketProvider, TrackerSource};
use hj_desk_providers::{jira::RECENT_ISSUE_LIMIT, slack, time};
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
const SLACK_COOLDOWN: i64 = 60;
const SLACK_DESKS_PER_REFRESH: usize = 2;
const SLACK_ITEMS_PER_KIND: usize = 20;

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum FeedOrigin {
    Tracker(TrackerSource),
    Repo(String),
    Slack(String),
}

impl FeedOrigin {
    pub fn of(item: &FeedItem) -> Self {
        match &item.target {
            FeedTarget::Ticket { source, .. } => Self::Tracker(source.clone()),
            FeedTarget::PullRequest { repo, .. } => Self::Repo(repo.clone()),
            FeedTarget::Slack { .. } => Self::Slack(item.desk.clone()),
        }
    }

    fn problem_key(&self) -> String {
        let segment = |part: &str| part.replace('%', "%25").replace('/', "%2F");
        match self {
            Self::Tracker(source) => format!("tracker/{}/{}", segment(&source.desk), segment(&source.id)),
            Self::Repo(repo) => format!("repo/{}", segment(repo)),
            Self::Slack(desk) => format!("slack/{}", segment(desk)),
        }
    }

    pub fn belongs_to(&self, config: &Config, desk: &Desk) -> bool {
        match self {
            Self::Tracker(source) => source.desk == desk.name && desk.tracker(&source.id).is_some(),
            Self::Repo(id) => config.repo(id).is_some_and(|repo| repo.in_desk(desk)),
            Self::Slack(name) => *name == desk.name,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub(crate) enum FeedConnection {
    Tracker {
        tracker: Tracker,
    },
    Repo {
        path: PathBuf,
        configured: Option<ForgeRef>,
        resolved: Option<ForgeRef>,
    },
    /// Only a live connection, never accepted when restoring persisted history.
    Slack,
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
            FeedOrigin::Slack(desk) => (slack_enabled(&config.summary) && backend.slack.contains_key(desk)).then_some(Self::Slack),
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
    // Slack messages (including DMs) are only held in the live app. Never copy
    // their snippets, links, or source information into a Desk's disk Snapshot.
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
    let mut cap = CategoryCap::default();
    snapshot.feed.retain(|item| cap.admit(&item.target));
    if snapshot.feed_connections.is_empty() {
        snapshot.feed_fetched_at = None;
    }
}

/// Keep the union of each Desk's slice: a shared Repository can qualify
/// in one Desk even if it is over quota in another.
fn cap_desk_union(items: &mut Vec<FeedItem>, config: &Config) {
    let mut caps: Vec<_> = config.desks.iter().map(|desk| (desk, CategoryCap::default())).collect();
    items.retain(|item| {
        let origin = FeedOrigin::of(item);
        let mut keep = false;
        for (desk, cap) in &mut caps {
            keep |= origin.belongs_to(config, desk) && cap.admit(&item.target);
        }
        keep
    });
}

/// A cold Desk has not re-identified its inferred Forges. Their history
/// belongs only to the staged feed until connect can verify the remote.
pub(super) fn withhold_inferred(snapshot: &mut Snapshot, config: &Config) {
    snapshot.feed_connections.retain(|_, binding| !matches!(binding, FeedConnection::Repo { configured: None, .. } | FeedConnection::Slack));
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
    projects: Vec<String>,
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
    slack_attempted: BTreeMap<String, i64>,
    slack_dm_scans: BTreeMap<String, SlackDmScan>,
    slack_cursor: Option<String>,
}

impl FeedRefresh {
    /// A disk Snapshot starts with no fingerprints: it can display cached rows,
    /// but cannot assume that this connection has completed a provider read.
    pub fn from_snapshot(snapshot: &Snapshot, config: &Config) -> Self {
        Self::from_snapshots([snapshot], config, time::now())
    }

    pub fn from_snapshots<'a>(snapshots: impl IntoIterator<Item = &'a Snapshot>, config: &Config, now: i64) -> Self {
        let rules = &config.summary;
        let mut result = Self { rules: rules.clone(), ..Self::default() };
        for snapshot in snapshots {
            let mut cached = Self::cached_snapshot(snapshot);
            cached.update_rules(rules);
            result.merge_history(cached);
        }
        result.items = feed::merge_and_sort_since(result.items, rules.since(now), usize::MAX);
        cap_desk_union(&mut result.items, config);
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
                if *count >= FEED_PER_CATEGORY_CAP || !seen.insert(item.id.clone()) {
                    return false;
                }
                *count += 1;
                true
            });
            self.fingerprints.clear();
            self.read_cursor = ReadCursor::default();
            if self.rules.days() != rules.days()
                || self.rules.include_slack_mentions != rules.include_slack_mentions
                || self.rules.include_slack_dms != rules.include_slack_dms
            {
                self.slack_attempted.clear();
                self.slack_cursor = None;
                self.problems.retain(|key, _| !key.starts_with("slack/"));
            }
            if self.rules.include_assigned_tickets != rules.include_assigned_tickets
                || self.rules.include_watched_tickets != rules.include_watched_tickets
                || self.rules.extra_jql() != rules.extra_jql()
                || self.rules.days() != rules.days()
            {
                self.discovered.clear();
            }
            if !rules.include_slack_dms {
                self.slack_dm_scans.clear();
            }
            self.rules.clone_from(rules);
        }
    }

    /// Restore in-memory history after Backend resolves Repo origins.
    /// Validate each source before merging: shared Repo copies can have
    /// different origins if the last publication stopped partway through.
    pub fn restore_after_connect(config: &Config, backend: &Backend, history: impl IntoIterator<Item = Self>, now: i64) -> Self {
        let mut live = live_bindings(config, backend);
        // A reconnect may have replaced the Slack token with another account.
        live.retain(|_, binding| *binding != FeedConnection::Slack);
        let mut restored = Self { rules: config.summary.clone(), ..Self::default() };
        for mut cached in history {
            cached.verify(config, &live);
            cached.update_rules(&config.summary);
            restored.merge_history(cached);
        }
        restored.items = feed::merge_and_sort_since(restored.items, config.summary.since(now), usize::MAX);
        cap_desk_union(&mut restored.items, config);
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
        self.discovered.retain(|source, batch| {
            let scoped = config.summary.include_assigned_tickets || config.summary.include_watched_tickets;
            connected(source) && (!scoped || batch.projects == tracker_projects(config, source))
        });
        self.ticket_statuses.retain(|source, _| connected(source));
        let slack_connected = |desk: &String| self.bindings.contains_key(&FeedOrigin::Slack(desk.clone()).problem_key());
        self.slack_attempted.retain(|desk, _| slack_connected(desk));
        self.slack_dm_scans.retain(|desk, _| slack_connected(desk));
        if self.bindings.is_empty() {
            self.fetched_at = None;
        }
    }

    pub fn slack_problem(&self, desk: &str) -> Option<&str> {
        self.problems.get(&FeedOrigin::Slack(desk.to_owned()).problem_key()).map(String::as_str)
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

fn slack_enabled(rules: &SummaryRules) -> bool {
    rules.include_slack_mentions || rules.include_slack_dms
}

/// Live-only state: a cursor and its retained DM rows belong to one Desk
/// and an authenticated Slack identity, never to the next connection.
#[derive(Clone, Debug)]
struct SlackDmScan {
    user: String,
    workspace: String,
    next: slack::DmCursor,
    // Only channels with cached cards at the start of the sweep. Tracking these
    // candidates instead of every listed channel keeps the scan bounded.
    unlisted: BTreeSet<String>,
}

#[derive(Default)]
struct SlackRead {
    items: Vec<FeedItem>,
    note: Option<String>,
    scan: Option<SlackDmScan>,
    /// None invalidates all prior DMs; Some removes old cards from the named channels.
    replaced_dm_channels: Option<BTreeSet<String>>,
}

fn read_slack(reader: &Slack, desk: &str, rules: &SummaryRules, since: i64, previous: Option<&SlackDmScan>, previous_items: &[FeedItem]) -> SlackRead {
    if reader.is_bot() {
        return SlackRead { note: Some(slack::SummaryNote::UserTokenRequired.to_string()), ..SlackRead::default() };
    }
    let me = match reader.identity() {
        Ok(me) => me,
        Err(error) => return SlackRead { note: Some(error.to_string()), ..SlackRead::default() },
    };
    let mentions = rules.include_slack_mentions.then(|| reader.recent_mentions(&me, since, SLACK_ITEMS_PER_KIND));
    let mut read = SlackRead::default();
    let dms = rules.include_slack_dms.then(|| {
        let previous = previous.filter(|scan| scan.user == me.user_id && scan.workspace == me.url);
        let mut scan = previous.cloned().unwrap_or_else(|| SlackDmScan {
            user: me.user_id.clone(),
            workspace: me.url.clone(),
            next: slack::DmCursor::default(),
            unlisted: BTreeSet::new(),
        });
        if previous.is_some() {
            read.replaced_dm_channels = Some(BTreeSet::new());
            if scan.next.is_start() {
                scan.unlisted = previous_items
                    .iter()
                    .filter_map(|item| match &item.target {
                        FeedTarget::Slack { channel_id } if item.desk == desk && item.kind == FeedKind::SlackDm => Some(channel_id.clone()),
                        _ => None,
                    })
                    .collect();
            }
        }
        let batch = reader.recent_dms(&me, since, SLACK_ITEMS_PER_KIND, &scan.next).map(|page| {
            scan.next = page.next;
            if page.access_denied {
                read.replaced_dm_channels = None;
            } else if previous.is_some() {
                let mut replaced = page.replaced_channels;
                scan.unlisted.retain(|id| !page.listed_channels.contains(id));
                if page.list_complete {
                    replaced.append(&mut scan.unlisted);
                }
                read.replaced_dm_channels = Some(replaced);
            }
            // Both a completed sweep and a cursor reset start over next time.
            if scan.next.is_start() {
                scan.unlisted.clear();
            }
            page.batch
        });
        read.scan = Some(scan);
        batch
    });
    let mut items = BTreeMap::<_, FeedItem>::new();
    let mut notes = BTreeSet::new();
    // A mention in a DM can appear in both results. Retain one card, preferring
    // the DM result with its conversation title and resolved sender name.
    for (kind, batch) in [(FeedKind::SlackMention, mentions), (FeedKind::SlackDm, dms)] {
        let Some(batch) = batch else { continue };
        match batch {
            Ok(batch) => {
                notes.extend(batch.notes.into_iter().map(|note| note.to_string()));
                for message in batch.messages {
                    let id = format!("slack:{}:{}:{}", desk.replace('%', "%25").replace(':', "%3A"), message.channel_id, message.ts);
                    items.insert(
                        id.clone(),
                        FeedItem {
                            id,
                            at: message.at,
                            desk: desk.into(),
                            kind: kind.clone(),
                            target: FeedTarget::Slack { channel_id: message.channel_id },
                            author: feed::excerpt(&message.author),
                            title: feed::excerpt(&message.conversation),
                            excerpt: feed::excerpt(&message.text),
                            location: (!me.team.is_empty()).then(|| feed::excerpt(&me.team)),
                            url: message.url,
                        },
                    );
                }
            }
            Err(error) => {
                notes.insert(error.to_string());
            }
        }
    }
    read.items = items.into_values().collect();
    read.note = (!notes.is_empty()).then(|| notes.into_iter().collect::<Vec<_>>().join(" "));
    read
}

fn refresh_slack<'a>(refresh: &mut FeedRefresh, backend: &Backend, rules: &SummaryRules, now: i64, desks: impl Iterator<Item = (&'a str, bool)>) {
    let mut readers: Vec<_> = desks.filter_map(|(desk, forced)| Some((desk, forced, backend.slack.get(desk)?))).collect();
    if let Some(index) = refresh.slack_cursor.as_ref().and_then(|last| readers.iter().position(|(desk, _, _)| desk == last)) {
        let next = (index + 1) % readers.len();
        readers.rotate_left(next);
    }
    let jobs: Vec<_> = readers
        .into_iter()
        .filter(|(desk, forced, _)| *forced || refresh.slack_attempted.get(*desk).is_none_or(|at| now.saturating_sub(*at) >= SLACK_COOLDOWN))
        .take(SLACK_DESKS_PER_REFRESH)
        .map(|(desk, _, reader)| (desk, reader, OnceLock::new()))
        .collect();
    each_bounded(FEED_JOBS, &jobs, |(desk, reader, result)| {
        let _ = result.set(read_slack(reader, desk, rules, rules.since(now), refresh.slack_dm_scans.get(*desk), &refresh.items));
    });
    for (desk, _, result) in jobs {
        let SlackRead { mut items, note, scan, replaced_dm_channels } = result.into_inner().expect("all planned Slack reads ran");
        if let Some(scan) = scan {
            refresh.slack_dm_scans.insert(desk.into(), scan);
        } else {
            refresh.slack_dm_scans.remove(desk);
        }
        refresh.items.retain(|item| {
            if item.desk != desk {
                return true;
            }
            match (&item.target, &item.kind) {
                (FeedTarget::Slack { channel_id }, FeedKind::SlackDm) => replaced_dm_channels.as_ref().is_some_and(|channels| !channels.contains(channel_id)),
                (FeedTarget::Slack { .. }, _) => false,
                _ => true,
            }
        });
        let kept_dms: BTreeSet<_> = refresh.items.iter().filter(|item| item.desk == desk && item.kind == FeedKind::SlackDm).map(|item| &item.id).collect();
        items.retain(|item| item.kind != FeedKind::SlackMention || !kept_dms.contains(&item.id));
        if note.is_none() || !items.is_empty() {
            refresh.fetched_at = Some(now);
        }
        refresh.items.extend(items);
        refresh.observe(FeedOrigin::Slack(desk.into()).problem_key(), note);
        refresh.slack_attempted.insert(desk.into(), now);
        refresh.slack_cursor = Some(desk.into());
    }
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
            trackers.chain(repos).chain(std::iter::once(FeedOrigin::Slack(desk.name.clone())))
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

fn tracker_projects(config: &Config, source: &TrackerSource) -> Vec<String> {
    config
        .desk(&source.desk)
        .into_iter()
        .flat_map(|desk| &desk.projects)
        .filter(|project| project.tracker == source.id)
        .map(|project| project.key.clone())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}

fn ticket_scope<'a, T: Borrow<Ticket>>(
    config: &Config,
    tickets: &'a BTreeMap<TrackerSource, Vec<T>>,
    source: &TrackerSource,
    discovered: &'a [Ticket],
) -> (Vec<String>, TicketIndex<'a>) {
    let projects = tracker_projects(config, source);
    let in_projects = |ticket: &Ticket| projects.is_empty() || projects.binary_search_by(|project| project.as_str().cmp(ticket.key.project())).is_ok();
    let mut newest = TicketIndex::new();
    for (ticket, from_discovery) in config
        .summary
        .include_assigned_tickets
        .then(|| tickets.get(source))
        .flatten()
        .into_iter()
        .flatten()
        .map(Borrow::borrow)
        .filter(|ticket| in_projects(ticket))
        .map(|ticket| (ticket, false))
        // Discovery is already scoped per rule; only extra Jira JQL can match other Projects.
        .chain(discovered.iter().map(|ticket| (ticket, true)))
    {
        let candidate = Candidate { ticket, at: time::epoch_seconds(&ticket.updated) };
        // Tracker discovery is a fresh observation even when the timestamp ties.
        if newest
            .get(&ticket.key)
            .is_none_or(|old| candidate.at > old.at || (candidate.at == old.at && (from_discovery || ticket.comment_count >= old.ticket.comment_count)))
        {
            newest.insert(&ticket.key, candidate);
        }
    }
    (projects, newest)
}

enum Read<'a> {
    Tickets(ReadOnlyTicketProvider, RecentTicketScope),
    Repo(&'a dyn Forge, &'a [PullRequest], SummaryIdentityLookup),
}

struct Job<'a> {
    origin: FeedOrigin,
    desk: &'a str,
    stamp: Fingerprint,
    read: Read<'a>,
    result: OnceLock<Result<Vec<FeedItem>>>,
}

// Every live Summary read needs at least one slot for the activity itself.
fn plan_identity(cold: bool, room: usize) -> (SummaryIdentityLookup, usize) {
    if !cold {
        (SummaryIdentityLookup::CachedOnly, 0)
    } else if room > 1 {
        (SummaryIdentityLookup::reserved(), 1)
    } else {
        (SummaryIdentityLookup::cached_or_defer(), 0)
    }
}

impl Job<'_> {
    fn identity(&self) -> &SummaryIdentityLookup {
        match &self.read {
            Read::Tickets(_, scope) => &scope.identity_lookup,
            Read::Repo(_, _, identity) => identity,
        }
    }

    fn run(&self, since: i64) {
        let result = match (&self.read, &self.origin) {
            (Read::Tickets(provider, scope), FeedOrigin::Tracker(source)) => provider
                .recent_comments(scope, since, FEED_PER_CATEGORY_CAP)
                .map(|entries| entries.into_iter().take(FEED_PER_CATEGORY_CAP).map(|entry| FeedItem::ticket_comment(source, entry)).collect()),
            (Read::Repo(forge, prs, identity), FeedOrigin::Repo(repo)) => forge
                .recent_activity(prs, since, FEED_PER_CATEGORY_CAP, identity)
                .map(|entries| entries.into_iter().take(FEED_PER_CATEGORY_CAP).map(|entry| FeedItem::pr_activity(self.desk, repo, entry)).collect()),
            _ => unreachable!("read and origin are planned together"),
        };
        let _ = self.result.set(result);
    }
}

fn finish_jobs(jobs: Vec<Job<'_>>, refresh: &mut FeedRefresh, discovery_errors: &BTreeSet<FeedOrigin>, since: i64, now: i64) -> usize {
    each_bounded(FEED_JOBS, &jobs, |job| job.run(since));
    let mut unused = 0;
    for job in jobs {
        unused += usize::from(job.identity().unused_reservation());
        let deferred = job.identity().deferred();
        let key = job.origin.problem_key();
        match job.result.into_inner().expect("all planned Summary jobs ran") {
            Ok(items) => {
                refresh.items.extend(items.into_iter().filter(|item| refresh.rules.includes(&item.kind)));
                if !discovery_errors.contains(&job.origin) {
                    refresh.observe(key, None);
                }
                if !deferred {
                    refresh.fingerprints.insert(job.origin, job.stamp);
                } else if !matches!(job.stamp, Fingerprint::Jira { .. }) {
                    // Jira already left the attempted keys unsettled before dispatch.
                    refresh.fingerprints.remove(&job.origin);
                }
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
    unused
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

fn cached_comments<'a>(
    snapshot: &Snapshot,
    connection: &TicketConnection,
    ticket: &Ticket,
    since: i64,
    mut viewer: impl FnMut() -> Result<Option<&'a str>, ()>,
) -> Option<Vec<FeedItem>> {
    let cached = snapshot.ticket_details.iter().find(|entry| &entry.connection == connection && entry.detail.ticket.key == ticket.key)?;
    if TicketStamp::of(&cached.detail.ticket) != TicketStamp::of(ticket) {
        return None;
    }
    let mut comments = Vec::new();
    for comment in &cached.detail.comments {
        let Some(at) = time::epoch_seconds(&comment.created).filter(|at| *at >= since) else { continue };
        // A cold identity with no room defers this ticket without settling its stamp.
        if let Some(id) = comment.author_id.as_deref()
            && viewer().ok()? == Some(id)
        {
            continue;
        }
        comments.push((at, comment));
    }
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
    let discover_for_viewer = rules.include_assigned_tickets || rules.include_watched_tickets;
    let discovery_enabled = (rules.ticket_comments || rules.ticket_status_changes) && (discover_for_viewer || rules.extra_jql().is_some());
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
            if tracker.is_none_or(|tracker| !discover_for_viewer && !matches!(tracker, Tracker::Jira { .. }))
                || (!forced(origin) && discovered.get(source).is_some_and(|batch| now.saturating_sub(batch.at) < DISCOVERY_COOLDOWN))
            {
                continue;
            }
            match backend.trackers.for_summary(source) {
                Ok(provider) => {
                    let projects = if discover_for_viewer { tracker_projects(config, source) } else { Vec::new() };
                    reads.push((origin, source, provider, projects, OnceLock::new()));
                }
                Err(error) => {
                    discovery_errors.insert(origin.clone());
                    refresh.observe(origin.problem_key(), Some(feed::excerpt(&error.to_string())));
                }
            }
            if reads.len() == limit {
                break;
            }
        }
        if rotate && let Some((origin, _, _, _, _)) = reads.last() {
            refresh.read_cursor.discovery = Some((*origin).clone());
        }
        room -= reads.len();
        each_bounded(FEED_JOBS, &reads, |(_, _, provider, projects, result)| {
            let _ = result.set(provider.recent_summary_tickets(rules, projects, since));
        });
        for (origin, source, _, projects, result) in reads {
            match result.into_inner().expect("all planned discovery jobs ran") {
                Ok(tickets) => {
                    let tickets = tickets.into_iter().take(RECENT_TICKET_LIMIT).collect();
                    discovered.insert(source.clone(), Discovered { at: now, projects, tickets });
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
        if !includes_origin(origin) || matches!(origin, FeedOrigin::Slack(_)) {
            continue;
        }
        // Flush early only when a cold origin could be blocked by outstanding
        // reservations. Empty and unattributed pages return that capacity.
        if room <= 1 && jobs.iter().any(|job: &Job<'_>| job.identity().unused_reservation()) {
            room += finish_jobs(std::mem::take(&mut jobs), &mut refresh, &discovery_errors, since, now);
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
                        let viewer = std::cell::OnceCell::new();
                        for &Candidate { ticket, at } in candidates.values() {
                            let Some(at) = at.filter(|at| *at >= since || forced) else { continue };
                            if !forced && issues.get(&ticket.key).is_some_and(|stamp| stamp.0 == ticket.updated && stamp.1 == ticket.comment_count) {
                                continue;
                            }
                            if ticket.comment_count == 0 && !forced {
                                issues.insert(ticket.key.clone(), TicketStamp::of(ticket));
                            } else if !forced
                                && let Some(items) = cached_comments(snapshot, &connection, ticket, since, || {
                                    *viewer.get_or_init(|| {
                                        if let Some(id) = provider.cached_account_id() {
                                            return Ok(Some(id));
                                        }
                                        room = room.checked_sub(1).ok_or(())?;
                                        Ok(provider.account_id())
                                    })
                                })
                            {
                                refresh.items.extend(items);
                                issues.insert(ticket.key.clone(), TicketStamp::of(ticket));
                            } else if room > 0 {
                                pending.push((std::cmp::Reverse(at), &ticket.key, ticket));
                            }
                        }
                        pending.sort_unstable_by_key(|&(at, key, _)| (at, key));
                        // One lazy lookup can serve the entire batch; if a cached thread already
                        // tried it, don't charge or retry it in the live path for this refresh.
                        let (identity_lookup, identity_cost) = plan_identity(viewer.get().is_none() && provider.cached_account_id().is_none(), room);
                        pending.truncate(room.saturating_sub(identity_cost).min(RECENT_ISSUE_LIMIT));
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
                        room -= pending.len() + identity_cost;
                        issues.extend(pending.iter().map(|&(_, key, ticket)| (key.clone(), TicketStamp::of(ticket))));
                        let scope = RecentTicketScope {
                            projects,
                            candidates: pending.into_iter().map(|(_, _, ticket)| ticket.clone()).collect(),
                            only_candidates: !rules.include_assigned_tickets,
                            identity_lookup,
                        };
                        (&*source.desk, Read::Tickets(provider, scope), Fingerprint::Jira { tracker, issues })
                    }
                    Tracker::Linear { .. } => {
                        let latest = candidates.values().filter_map(|candidate| candidate.at).max();
                        let additional = additional.iter().filter(|ticket| candidates.contains_key(&ticket.key));
                        let watched = additional.clone().map(|ticket| ticket.key.clone()).collect();
                        let stamp = Fingerprint::Linear { tracker: connection.tracker, projects: projects.clone(), latest, watched };
                        if room == 0 || (!forced && previous_stamp == Some(&stamp)) {
                            continue;
                        }
                        room -= 1;
                        let scope = RecentTicketScope {
                            projects,
                            candidates: additional.cloned().collect(),
                            only_candidates: !rules.include_assigned_tickets,
                            identity_lookup: SummaryIdentityLookup::CachedOnly,
                        };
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
                let (identity, identity_cost) = plan_identity(rules.pr_comments && forge.cached_account_id().is_none(), room);
                room -= 1 + identity_cost;
                forge_room -= 1;
                (desk, Read::Repo(forge.as_ref(), &data.prs, identity), stamp)
            }
            FeedOrigin::Slack(_) => continue,
        };
        if rotate {
            let last = match origin {
                FeedOrigin::Tracker(_) => &mut refresh.read_cursor.comments,
                FeedOrigin::Repo(_) => &mut refresh.read_cursor.forge,
                FeedOrigin::Slack(_) => unreachable!("Slack has a separate read budget"),
            };
            *last = Some(origin.clone());
        }
        jobs.push(Job { origin: origin.clone(), desk, stamp, read, result: OnceLock::new() });
    }
    finish_jobs(jobs, &mut refresh, &discovery_errors, since, now);
    if slack_enabled(rules) {
        let desks = sources.iter().filter(|origin| includes_origin(origin)).filter_map(|origin| match origin {
            FeedOrigin::Slack(desk) => Some((desk.as_str(), forced(origin))),
            _ => None,
        });
        refresh_slack(&mut refresh, backend, rules, now, desks);
    }
    let mut derived = Vec::new();
    if rules.ticket_status_changes {
        collect_ticket_statuses(&mut refresh, ticket_sets, since, &mut derived);
    }
    refresh.discovered = discovered;
    for (desk, repo, prs) in repo_sets {
        derived.extend(prs.iter().flat_map(|pr| feed::pr_updates(desk, repo, pr, since, &refresh.items)).filter(|item| rules.includes(&item.kind)));
    }
    refresh.items = feed::merge_and_sort_since(refresh.items.into_iter().chain(derived), since, usize::MAX);
    cap_desk_union(&mut refresh.items, config);
    refresh
}
