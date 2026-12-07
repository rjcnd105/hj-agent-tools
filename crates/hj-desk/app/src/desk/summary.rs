//! Summary owns its own navigation, while the Snapshot owns persisted feed history.

mod rules;
#[cfg(test)]
mod tests;
mod view;

use super::HjDesk;
use crate::model::{
    self, Selection, SelectionKind, Snapshot,
    feed::{FeedOrigin, FeedRefresh, FeedRequest, ManualFeedScope},
};
use gpui_kit::{App, AppContext as _, Context, FocusHandle, KeyBinding, ListAlignment, ListState, Task, Window, px};
use hj_desk_core::{
    action::ViewOp,
    config::Config,
    feed::{CategoryCap, FEED_ALL_DESKS_CAP, FEED_PER_DESK_CAP, FeedItem, FeedKind, FeedTarget},
    forge::PrState,
    ticket::{TicketKey, TrackerSource},
};
use hj_desk_providers::time;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Duration;

pub(super) const DOCK_WIDTH: f32 = 1360.;
const DEFAULT_OPEN_WIDTH: f32 = 1440.;

gpui_kit::actions!(summary, [ToggleSummary, FocusSummary, SummaryPrev, SummaryNext, SummaryFirst, SummaryLast, SummaryVisit, SummaryEscape]);

