//! Summary combines recent Tracker and Forge collaboration without read-side effects.

use crate::config::SummaryRules;
use crate::forge::{BuildState, PrState, PullRequest, ReviewState};
use crate::ticket::{Comment, StatusCategory, Ticket, TicketKey, TrackerSource};
use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::OnceLock;

#[cfg(test)]
mod tests;

pub const FEED_PER_CATEGORY_CAP: usize = 40;
pub const RECENT_TICKET_LIMIT: usize = FEED_PER_CATEGORY_CAP;
pub const FEED_PER_DESK_CAP: usize = FEED_PER_CATEGORY_CAP * 3;
pub const FEED_ALL_DESKS_CAP: usize = FEED_PER_DESK_CAP * 2;
pub const FEED_EXCERPT_MAX_BYTES: usize = 240;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FeedItem {
    pub id: String,
    pub at: i64,
    pub desk: String,
    pub kind: FeedKind,
    pub target: FeedTarget,
    #[serde(default)]
    pub author: String,
    pub title: String,
    #[serde(default)]
    pub excerpt: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub location: Option<String>,
    #[serde(default)]
    pub url: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum FeedKind {
    TicketComment,
    TicketStatus { status: String, category: StatusCategory },
    PrComment { inline: bool },
    PrReview { state: ReviewState },
    PrBuild { state: BuildState },
    PrState { state: PrState },
    SlackMention,
    SlackDm,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum FeedTarget {
    Ticket {
        key: TicketKey,
        source: TrackerSource,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        comment_id: Option<String>,
    },
    PullRequest {
        repo: String,
        pr_id: u64,
        #[serde(default)]
        source_branch: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        comment_id: Option<String>,
    },
    Slack {
        channel_id: String,
    },
}

/// One Desk's quotas. Admit items in display order, after filtering to the Desk.
#[derive(Default)]
pub struct CategoryCap([usize; 3]);

impl CategoryCap {
    pub fn admit(&mut self, target: &FeedTarget) -> bool {
        let count = &mut self.0[match target {
            FeedTarget::Ticket { .. } => 0,
            FeedTarget::PullRequest { .. } => 1,
            FeedTarget::Slack { .. } => 2,
        }];
        if *count == FEED_PER_CATEGORY_CAP {
            return false;
        }
        *count += 1;
        true
    }
}

/// How this Summary read may resolve an uncached provider identity.
#[derive(Debug, Default)]
pub enum SummaryIdentityLookup {
    #[default]
    CachedOnly,
    /// There is room to read activity, but not to resolve a cold identity.
    CachedOrDefer(OnceLock<()>),
    Reserved(OnceLock<()>),
}

impl SummaryIdentityLookup {
    pub fn reserved() -> Self {
        Self::Reserved(OnceLock::new())
    }

    pub fn cached_or_defer() -> Self {
        Self::CachedOrDefer(OnceLock::new())
    }

    /// Spend the reservation before doing I/O so failed lookups still count.
    pub fn resolve<'a>(&self, known: Option<&'a str>, lookup: impl FnOnce() -> Option<&'a str>) -> Result<Option<&'a str>, SummaryIdentityDeferred> {
        if known.is_some() {
            return Ok(known);
        }
        match self {
            Self::CachedOnly => Ok(None),
            Self::CachedOrDefer(deferred) => {
                deferred.get_or_init(|| ());
                Err(SummaryIdentityDeferred)
            }
            Self::Reserved(attempt) => Ok(if attempt.set(()).is_ok() { lookup() } else { None }),
        }
    }

    pub fn unused_reservation(&self) -> bool {
        matches!(self, Self::Reserved(attempt) if attempt.get().is_none())
    }

    pub fn deferred(&self) -> bool {
        matches!(self, Self::CachedOrDefer(deferred) if deferred.get().is_some())
    }
}

#[derive(Debug, Clone, Copy)]
pub struct SummaryIdentityDeferred;

#[derive(Debug, Default)]
pub struct RecentTicketScope {
    /// Project keys configured on the selected Tracker, for providers that can query by Project.
    pub projects: Vec<String>,
    /// Already-read Tickets, newest first. A provider can inspect them without making another search.
    pub candidates: Vec<Ticket>,
    /// Without Desk-view tickets, never broaden a provider's comment query past these candidate tickets.
    pub only_candidates: bool,
    pub identity_lookup: SummaryIdentityLookup,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TicketCommentEntry {
    pub key: TicketKey,
    pub ticket_title: String,
    pub ticket_url: String,
    pub comment: Comment,
    pub at: i64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PrActivity {
    pub id: String,
    pub pr_id: u64,
    pub pr_title: String,
    pub source_branch: String,
    pub url: String,
    pub author: String,
    pub at: i64,
    pub kind: PrActivityKind,
    pub excerpt: String,
    pub location: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PrActivityKind {
    Comment { comment_id: String, inline: bool },
    Review { state: ReviewState },
    Build { state: BuildState },
    State { state: PrState },
}

impl SummaryRules {
    pub fn since(&self, now: i64) -> i64 {
        now.saturating_sub(i64::from(self.days()) * 86_400)
    }

    pub fn includes(&self, kind: &FeedKind) -> bool {
        match kind {
            FeedKind::TicketComment => self.ticket_comments && self.has_ticket_sources(),
            FeedKind::TicketStatus { .. } => self.ticket_status_changes && self.has_ticket_sources(),
            FeedKind::PrComment { .. } => self.include_prs && self.pr_comments,
            FeedKind::PrReview { .. } => self.include_prs && self.pr_reviews,
            FeedKind::PrState { .. } => self.include_prs && self.pr_state_changes,
            FeedKind::PrBuild { state } => self.include_prs && self.pr_build_failures && *state == BuildState::Failed,
            FeedKind::SlackMention => self.include_slack_mentions,
            FeedKind::SlackDm => self.include_slack_dms,
        }
    }

    fn has_ticket_sources(&self) -> bool {
        self.include_assigned_tickets || self.include_watched_tickets || self.extra_jql().is_some()
    }
}

pub fn since(now: i64) -> i64 {
    SummaryRules::default().since(now)
}

fn id_part(text: &str) -> String {
    text.replace('%', "%25").replace(':', "%3A")
}

fn source_id(source: &TrackerSource) -> String {
    format!("{}:{}", id_part(&source.desk), id_part(&source.id))
}

fn public_url(url: &str) -> String {
    url.split_once('?').map_or(url, |(base, _)| base).to_owned()
}

impl FeedItem {
    pub fn ticket_comment(source: &TrackerSource, entry: TicketCommentEntry) -> Self {
        let TicketCommentEntry { key, ticket_title, ticket_url, comment, at } = entry;
        let id = format!("ticket-comment:{}:{key}:{}", source_id(source), id_part(&comment.id));
        Self {
            id,
            at,
            desk: source.desk.clone(),
            kind: FeedKind::TicketComment,
            target: FeedTarget::Ticket { key, source: source.clone(), comment_id: Some(comment.id) },
            author: comment.author,
            title: ticket_title,
            excerpt: excerpt(&comment.body.plain_text()),
            location: None,
            url: public_url(&ticket_url),
        }
    }

    pub fn pr_activity(desk: &str, repo: &str, entry: PrActivity) -> Self {
        let PrActivity { id: provider_id, pr_id, pr_title, source_branch, url, author, at, kind, excerpt: text, location } = entry;
        let tag = id_part(repo);
        let (id, kind, comment_id) = match kind {
            PrActivityKind::Comment { comment_id, inline } => {
                let dedup = if provider_id.is_empty() { &comment_id } else { &provider_id };
                (format!("pr-comment:{tag}:{pr_id}:{}", id_part(dedup)), FeedKind::PrComment { inline }, Some(comment_id))
            }
            PrActivityKind::Review { state } => {
                let actor = id_part(&author.trim().to_lowercase());
                (format!("pr-review:{tag}:{pr_id}:{actor}:{state:?}:{at}"), FeedKind::PrReview { state }, None)
            }
            PrActivityKind::Build { state } => (format!("pr-build:{tag}:{pr_id}:{state:?}"), FeedKind::PrBuild { state }, None),
            PrActivityKind::State { state } => (format!("pr-state:{tag}:{pr_id}:{state:?}:{at}"), FeedKind::PrState { state }, None),
        };
        Self {
            id,
            at,
            desk: desk.to_owned(),
            kind,
            target: FeedTarget::PullRequest { repo: repo.to_owned(), pr_id, source_branch, comment_id },
            author,
            title: pr_title,
            excerpt: excerpt(&text),
            location,
            url: public_url(&url),
        }
    }
}

const SUPPRESSION_SECONDS: u64 = 60;
const INFERRED_PR_STATE: &str = "pr-inferred-state:";
const INFERRED_TICKET_STATUS: &str = "ticket-status:";
const OBSERVED_TICKET_STATUS: &str = "ticket-transition:";

pub fn ticket_update(source: &TrackerSource, ticket: &Ticket, at: i64, since: i64, items: &[FeedItem]) -> Option<FeedItem> {
    let near_comment = |item: &FeedItem| {
        item.at.abs_diff(at) <= SUPPRESSION_SECONDS
            && matches!(&item.target, FeedTarget::Ticket { source: owner, key, comment_id: Some(_) } if owner == source && key == &ticket.key)
    };
    if items.iter().any(near_comment) {
        return None;
    }
    ticket_status(source, ticket, at, since, INFERRED_TICKET_STATUS)
}

/// Preserve a status change confirmed against a previous reading even when a
/// comment arrived at the same time. The ID retains that distinction on disk.
pub fn ticket_transition(source: &TrackerSource, ticket: &Ticket, at: i64, since: i64) -> Option<FeedItem> {
    ticket_status(source, ticket, at, since, OBSERVED_TICKET_STATUS)
}

fn ticket_status(source: &TrackerSource, ticket: &Ticket, at: i64, since: i64, prefix: &str) -> Option<FeedItem> {
    (at >= since).then(|| FeedItem {
        id: format!("{prefix}{}:{}:{}:{at}", source_id(source), ticket.key, id_part(&ticket.status.name)),
        at,
        desk: source.desk.clone(),
        kind: FeedKind::TicketStatus { status: ticket.status.name.clone(), category: ticket.status.category },
        target: FeedTarget::Ticket { key: ticket.key.clone(), source: source.clone(), comment_id: None },
        author: String::new(),
        title: ticket.title.clone(),
        excerpt: String::new(),
        location: None,
        url: public_url(&ticket.url),
    })
}

pub fn pr_updates(desk: &str, repo: &str, pr: &PullRequest, since: i64, items: &[FeedItem]) -> Vec<FeedItem> {
    let at = pr.merged_at.or(pr.updated_at);
    let near_activity = |at: i64| {
        items.iter().any(|item| {
            item.at.abs_diff(at) <= SUPPRESSION_SECONDS
                && !item.id.starts_with(INFERRED_PR_STATE)
                && matches!(item.kind, FeedKind::PrComment { .. } | FeedKind::PrReview { .. } | FeedKind::PrState { .. })
                && matches!(&item.target, FeedTarget::PullRequest { repo: owner, pr_id, .. } if owner == repo && *pr_id == pr.id)
        })
    };
    let make = |kind, at, author| {
        FeedItem::pr_activity(
            desk,
            repo,
            PrActivity {
                id: String::new(),
                pr_id: pr.id,
                pr_title: pr.title.clone(),
                source_branch: pr.source.clone(),
                url: pr.url.clone(),
                author,
                at,
                kind,
                excerpt: String::new(),
                location: None,
            },
        )
    };
    let mut out = Vec::new();
    if let Some(at) = at.filter(|at| *at >= since && !near_activity(*at)) {
        let mut inferred = make(PrActivityKind::State { state: pr.state }, at, pr.author.clone());
        inferred.id.replace_range(.."pr-state:".len(), INFERRED_PR_STATE);
        out.push(inferred);
    }
    if matches!(pr.state, PrState::Open | PrState::Draft) && pr.build == Some(BuildState::Failed) {
        // An unchanged failing PR with no known activity time still needs a card.
        out.push(make(PrActivityKind::Build { state: BuildState::Failed }, at.unwrap_or(since), String::new()));
    }
    out
}

pub fn order(a: &FeedItem, b: &FeedItem) -> Ordering {
    fn rank(kind: &FeedKind) -> u8 {
        match kind {
            FeedKind::PrBuild { state: BuildState::Failed } => 0,
            FeedKind::PrReview { state: ReviewState::ChangesRequested } => 1,
            FeedKind::TicketComment | FeedKind::PrComment { .. } | FeedKind::SlackMention | FeedKind::SlackDm => 2,
            FeedKind::PrReview { .. } => 3,
            FeedKind::PrState { .. } => 4,
            FeedKind::TicketStatus { .. } => 5,
            FeedKind::PrBuild { .. } => 6,
        }
    }
    b.at.cmp(&a.at).then_with(|| rank(&a.kind).cmp(&rank(&b.kind))).then_with(|| a.desk.cmp(&b.desk)).then_with(|| a.id.cmp(&b.id))
}

pub fn merge_and_sort(items: impl IntoIterator<Item = FeedItem>, now: i64, cap: usize) -> Vec<FeedItem> {
    merge_and_sort_since(items, since(now), cap)
}

pub fn merge_and_sort_since(items: impl IntoIterator<Item = FeedItem>, since: i64, cap: usize) -> Vec<FeedItem> {
    fn quality(item: &FeedItem) -> (i64, bool, bool) {
        (item.at, !item.excerpt.is_empty(), item.location.as_ref().is_some_and(|location| !location.is_empty()))
    }
    let mut unique = BTreeMap::new();
    for item in items.into_iter().filter(|item| item.at >= since) {
        match unique.entry(item.id.clone()) {
            std::collections::btree_map::Entry::Vacant(entry) => drop(entry.insert(item)),
            std::collections::btree_map::Entry::Occupied(mut entry) => {
                let old = entry.get();
                if quality(&item) > quality(old) || (quality(&item) == quality(old) && item.desk < old.desk) {
                    entry.insert(item);
                }
            }
        }
    }
    let mut items: Vec<_> = unique.into_values().collect();
    // A cached synthetic item can be superseded on a later successful read.
    // Index concrete activity by target and time rather than comparing pairs.
    let hidden: BTreeSet<_> = {
        let mut ticket_times = BTreeMap::<_, BTreeSet<_>>::new();
        let mut pr_times = BTreeMap::<_, BTreeSet<_>>::new();
        for item in &items {
            match &item.target {
                FeedTarget::Ticket { key, source, comment_id: Some(_) } => {
                    ticket_times.entry((source, key)).or_default().insert(item.at);
                }
                FeedTarget::PullRequest { repo, pr_id, .. }
                    if matches!(item.kind, FeedKind::PrComment { .. } | FeedKind::PrReview { .. } | FeedKind::PrState { .. })
                        && !item.id.starts_with(INFERRED_PR_STATE) =>
                {
                    pr_times.entry((repo, pr_id)).or_default().insert(item.at);
                }
                _ => {}
            }
        }
        items
            .iter()
            .filter(|item| {
                let times = match &item.target {
                    FeedTarget::Ticket { key, source, comment_id: None } if item.id.starts_with(INFERRED_TICKET_STATUS) => ticket_times.get(&(source, key)),
                    FeedTarget::PullRequest { repo, pr_id, .. } if item.id.starts_with(INFERRED_PR_STATE) => pr_times.get(&(repo, pr_id)),
                    _ => None,
                };
                let window = SUPPRESSION_SECONDS as i64;
                times.is_some_and(|times| times.range(item.at.saturating_sub(window)..=item.at.saturating_add(window)).next().is_some())
            })
            .map(|item| item.id.clone())
            .collect()
    };
    items.retain(|item| !hidden.contains(&item.id));
    items.sort_unstable_by(order);
    items.truncate(cap);
    items
}

/// Keep a compact preview; follow source URLs from their separate fields.
pub fn excerpt(raw: &str) -> String {
    let mut plain = String::new();
    for line in raw.lines().map(str::trim_start) {
        if line.starts_with("```") || line.starts_with("~~~") {
            continue;
        }
        let mut line = line.trim_start_matches(['>', ' ']);
        let heading = line.trim_start_matches('#');
        if heading.starts_with(char::is_whitespace) {
            line = heading.trim_start();
        }
        while !line.is_empty() {
            let image = line.starts_with("![");
            if let Some(label) = line
                .strip_prefix(if image { "![" } else { "[" })
                .and_then(|rest| rest.split_once("]("))
                .and_then(|(label, dest)| markdown_end(dest).map(|tail| (label, tail)))
            {
                let (label, tail) = label;
                if image {
                    plain.push_str("[Image");
                    if !label.is_empty() {
                        plain.push_str(": ");
                        plain.push_str(label);
                    }
                    plain.push(']');
                } else {
                    plain.push_str(label);
                }
                line = tail;
                continue;
            }
            let ch = line.chars().next().unwrap();
            if ch != '`' {
                plain.push(ch);
            }
            line = &line[ch.len_utf8()..];
        }
        plain.push(' ');
    }
    let normalized = plain
        .split_whitespace()
        .map(|token| {
            let prefixed = token
                .match_indices("://")
                .any(|(i, _)| token[..i].to_ascii_lowercase().ends_with("http") || token[..i].to_ascii_lowercase().ends_with("https"));
            if prefixed { token.split_once('?').map_or(token, |(base, _)| base) } else { token }
        })
        .collect::<Vec<_>>()
        .join(" ");
    if normalized.len() <= FEED_EXCERPT_MAX_BYTES {
        return normalized;
    }
    let end = normalized.floor_char_boundary(FEED_EXCERPT_MAX_BYTES - '…'.len_utf8());
    format!("{}…", normalized[..end].trim_end())
}

fn markdown_end(text: &str) -> Option<&str> {
    let mut depth = 0;
    for (ix, ch) in text.char_indices() {
        match ch {
            '(' => depth += 1,
            ')' if depth == 0 => return Some(&text[ix + 1..]),
            ')' => depth -= 1,
            _ => {}
        }
    }
    None
}