pub(super) fn init(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("cmd-\\", ToggleSummary, Some("Desk")),
        KeyBinding::new("cmd-5", FocusSummary, Some("Desk")),
        KeyBinding::new("up", SummaryPrev, Some("DeskSummary")),
        KeyBinding::new("down", SummaryNext, Some("DeskSummary")),
        KeyBinding::new("cmd-up", SummaryFirst, Some("DeskSummary")),
        KeyBinding::new("cmd-down", SummaryLast, Some("DeskSummary")),
        KeyBinding::new("home", SummaryFirst, Some("DeskSummary")),
        KeyBinding::new("end", SummaryLast, Some("DeskSummary")),
        KeyBinding::new("enter", SummaryVisit, Some("DeskSummary")),
        KeyBinding::new("space", SummaryVisit, Some("DeskSummary")),
        KeyBinding::new("escape", SummaryEscape, Some("DeskSummary")),
    ]);
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Scope {
    #[default]
    All,
    This,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Kind {
    #[default]
    All,
    Tickets,
    Prs,
    Slack,
}

#[derive(Default)]
struct Requests {
    all: bool,
    touched: BTreeSet<FeedOrigin>,
}

impl Requests {
    fn is_empty(&self) -> bool {
        !self.all && self.touched.is_empty()
    }
}

pub(super) struct SummaryPane {
    open: Option<bool>,
    focus: FocusHandle,
    scope: Scope,
    kind: Kind,
    rows: Vec<usize>,
    scroll: ListState,
    cursor: Option<usize>,
    desk: Option<String>,
    feed: Arc<FeedRefresh>,
    seen_before: Option<i64>,
    seen_ids: BTreeSet<String>,
    queued: Requests,
    manual: Option<ManualFeedScope>,
    wait_for_other_views: bool,
    task: Option<Task<()>>,
    dismiss: Option<Task<()>>,
}

impl SummaryPane {
    pub(super) fn new(cx: &mut Context<HjDesk>) -> Self {
        Self {
            open: None,
            focus: cx.focus_handle().tab_stop(true),
            scope: Scope::All,
            kind: Kind::All,
            rows: Vec::new(),
            scroll: ListState::new(0, ListAlignment::Top, px(320.)),
            cursor: None,
            desk: None,
            feed: Arc::default(),
            seen_before: None,
            seen_ids: BTreeSet::new(),
            queued: Requests::default(),
            manual: None,
            wait_for_other_views: false,
            task: None,
            dismiss: None,
        }
    }
}

impl HjDesk {
    pub(super) fn summary_open(&self, window: &Window) -> bool {
        self.summary.open.unwrap_or(window.bounds().size.width >= px(DEFAULT_OPEN_WIDTH))
    }

    pub(super) fn summary_toggle(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.summary_open(window) {
            self.summary_close(window, cx);
        } else {
            self.summary_focus(window, cx);
        }
    }

    pub(super) fn summary_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.summary.open = Some(true);
        self.summary.focus.focus(window, cx);
        cx.notify();
    }

    fn summary_close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.summary.dismiss = None;
        self.summary.open = Some(false);
        if self.summary.focus.contains_focused(window, cx) || window.bounds().size.width < px(DOCK_WIDTH) {
            self.focus_detail_or_graph(window, cx);
        }
        cx.notify();
    }

    pub(super) fn summary_close_overlay(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.summary_open(window) || window.bounds().size.width >= px(DOCK_WIDTH) {
            return false;
        }
        self.summary_close(window, cx);
        true
    }

    fn summary_escape(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.summary_close_overlay(window, cx) {
            cx.propagate();
        }
    }

    pub(super) fn summary_cached(&mut self) {
        let Some(config) = self.presentation_config() else { return };
        let feed = FeedRefresh::from_snapshots(self.cached_desks.values().map(|cache| cache.data.as_ref()), config, time::now());
        self.summary_replace(feed, true);
    }

    pub(super) fn summary_connected_snapshot(&mut self, snapshot: &Snapshot, cold: bool) {
        let Some(config) = self.presentation_config() else { return };
        let feed = FeedRefresh::from_snapshot(snapshot, config);
        if cold {
            self.summary.seen_before = self.summary.seen_before.max(feed.items.first().map(|item| item.at));
        }
        self.summary.wait_for_other_views = false;
        self.summary_replace(feed, true);
        self.summary_request_all();
    }

    fn summary_replace(&mut self, feed: FeedRefresh, config_installed: bool) {
        if self.summary.seen_before.is_none() {
            self.summary.seen_before = feed.items.first().map(|item| item.at);
        }
        if !self.summary.seen_ids.is_empty() {
            let ids: BTreeSet<_> = feed.items.iter().map(|item| &item.id).collect();
            self.summary.seen_ids.retain(|id| ids.contains(id));
        }
        let same_rows = self.summary.feed.items.iter().map(|item| (&item.id, &item.target)).eq(feed.items.iter().map(|item| (&item.id, &item.target)));
        self.summary.feed = Arc::new(feed);
        if !same_rows {
            self.summary_rebuild();
        } else if config_installed && self.summary.scope == Scope::This {
            // The same global rows can gain or lose membership in this Desk.
            // Keep the list position if the visible projection did not change.
            let rows = self.summary_rows();
            if rows != self.summary.rows {
                self.summary_install_rows(rows);
            }
        }
    }

    pub(super) fn summary_sync_desk(&mut self) {
        if self.summary.desk.as_deref() != self.desk().map(|desk| desk.name.as_str()) {
            self.summary.desk = self.desk().map(|desk| desk.name.clone());
            if self.summary.scope == Scope::This {
                self.summary_rebuild();
            }
        }
    }

    fn summary_rebuild(&mut self) {
        self.summary_install_rows(self.summary_rows());
    }

    fn summary_rows(&self) -> Vec<usize> {
        let cap = match self.summary.scope {
            Scope::All => FEED_ALL_DESKS_CAP,
            Scope::This => FEED_PER_DESK_CAP,
        };
        let config = self.presentation_config();
        let since = config.map(|config| config.summary.since(time::now()));
        let mut category_cap = CategoryCap::default();
        let in_scope = |item: &FeedItem| {
            self.summary.scope == Scope::All
                || self.desk().zip(self.presentation_config()).is_some_and(|(desk, config)| FeedOrigin::of(item).belongs_to(config, desk))
        };
        self.summary
            .feed
            .items
            .iter()
            .enumerate()
            .filter(|(_, item)| {
                in_scope(item)
                    && since.is_none_or(|since| item.at >= since)
                    && config.is_none_or(|config| config.summary.includes(&item.kind))
                    && match self.summary.kind {
                        Kind::All => true,
                        Kind::Tickets => matches!(item.target, FeedTarget::Ticket { .. }),
                        Kind::Prs => matches!(item.target, FeedTarget::PullRequest { .. }),
                        Kind::Slack => matches!(item.target, FeedTarget::Slack { .. }),
                    }
            })
            .filter(|(_, item)| self.summary.scope == Scope::All || category_cap.admit(&item.target))
            .take(cap)
            .map(|(ix, _)| ix)
            .collect()
    }

    fn summary_install_rows(&mut self, rows: Vec<usize>) {
        self.summary.rows = rows;
        self.summary.cursor = None;
        // Estimate unmeasured items so End and off-screen cursor moves can
        // reveal their target before the variable-height list lays them out.
        self.summary.scroll.reset_with_uniform_height(self.summary.rows.len(), px(83.));
    }

    fn summary_set_scope(&mut self, scope: Scope, cx: &mut Context<Self>) {
        self.summary.scope = scope;
        self.summary_rebuild();
        cx.notify();
    }

    fn summary_set_kind(&mut self, kind: Kind, cx: &mut Context<Self>) {
        self.summary.kind = kind;
        self.summary_rebuild();
        cx.notify();
    }

    fn summary_reset(&mut self, cx: &mut Context<Self>) {
        self.summary.kind = Kind::All;
        self.summary_set_scope(Scope::All, cx);
    }

    fn summary_connected(&self) -> bool {
        let Some(config) = self.presentation_config() else { return false };
        config.desks.iter().any(|desk| {
            (self.summary.scope == Scope::All || self.summary.desk.as_deref() == Some(desk.name.as_str()))
                && (!desk.trackers.is_empty()
                    || self.session.as_ref().is_some_and(|session| session.backend.slack.contains_key(&desk.name))
                    || config.repos.iter().any(|repo| {
                        repo.in_desk(desk)
                            && (repo.forge.is_some() || self.session.as_ref().is_some_and(|session| session.backend.forge_refs.contains_key(&repo.id)))
                    }))
        })
    }

    fn summary_loading(&self) -> bool {
        self.session.is_none() && self.config_problem.is_none() || self.summary_connected() && (!self.summary.queued.is_empty() || self.summary_busy())
    }

    fn summary_stale(&self) -> bool {
        if self.summary.scope == Scope::All {
            !self.summary.feed.problems.is_empty()
        } else {
            self.desk().zip(self.presentation_config()).is_some_and(|(desk, config)| self.summary.feed.has_problem_in(config, desk))
        }
    }

    fn summary_slack_note(&self) -> Option<&str> {
        match self.summary.scope {
            Scope::All => self.presentation_config()?.desks.iter().find_map(|desk| self.summary.feed.slack_problem(&desk.name)),
            Scope::This => self.summary.feed.slack_problem(&self.desk()?.name),
        }
    }

    fn summary_item_unseen(&self, item: &FeedItem) -> bool {
        self.summary.seen_before.is_some_and(|at| item.at > at) && !self.summary.seen_ids.contains(&item.id)
    }

    fn summary_unseen_count(&self) -> usize {
        self.summary.feed.items.iter().take(FEED_ALL_DESKS_CAP).filter(|item| self.summary_item_unseen(item)).count()
    }

    fn summary_item_active(&self, item: &FeedItem) -> bool {
        match (&self.ui.selected, &item.target) {
            (Some(selection), FeedTarget::Ticket { key, source, comment_id }) => {
                selection.ticket_ref() == Some((key, Some(source))) && comment_id.as_deref() == self.detail.summary_active_comment()
            }
            (Some(Selection::InRepo { repo, kind: SelectionKind::PullRequest, name }), FeedTarget::PullRequest { repo: target, pr_id, comment_id, .. }) => {
                repo == target && name.parse::<u64>() == Ok(*pr_id) && comment_id.as_deref() == self.detail.summary_active_comment()
            }
            _ => false,
        }
    }

    fn summary_step(&mut self, delta: isize, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(last) = self.summary.rows.len().checked_sub(1) {
            let ix = self.summary.cursor.map_or(if delta > 0 { 0 } else { last }, |ix| ix.saturating_add_signed(delta).min(last));
            self.summary_select(ix, cx);
        }
    }

    fn summary_edge(&mut self, last: bool, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(end) = self.summary.rows.len().checked_sub(1) {
            self.summary_select(if last { end } else { 0 }, cx);
        }
    }

    fn summary_select(&mut self, ix: usize, cx: &mut Context<Self>) {
        self.summary.cursor = Some(ix);
        self.summary.scroll.scroll_to_reveal_item(ix);
        cx.notify();
    }

    fn summary_visit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.summary_jump(self.summary.cursor.unwrap_or(0), false, window, cx);
    }

    fn summary_url(&self, ix: usize) -> Option<&str> {
        let ix = *self.summary.rows.get(ix)?;
        let url = self.summary.feed.items.get(ix)?.url.as_str();
        (!url.is_empty()).then_some(url)
    }

    fn summary_jump(&mut self, ix: usize, browser: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.summary_navigate(ix, browser, false, window, cx);
    }

    fn summary_click(&mut self, ix: usize, double: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.summary.focus.focus(window, cx);
        self.summary_navigate(ix, double, !double, window, cx);
    }

    fn summary_navigate(&mut self, ix: usize, browser: bool, pointer_single: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(item) = self.summary.rows.get(ix).and_then(|&ix| self.summary.feed.items.get(ix)).cloned() else { return };
        self.summary_select(ix, cx);
        self.summary.seen_ids.insert(item.id.clone());
        let slack = matches!(item.target, FeedTarget::Slack { .. });
        if (browser || slack) && !item.url.is_empty() {
            cx.open_url(&item.url);
        }
        self.jump_to_feed_item(item, window, cx);
        if window.bounds().size.width < px(DOCK_WIDTH) {
            if pointer_single && !slack {
                // Leave the native hit target mounted long enough for a second click.
                self.summary.dismiss = Some(cx.spawn_in(window, async move |weak, cx| {
                    cx.background_executor().timer(Duration::from_millis(500)).await;
                    let _ = weak.update_in(cx, |desk, window, cx| desk.summary_close(window, cx));
                }));
            } else {
                self.summary_close(window, cx);
            }
        }
    }

    fn jump_to_feed_item(&mut self, item: FeedItem, window: &mut Window, cx: &mut Context<Self>) {
        match item.target {
            FeedTarget::Ticket { key, source, comment_id } => {
                if self.show_ticket_detail(key, Some(source), window, cx) {
                    if let Some(id) = comment_id {
                        self.reveal_detail_comment(id);
                    } else {
                        self.detail.clear_comment_target();
                    }
                }
            }
            FeedTarget::PullRequest { repo, pr_id, source_branch, comment_id } => {
                if self.show_pr_detail(repo.clone(), pr_id, window, cx) {
                    if let Some(id) = comment_id {
                        let inline = matches!(item.kind, FeedKind::PrComment { inline: true });
                        self.reveal_detail_pr_comment(id, inline, window, cx);
                    } else {
                        self.detail.clear_comment_target();
                    }
                } else if self.desk().is_some_and(|desk| desk.repos.contains(&repo)) {
                    let data = self.snapshot.repos.iter().find(|data| data.id == repo);
                    if !source_branch.is_empty() && data.is_some_and(|data| data.branches.iter().any(|branch| branch.name == source_branch)) {
                        self.apply_view(&repo, ViewOp::Reveal(source_branch), window, cx);
                    } else {
                        self.menus.message = Some(super::menus::Status::Note(format!("Pull request #{pr_id} is no longer in the Snapshot").into()));
                    }
                }
            }
            FeedTarget::Slack { .. } => {}
        }
        cx.notify();
    }

    pub(super) fn show_ticket_detail(&mut self, key: TicketKey, source: Option<TrackerSource>, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let selection = if let Some(source) = source {
            self.switch_desk(&source.desk, window, cx);
            if self.desk().is_none_or(|desk| desk.name != source.desk || desk.tracker(&source.id).is_none()) {
                return false;
            }
            self.summary_show_ticket_view(&key, &source, cx);
            Selection::TicketRow { key, source }
        } else {
            Selection::Ticket(key)
        };
        self.ui.selected = Some(selection);
        self.work.clear_selection();
        self.rebuild_toolbar();
        self.summary_reveal_ticket();
        self.reload_detail(window, cx);
        cx.notify();
        true
    }

    pub(super) fn show_pr_detail(&mut self, repo: String, id: u64, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.desk().is_none_or(|desk| !desk.repos.contains(&repo)) {
            let target =
                self.presentation_config().and_then(|config| config.desks.iter().find(|desk| desk.repos.contains(&repo))).map(|desk| desk.name.clone());
            let Some(target) = target else { return false };
            self.switch_desk(&target, window, cx);
        }
        let Some(pr) = self.snapshot.pull_request(&repo, id) else { return false };
        if matches!(pr.state, PrState::Merged | PrState::Declined) {
            self.ui.pr_closed_expanded = true;
        }
        self.ui.selected = Some(Selection::pull_request(repo, id));
        self.work.clear_selection();
        self.rebuild_pull_requests();
        self.rebuild_toolbar();
        self.summary_reveal_pr();
        self.ensure_detail(window, cx);
        cx.notify();
        true
    }

    pub(super) fn summary_request_all(&mut self) {
        self.summary.queued.all = true;
    }

    pub(super) fn summary_request_origin(&mut self, origin: FeedOrigin) {
        self.summary.queued.touched.insert(origin);
    }

    fn summary_busy(&self) -> bool {
        self.summary.task.is_some() || self.summary.manual.is_some()
    }

    fn summary_refresh_now(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.session.is_none() || !self.summary_connected() || self.summary_busy() {
            return;
        }
        let Some(desk) = self.desk() else { return };
        self.summary.manual = Some(match self.summary.scope {
            Scope::All => ManualFeedScope::All,
            Scope::This => ManualFeedScope::Desk(desk.name.clone()),
        });
        self.pump_summary(window, cx);
    }

    pub(super) fn apply_summary_settings(&mut self, config: &Arc<Config>, window: &Window, cx: &mut Context<Self>) -> bool {
        let Some(session) = &mut self.session else { return false };
        if self.pending_config.is_some() || self.backend_revision != self.session_revision || session.config.summary == config.summary {
            return false;
        }
        let mut summary_only = (*session.config).clone();
        summary_only.summary.clone_from(&config.summary);
        if summary_only != **config {
            return false;
        }
        session.config = config.clone();
        self.config_revision += 1;
        self.config_problem = None;
        Arc::make_mut(&mut self.summary.feed).update_rules(&config.summary);
        self.summary_rebuild();
        if self.desk().is_some() {
            self.summary.manual = Some(ManualFeedScope::All);
            self.pump_summary(window, cx);
        }
        cx.notify();
        true
    }

    pub(super) fn pump_summary(&mut self, window: &Window, cx: &mut Context<Self>) {
        let Some(session) = self.session.clone() else { return };
        if self.summary.task.is_some() {
            return;
        }
        let Some(active_desk) = self.desk().map(|desk| desk.name.clone()) else { return };
        let manual = self.summary.manual.take();
        let request = if manual.is_some() {
            Requests::default()
        } else {
            if self.summary.queued.is_empty() || self.refresh_queue.running() || self.summary_views_busy(self.summary.wait_for_other_views) {
                return;
            }
            let request = std::mem::take(&mut self.summary.queued);
            self.summary.wait_for_other_views = request.all && self.summary_views_busy(true);
            if self.summary.wait_for_other_views {
                // Paint active Desk updates first, then coalesce other settled Views.
                self.summary_request_all();
            }
            request
        };
        let views = self.summary_views();
        let snapshot = self.snapshot.clone();
        let previous = self.summary.feed.clone();
        let backend = session.backend.clone();
        let rules = session.config.summary.clone();
        self.summary.task = Some(cx.spawn_in(window, async move |weak, cx| {
            let result = cx
                .background_spawn(async move {
                    let mut tickets = BTreeMap::<_, Vec<_>>::new();
                    for (source, view) in &views {
                        tickets.entry(source.clone()).or_default().extend(&view.tickets);
                    }
                    model::feed::load_feed_coalesced(
                        &session.config,
                        &session.backend,
                        FeedRequest { active_desk: &active_desk, tickets: &tickets, snapshot: &snapshot, previous: &previous, only: None, now: time::now() },
                        request.all,
                        &request.touched,
                        manual.as_ref(),
                    )
                })
                .await;
            let _ = weak.update_in(cx, |desk, window, cx| {
                desk.summary.task = None;
                if desk.session.as_ref().is_some_and(|session| Arc::ptr_eq(&session.backend, &backend) && session.config.summary == rules) {
                    if result.changes_snapshot(&desk.snapshot) {
                        let dirty = result.dirty_desks(&desk.snapshot, desk.presentation_config().expect("the feed still has a live session"));
                        result.apply(Arc::make_mut(&mut desk.snapshot));
                        desk.schedule_snapshot_cache(dirty, cx);
                    }
                    desk.summary_replace(result, false);
                }
                desk.pump_summary(window, cx);
                cx.notify();
            });
        }));
        cx.notify();
    }
}
