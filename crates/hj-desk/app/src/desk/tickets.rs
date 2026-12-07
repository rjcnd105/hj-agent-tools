use super::{
    BULK_BAR_H, CHIP_H, ConnectionFocus, DeskButtonLabel, HjDesk, PANE_HEADER_H, PANE_SUBBAR_H, ROW_FONT, ROW_META_FONT, UI_FONT, chosen_desk, compact_tag,
    desk_tab, repo_mark, repo_mark_dot, tabular_numbers,
};
use crate::model::{Backend, Selection, Snapshot, TicketView, feed::FeedOrigin};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, IconName, Selectable as _, Sizable as _, StyledExt as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    list::ListItem,
    menu::{ContextMenuExt as _, DropdownMenu as _, PopupMenu},
    scroll::Scrollbar,
    tab::TabBar,
    tag::Tag,
    tooltip::Tooltip,
    v_flex,
};
use gpui_kit::{
    Anchor, AnyElement, App, AppContext as _, AssetSource as _, ClipboardItem, Context, ElementId, FocusHandle, InteractiveElement as _, IntoElement,
    KeyBinding, Modifiers, ParentElement as _, Pixels, Point, Role, ScrollStrategy, SharedString, StatefulInteractiveElement as _, Styled as _, Task,
    TestSupportExt as _, UniformListScrollHandle, WeakEntity, Window, div, point, prelude::FluentBuilder as _, px, relative, rems, uniform_list,
};
use hj_desk_core::action::Target;
use hj_desk_core::config::{Config, Desk, Tracker, View};
use hj_desk_core::forge::{BuildState, PrState, PullRequest, ReviewState};
use hj_desk_core::herdr::Terminal;
use hj_desk_core::ticket::{GroupBy, Status, StatusCategory, Ticket, TicketKey, TrackerSource, Transition, group};
use hj_desk_core::workitem::WorkItem;
use hj_desk_providers::{JIRA_API_TOKEN, Token};
use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::io::Write as _;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{Arc, Weak};
use std::time::Instant;

gpui_kit::assets::icon_assets!(TicketIcons, [MessageCircle, RefreshCw]);

thread_local! {
    static COMMENT_ICON: Icon = {
        let icon = gpui_kit::assets::IconName::MessageCircle;
        let svg = TicketIcons.load(icon.path().as_ref()).expect("embedded ticket icon").expect("MessageCircle is listed in TicketIcons");
        Icon::new(icon).data(&svg).xsmall()
    };
    static REFRESH_ICON: Icon = {
        let icon = gpui_kit::assets::IconName::RefreshCw;
        let svg = TicketIcons.load(icon.path().as_ref()).expect("embedded ticket icon").expect("RefreshCw is listed in TicketIcons");
        Icon::new(icon).data(&svg).size(px(14.))
    };
}

// Groups and tickets share the uniform list's item pitch.
const ROW_HEIGHT: f32 = 24.;
pub(super) const GROUPS: [(GroupBy, &str, &str); 5] = [
    (GroupBy::Status, "status", "Status"),
    (GroupBy::Sprint, "sprint", "Sprint"),
    (GroupBy::Project, "project", "Project"),
    (GroupBy::Assignee, "assignee", "Assignee"),
    (GroupBy::None, "none", "None"),
];

gpui_kit::actions!(desk_tickets, [Previous, Next, ExtendPrevious, ExtendNext, First, Last, Toggle, Open]);

pub(super) fn init(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("up", Previous, Some("DeskTickets")),
        KeyBinding::new("down", Next, Some("DeskTickets")),
        KeyBinding::new("shift-up", ExtendPrevious, Some("DeskTickets")),
        KeyBinding::new("shift-down", ExtendNext, Some("DeskTickets")),
        KeyBinding::new("home", First, Some("DeskTickets")),
        KeyBinding::new("end", Last, Some("DeskTickets")),
        KeyBinding::new("cmd-up", First, Some("DeskTickets")),
        KeyBinding::new("cmd-down", Last, Some("DeskTickets")),
        KeyBinding::new("space", Toggle, Some("DeskTickets")),
        KeyBinding::new("enter", Open, Some("DeskTickets")),
    ]);
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum AgentState {
    Live,
    Idle,
    Done,
    Working,
    Blocked,
}

impl AgentState {
    pub(super) fn most_urgent<'a>(agents: impl IntoIterator<Item = &'a Terminal>) -> Option<Self> {
        agents
            .into_iter()
            .map(|agent| match agent.status.as_deref() {
                Some("blocked") => Self::Blocked,
                Some("working") => Self::Working,
                Some("done") => Self::Done,
                Some("idle") => Self::Idle,
                _ => Self::Live,
            })
            .max()
    }

    pub(super) fn indicator(self, id: &'static str, size: Option<gpui_kit::Rems>) -> impl IntoElement {
        let (tag, icon, label) = match self {
            Self::Live => (Tag::secondary().outline(), IconName::Bot, "Agent live"),
            Self::Idle => (Tag::secondary(), IconName::Pause, "Agent idle"),
            Self::Done => (Tag::success(), IconName::CircleCheck, "Agent done"),
            Self::Working => (Tag::info(), IconName::Play, "Agent working"),
            Self::Blocked => (Tag::warning(), IconName::TriangleAlert, "Agent blocked"),
        };
        div()
            .id(id)
            .test_support()
            .flex_none()
            .role(Role::Image)
            .aria_label(label)
            .tooltip(move |window, cx| Tooltip::new(label).build(window, cx))
            .child(compact_tag(tag).px_0p5().when_some(size, |tag, size| tag.w(size).px_0().justify_center()).child(Icon::new(icon).xsmall()))
    }
}

#[derive(Clone, Copy)]
enum PrSignal {
    Closed,
    Draft,
    Approved,
    Merged,
    Open,
    ChangesRequested,
    Failed,
}

impl PrSignal {
    fn of(pr: &PullRequest) -> Self {
        let reviewed = |state| pr.reviewers.iter().any(|reviewer| reviewer.state == Some(state));
        match pr.state {
            PrState::Declined => Self::Closed,
            PrState::Merged => Self::Merged,
            _ if reviewed(ReviewState::ChangesRequested) => Self::ChangesRequested,
            _ if pr.build == Some(BuildState::Failed) => Self::Failed,
            PrState::Draft => Self::Draft,
            PrState::Open if pr.approvals > 0 || reviewed(ReviewState::Approved) => Self::Approved,
            PrState::Open => Self::Open,
        }
    }

    fn urgency(self) -> u8 {
        match self {
            Self::Closed => 0,
            Self::Draft => 1,
            Self::Approved | Self::Merged => 2,
            Self::Open => 3,
            Self::ChangesRequested | Self::Failed => 4,
        }
    }

    fn presentation(self) -> (Tag, &'static str) {
        match self {
            Self::Closed => (Tag::secondary(), "Closed"),
            Self::Draft => (Tag::secondary().outline(), "Draft"),
            Self::Approved => (Tag::success(), "Approved"),
            Self::Merged => (Tag::success(), "Merged"),
            Self::Open => (Tag::info(), "Open"),
            Self::ChangesRequested => (Tag::danger(), "Changes requested"),
            Self::Failed => (Tag::danger(), "Failed"),
        }
    }
}

pub(super) struct LinkedPr {
    id: u64,
    signal: PrSignal,
    lines: Vec<SharedString>,
}

impl LinkedPr {
    pub(super) fn new<'a>(prs: impl IntoIterator<Item = (&'a str, &'a PullRequest)>) -> Option<Self> {
        let mut lines = Vec::new();
        let mut most_urgent = None::<(u64, PrSignal)>;
        for (repo, pr) in prs {
            let signal = PrSignal::of(pr);
            if most_urgent.is_none_or(|(_, current)| signal.urgency() > current.urgency()) {
                most_urgent = Some((pr.id, signal));
            }
            let (_, state) = signal.presentation();
            lines.push(format!("{repo}: #{} {} · {state}", pr.id, pr.title).into());
        }
        let (id, signal) = most_urgent?;
        Some(Self { id, signal, lines })
    }

    pub(super) fn chip(&self, id: &'static str) -> impl IntoElement {
        let (tag, state) = self.signal.presentation();
        let count = self.lines.len();
        let text = if count > 1 { format!("#{} +{}", self.id, count - 1) } else { format!("#{}", self.id) };
        let label = format!("{text}, {state}\n{}", joined_lines(&self.lines));
        let lines = self.lines.clone();
        div()
            .id(id)
            .test_support()
            .role(Role::Label)
            .aria_label(label)
            .flex_none()
            .tooltip(move |window, cx| linked_tooltip(&lines, window, cx))
            .child(compact_tag(tag).child(text))
    }
}

fn joined_lines(lines: &[SharedString]) -> String {
    lines.iter().map(SharedString::as_ref).collect::<Vec<&str>>().join("\n")
}

fn linked_tooltip(lines: &[SharedString], window: &mut Window, cx: &mut App) -> gpui_kit::AnyView {
    let lines = lines.to_vec();
    Tooltip::element(move |_, _| {
        v_flex().max_w(px(320.)).children(lines.iter().enumerate().map(|(index, line)| {
            div().id(("linked-tooltip-line", index)).test_support().role(Role::Label).aria_label(line.clone()).whitespace_normal().child(line.clone())
        }))
    })
    .text_size(ROW_META_FONT)
    .build(window, cx)
}

fn ordered_ticket_links<'a>(items: impl Iterator<Item = &'a WorkItem>, ordinals: &HashMap<&str, usize>) -> Vec<(&'a str, Vec<&'a WorkItem>)> {
    let mut groups = BTreeMap::new();
    for item in items {
        let repo = item.repo.as_str();
        if let Some(&index) = ordinals.get(repo) {
            groups.entry(index).or_insert_with(|| (repo, Vec::new())).1.push(item);
        }
    }
    groups.into_values().collect()
}

fn ticket_repo_dots(desk: &Desk, groups: &[(&str, Vec<&WorkItem>)], cx: &App) -> impl IntoElement {
    let shown = if groups.len() > 3 { 2 } else { groups.len() };
    let lines: Vec<SharedString> = groups.iter().flat_map(|(repo, items)| items.iter().map(move |item| format!("{repo}: {}", item.branch).into())).collect();
    h_flex()
        .id("tickets-repo-dots")
        .test_support()
        .role(Role::Image)
        .aria_label(joined_lines(&lines))
        .flex_none()
        .gap_1()
        .tooltip(move |window, cx| linked_tooltip(&lines, window, cx))
        .children(groups.iter().take(shown).filter_map(|(repo, _)| {
            let mark = repo_mark(desk, repo, cx)?;
            Some(div().id(SharedString::from(format!("tickets-repo-{repo}"))).test_support().child(repo_mark_dot(mark).size_1p5()))
        }))
        .when(groups.len() > shown, |dots| {
            let count = format!("+{}", groups.len() - shown);
            dots.child(
                div()
                    .id("tickets-repo-overflow")
                    .test_support()
                    .role(Role::Label)
                    .aria_label(count.clone())
                    .text_size(ROW_META_FONT)
                    .text_color(cx.theme().muted_foreground)
                    .child(count),
            )
        })
}

#[derive(Clone, Copy)]
enum Move {
    Previous,
    Next,
    First,
    Last,
}

enum TicketRow {
    Group { title: SharedString, count: usize, collapsed: bool, category: Option<StatusCategory>, mix: [usize; 3] },
    Ticket(usize),
}

#[allow(clippy::large_enum_variant, reason = "One transient palette result; keep the target inline rather than allocate a box")]
pub(super) enum TicketActions {
    None,
    Loading,
    Ready(Target),
}

enum MenuDestination {
    Context(WeakEntity<PopupMenu>),
    Keyboard(Point<Pixels>),
    Palette,
}

enum Transitions {
    Loading { _task: Task<()>, menus: Vec<MenuDestination> },
    Ready(Vec<Transition>),
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct ViewKey {
    desk: String,
    id: String,
}

#[derive(Clone, PartialEq)]
struct ViewQuery {
    key: ViewKey,
    tracker_id: String,
    tracker: Tracker,
    text: String,
}

impl ViewQuery {
    fn new(desk: &hj_desk_core::config::Desk, view: &View) -> Option<Self> {
        Some(Self {
            key: ViewKey { desk: desk.name.clone(), id: view.id.clone() },
            tracker_id: view.tracker.clone(),
            tracker: desk.tracker(&view.tracker)?.clone(),
            text: view.query.clone(),
        })
    }

    fn matches(&self, view: &TicketView) -> bool {
        self.tracker_id == view.tracker_id && self.tracker == view.tracker && self.text == view.query
    }
}

struct ViewResult {
    data: Arc<TicketView>,
    generation: u64,
}

struct ViewRequest {
    query: ViewQuery,
    group: GroupBy,
    generation: u64,
}

#[derive(Default)]
struct ViewSearches {
    serial: u64,
    fetch: u64,
    invalidated: BTreeMap<TrackerSource, u64>,
    edited: BTreeMap<ViewKey, u64>,
    results: BTreeMap<ViewKey, ViewResult>,
    queued: VecDeque<ViewRequest>,
    running: BTreeMap<(ViewKey, u64), (Tracker, Task<()>)>,
    dirty: BTreeMap<String, BTreeMap<String, Arc<TicketView>>>,
    unavailable: BTreeSet<ViewKey>,
}

impl ViewSearches {
    fn generation(&self, query: &ViewQuery) -> u64 {
        self.fetch
            .max(self.invalidated.get(&TrackerSource::new(&query.key.desk, &query.tracker_id)).copied().unwrap_or(0))
            .max(self.edited.get(&query.key).copied().unwrap_or(0))
    }

    fn enqueue(&mut self, query: ViewQuery, group: GroupBy, priority: bool) {
        let generation = self.generation(&query);
        if self.results.get(&query.key).is_some_and(|result| result.generation == generation && query.matches(&result.data))
            || self.running.contains_key(&(query.key.clone(), generation))
        {
            return;
        }
        let request = self.queued.iter().position(|request| request.query.key == query.key && request.generation == generation);
        if let Some(index) = request {
            if priority {
                let request = self.queued.remove(index).unwrap();
                self.queued.push_front(request);
            }
            return;
        }
        self.unavailable.remove(&query.key);
        let request = ViewRequest { query, group, generation };
        if priority {
            self.queued.push_front(request);
        } else {
            self.queued.push_back(request);
        }
    }
}

#[derive(Default)]
struct TabState {
    active: Option<String>,
    query: Option<ViewQuery>,
    result: Option<Arc<TicketView>>,
    by: Option<GroupBy>,
    collapsed: BTreeSet<SharedString>,
    selected: BTreeSet<TicketKey>,
    anchor: Option<TicketKey>,
    scroll: UniformListScrollHandle,
}

pub(super) enum TicketPaint {
    View(String),
    Group(GroupBy),
    Desk(String),
}

struct PaintSample {
    started: Instant,
    expected: TicketPaint,
    output: PathBuf,
    callback_ms: Cell<Option<f64>>,
    draw: Cell<Option<(f64, usize, bool)>>,
}

impl PaintSample {
    fn record(&self) {
        let (Some(callback_ms), Some((draw_ms, rows, visible))) = (self.callback_ms.get(), self.draw.get()) else { return };
        let kind = match self.expected {
            TicketPaint::View(_) => "view",
            TicketPaint::Group(_) => "group",
            TicketPaint::Desk(_) => "desk",
        };
        let boundary = if visible { "visible_draw" } else { "occluded_draw" };
        if let Ok(mut log) = std::fs::OpenOptions::new().create(true).append(true).open(&self.output) {
            let _ = writeln!(log, "{kind}\t{draw_ms:.3}\t{rows}\t{boundary}\t{callback_ms:.3}");
        }
    }
}

mod view_forms;

pub(super) struct TicketsPane {
    pub(super) focus: FocusHandle,
    view_ui: view_forms::ViewUi,
    desk: Option<String>,
    tab: TabState,
    kept: BTreeMap<String, TabState>,
    backend: Weak<Backend>,
    views: ViewSearches,
    save_task: Option<Task<()>>,
    #[cfg(test)]
    search_delay: std::time::Duration,
    transitions: BTreeMap<(TicketKey, TrackerSource), (Status, Transitions)>,
    linked_snapshot: Weak<Snapshot>,
    links: BTreeMap<TicketKey, Vec<usize>>,
    rows: Vec<TicketRow>,
    paint_sample: Option<Rc<PaintSample>>,
    #[cfg(test)]
    pub(super) rebuilds: usize,
    #[cfg(test)]
    transition_loads: usize,
    #[cfg(test)]
    selected_row_queries: Cell<usize>,
    #[cfg(test)]
    searches: Vec<(String, String)>,
}

impl TicketsPane {
    pub(super) fn clear_selection(&mut self) {
        self.tab.selected.clear();
        self.tab.anchor = None;
    }

    pub(super) fn new(cx: &mut Context<HjDesk>) -> Self {
        Self {
            focus: cx.focus_handle(),
            view_ui: view_forms::ViewUi::default(),
            desk: None,
            tab: TabState::default(),
            kept: BTreeMap::new(),
            backend: Weak::new(),
            views: ViewSearches::default(),
            save_task: None,
            #[cfg(test)]
            search_delay: std::time::Duration::ZERO,
            transitions: BTreeMap::new(),
            linked_snapshot: Weak::new(),
            links: BTreeMap::new(),
            rows: Vec::new(),
            paint_sample: None,
            #[cfg(test)]
            rebuilds: 0,
            #[cfg(test)]
            transition_loads: 0,
            #[cfg(test)]
            selected_row_queries: Cell::new(0),
            #[cfg(test)]
            searches: Vec::new(),
        }
    }

    pub(super) fn all(&self) -> &[Ticket] {
        self.tab.result.as_ref().map_or(&[], |result| result.tickets.as_slice())
    }

    fn rebuild(&mut self, by: Option<GroupBy>, filter: &str, snapshot: &Arc<Snapshot>) {
        #[cfg(test)]
        {
            self.rebuilds += 1;
        }
        if !self.linked_snapshot.ptr_eq(&Arc::downgrade(snapshot)) {
            self.linked_snapshot = Arc::downgrade(snapshot);
            self.links.clear();
            for (ix, item) in snapshot.items.iter().enumerate() {
                for key in &item.tickets {
                    self.links.entry(key.clone()).or_default().push(ix);
                }
            }
        }
        if self.tab.by != by {
            self.tab.collapsed.clear();
            self.tab.by = by;
        }
        let Some(by) = by else {
            self.rows.clear();
            self.tab.selected.clear();
            self.tab.anchor = None;
            return;
        };
        let all = self.all();
        let indices: BTreeMap<_, _> = all.iter().enumerate().map(|(index, ticket)| (&ticket.key, index)).collect();
        let words: Vec<_> = filter.split_whitespace().map(str::to_lowercase).collect();
        let mut rows = Vec::with_capacity(all.len());
        for group in group(all, by) {
            let mut mix = [0; 3];
            let members: Vec<_> = group
                .tickets
                .into_iter()
                .filter(|ticket| {
                    if words.is_empty() {
                        return true;
                    }
                    let text = format!(
                        "{} {} {} {} {}",
                        ticket.key,
                        ticket.title,
                        ticket.status.name,
                        ticket.sprint.as_deref().unwrap_or(""),
                        ticket.assignee.as_deref().unwrap_or("")
                    )
                    .to_lowercase();
                    words.iter().all(|word| text.contains(word))
                })
                .inspect(|ticket| {
                    let bucket = match ticket.status.category {
                        StatusCategory::Todo => 0,
                        StatusCategory::InProgress => 1,
                        StatusCategory::Done => 2,
                    };
                    mix[bucket] += 1;
                })
                .collect();
            if members.is_empty() {
                continue;
            }
            if by != GroupBy::None {
                let title: SharedString = group.title.into();
                let collapsed = self.tab.collapsed.contains(&title);
                let category = (by == GroupBy::Status).then(|| members[0].status.category);
                rows.push(TicketRow::Group { title, count: members.len(), collapsed, category, mix });
                if collapsed {
                    continue;
                }
            }
            rows.extend(members.into_iter().map(|ticket| TicketRow::Ticket(indices[&ticket.key])));
        }
        if !self.tab.selected.is_empty() {
            // Filtered and folded rows cannot be action targets.
            let visible = rows.iter().filter_map(|row| match row {
                TicketRow::Ticket(index) => Some(&all[*index].key),
                TicketRow::Group { .. } => None,
            });
            self.tab.selected = visible.filter(|key| self.tab.selected.contains(*key)).cloned().collect();
            self.tab.anchor = self.tab.anchor.take().filter(|key| self.tab.selected.contains(key));
        }
        self.rows = rows;
    }

    #[cfg(test)]
    pub(super) fn row_storage(&self) -> *const () {
        self.rows.as_ptr().cast()
    }

    fn row_ticket(&self, index: usize) -> Option<&Ticket> {
        match self.rows.get(index)? {
            TicketRow::Group { .. } => None,
            TicketRow::Ticket(index) => self.all().get(*index),
        }
    }

    fn selected_rows(&self) -> impl Iterator<Item = (usize, &Ticket)> {
        #[cfg(test)]
        self.selected_row_queries.set(self.selected_row_queries.get() + 1);
        let len = if self.tab.selected.is_empty() { 0 } else { self.rows.len() };
        (0..len).filter_map(|index| self.row_ticket(index).map(|ticket| (index, ticket))).filter(|(_, ticket)| self.tab.selected.contains(&ticket.key))
    }

    fn cached_target(&self, ticket: &Ticket) -> Option<Target> {
        let (status, entry) = self.transitions.get(&(ticket.key.clone(), ticket.source.clone()?))?;
        match entry {
            Transitions::Ready(values) if status == &ticket.status => Some(Target::Ticket { ticket: ticket.clone(), transitions: values.clone() }),
            _ => None,
        }
    }
}

fn group_status_bar(id: impl Into<ElementId>, mix: [usize; 3], cx: &App) -> impl IntoElement {
    let theme = cx.theme();
    let total = mix.iter().sum::<usize>();
    let [todo, in_progress, done] = mix;
    let label = format!("{todo} to do, {in_progress} in progress, {done} done");
    let tooltip = label.clone();
    h_flex()
        .id(id)
        .test_support()
        .role(Role::Image)
        .aria_label(label)
        .tooltip(move |window, cx| Tooltip::new(tooltip.clone()).build(window, cx))
        .h(px(4.))
        .gap_px()
        .rounded_full()
        .overflow_hidden()
        .w(px(48.))
        .flex_none()
        .children(
            mix.into_iter()
                .zip([theme.muted_foreground.opacity(0.5), theme.info, theme.success])
                .filter(|(count, _)| *count > 0)
                .map(|(count, color)| div().h_full().min_w(px(2.)).w(relative(count as f32 / total as f32)).bg(color)),
        )
}

impl HjDesk {
    pub(super) fn measure_ticket_paint(&mut self, expected: TicketPaint, window: &Window) {
        if self.demo
            && let Some(output) = std::env::var_os("HJ_DESK_DEMO_PAINT_LOG")
        {
            let sample = Rc::new(PaintSample { started: Instant::now(), expected, output: output.into(), callback_ms: Cell::new(None), draw: Cell::new(None) });
            self.tickets.paint_sample = Some(sample.clone());
            // Arm the callback at input, not from render (which would add a frame).
            window.on_next_frame(move |_, _| {
                sample.callback_ms.set(Some(sample.started.elapsed().as_secs_f64() * 1000.));
                sample.record();
            });
        }
    }

    pub(super) fn mark_ticket_paint(&mut self, window: &Window, cx: &mut Context<Self>) {
        let Some(sample) = &self.tickets.paint_sample else { return };
        let matches = match &sample.expected {
            TicketPaint::View(id) => self.tickets.tab.active.as_ref() == Some(id),
            TicketPaint::Group(by) => self.tickets.tab.by == Some(*by),
            TicketPaint::Desk(name) => self.tickets.desk.as_ref() == Some(name),
        };
        if !matches || self.tickets.tab.result.is_none() {
            return;
        }
        let sample = self.tickets.paint_sample.take().unwrap();
        let rows = self.tickets.all().len();
        // A result is logged only if both the callback and the matching draw happened.
        window.defer(cx, move |window, _| {
            sample.draw.set(Some((sample.started.elapsed().as_secs_f64() * 1000., rows, window.is_visible())));
            sample.record();
        });
    }

    pub(super) fn ticket_view(&self) -> Option<&View> {
        let active = self.tickets.tab.active.as_deref()?;
        self.desk()?.views.iter().find(|view| view.id == active)
    }

    pub(super) fn rebuild_ticket_rows(&mut self) {
        let by = self.ticket_view().map(|view| view.group_by);
        self.tickets.rebuild(by, &self.ui.filter, &self.snapshot);
        self.inbox.set_ticket_view(self.tickets.tab.result.as_ref());
    }

    pub(super) fn ticket_work_items(&self, key: &TicketKey) -> Option<impl Iterator<Item = &WorkItem> + Clone> {
        Some(self.tickets.links.get(key)?.iter().map(|&index| &self.snapshot.items[index]))
    }

    pub(super) fn seed_ticket_views(&mut self, desk: &str, views: BTreeMap<String, TicketView>) {
        for (id, mut data) in views {
            let source = TrackerSource::new(desk, &data.tracker_id);
            for ticket in &mut data.tickets {
                ticket.source = Some(source.clone());
            }
            self.tickets.views.results.insert(ViewKey { desk: desk.into(), id }, ViewResult { data: Arc::new(data), generation: 0 });
        }
    }

    /// Select the current Desk/View and bind its last successful result before drawing.
    pub(super) fn show_ticket_view(&mut self, selected: Option<String>, cx: &mut Context<Self>) {
        let Some(config) = self.presentation_config().cloned() else { return };
        let desk = chosen_desk(&config, self.desk.as_deref());
        let name = desk.map(|desk| desk.name.clone());
        if self.tickets.desk != name {
            let next = name.as_ref().and_then(|name| self.tickets.kept.remove(name)).unwrap_or_default();
            let outgoing = std::mem::replace(&mut self.tickets.tab, next);
            if let Some(previous) = std::mem::replace(&mut self.tickets.desk, name) {
                self.tickets.kept.insert(previous, outgoing);
            }
        }
        self.tickets.kept.retain(|name, _| config.desk(name).is_some());
        let tab = &mut self.tickets.tab;
        let selected = selected.as_ref().or(tab.active.as_ref());
        let view = desk.and_then(|desk| desk.views.iter().find(|view| Some(&view.id) == selected).or_else(|| desk.views.first()));
        let active = view.map(|view| view.id.clone());
        let query = desk.zip(view).and_then(|(desk, view)| ViewQuery::new(desk, view));
        if tab.active != active || tab.query != query {
            *tab = TabState::default();
        }
        tab.active = active;
        tab.query = query;
        tab.result = tab.query.as_ref().and_then(|query| {
            let entry = self.tickets.views.results.get(&query.key)?;
            query.matches(&entry.data).then(|| entry.data.clone())
        });
        let backend = self.session.as_ref().map(|session| Arc::downgrade(&session.backend)).unwrap_or_default();
        if !self.tickets.backend.ptr_eq(&backend) {
            self.tickets.backend = backend;
            self.tickets.transitions.clear();
        }
        self.update_deploy_waiting();
        self.rebuild_ticket_rows();
        cx.notify();
    }

    pub(super) fn sync_view_settings(&mut self, before: &Config, config: &Config, window: &Window, cx: &mut Context<Self>) {
        self.tickets.view_ui.sync(config);
        let mut selected = None;
        let mut changed = Vec::new();
        let searches = &mut self.tickets.views;
        searches.serial += 1;
        for (old, new) in before.desks.iter().zip(&config.desks).filter(|(old, new)| old.views != new.views) {
            let shown = self.tickets.desk.as_deref() == Some(&new.name);
            let tab = if shown { &mut self.tickets.tab } else { self.tickets.kept.entry(new.name.clone()).or_default() };
            let added = new.views.iter().rev().find(|view| !old.views.iter().any(|previous| previous.id == view.id));
            let removed_active = tab.active.as_ref().and_then(|id| {
                if new.views.iter().any(|view| &view.id == id) {
                    return None;
                }
                let old_index = old.views.iter().position(|view| &view.id == id)?;
                new.views.get(old_index).or_else(|| new.views.last())
            });
            let next = added.or(removed_active).map(|view| view.id.clone());
            if shown {
                selected = next;
            } else if let Some(id) = next {
                tab.active = Some(id);
            }

            for previous in &old.views {
                let old_query = ViewQuery::new(old, previous);
                let next_query = new.views.iter().find(|view| view.id == previous.id).and_then(|view| ViewQuery::new(new, view));
                if old_query != next_query {
                    let key = ViewKey { desk: old.name.clone(), id: previous.id.clone() };
                    searches.edited.insert(key.clone(), searches.serial);
                    searches.results.remove(&key);
                    searches.unavailable.remove(&key);
                    searches.queued.retain(|request| request.query.key != key);
                    if let Some(views) = searches.dirty.get_mut(&key.desk) {
                        views.remove(&key.id);
                    }
                }
            }
            for view in &new.views {
                let old_query = old.views.iter().find(|previous| previous.id == view.id).and_then(|previous| ViewQuery::new(old, previous));
                if let Some(query) = ViewQuery::new(new, view)
                    && old_query.as_ref() != Some(&query)
                {
                    changed.push((query, view.group_by));
                }
            }
        }
        self.show_ticket_view(selected, cx);
        let Some(session) = &self.session else { return };
        for (query, group) in changed {
            if session.backend.trackers.in_tracker(&query.key.desk, &query.tracker_id).is_ok() {
                let shown = self.tickets.tab.query.as_ref() == Some(&query);
                self.tickets.views.enqueue(query, group, shown);
            }
        }
        self.pump_ticket_searches(window, cx);
    }

    pub(super) fn prefetch_tickets(&mut self, window: &Window, cx: &mut Context<Self>) {
        let Some(session) = &self.session else { return };
        let searches = &mut self.tickets.views;
        searches.serial += 1;
        searches.fetch = searches.serial;
        searches.invalidated.clear();
        searches.edited.clear();
        searches.queued.clear();
        searches.unavailable.clear();
        searches.results.retain(|key, entry| {
            session
                .config
                .desk(&key.desk)
                .and_then(|desk| desk.views.iter().find(|view| view.id == key.id).and_then(|view| ViewQuery::new(desk, view)))
                .is_some_and(|query| query.matches(&entry.data))
        });
        for desk in &session.config.desks {
            for view in &desk.views {
                if let Some(query) = ViewQuery::new(desk, view)
                    && session.backend.trackers.in_tracker(&desk.name, &query.tracker_id).is_ok()
                {
                    let shown = self.tickets.tab.query.as_ref().is_some_and(|active| active.key == query.key);
                    searches.enqueue(query, view.group_by, shown);
                }
            }
        }
        self.pump_ticket_searches(window, cx);
        cx.notify();
    }

    pub(super) fn summary_views_busy(&self, all: bool) -> bool {
        let searches = &self.tickets.views;
        let waiting = |key: &ViewKey| all || self.tickets.desk.as_deref() == Some(key.desk.as_str());
        searches.queued.iter().any(|job| waiting(&job.query.key)) || searches.running.keys().any(|(key, _)| waiting(key))
    }

    pub(super) fn summary_views(&self) -> Vec<(TrackerSource, Arc<TicketView>)> {
        let Some(config) = self.presentation_config() else { return Vec::new() };
        self.tickets
            .views
            .results
            .iter()
            .filter_map(|(key, result)| {
                let desk = config.desk(&key.desk)?;
                let query = ViewQuery::new(desk, desk.views.iter().find(|view| view.id == key.id)?)?;
                query.matches(&result.data).then(|| (TrackerSource::new(&key.desk, &query.tracker_id), result.data.clone()))
            })
            .collect()
    }

    pub(super) fn summary_show_ticket_view(&mut self, key: &TicketKey, source: &TrackerSource, cx: &mut Context<Self>) {
        let contains = |tickets: &[Ticket]| tickets.iter().any(|ticket| &ticket.key == key && ticket.source.as_ref() == Some(source));
        if contains(self.tickets.all()) {
            return;
        }
        let id = self.desk().and_then(|desk| {
            desk.views.iter().find_map(|view| {
                let query = ViewQuery::new(desk, view)?;
                let result = self.tickets.views.results.get(&query.key)?;
                (query.tracker_id == source.id && query.matches(&result.data) && contains(&result.data.tickets)).then(|| view.id.clone())
            })
        });
        if let Some(id) = id {
            self.show_ticket_view(Some(id), cx);
        }
    }

    pub(super) fn summary_reveal_ticket(&mut self) {
        self.tickets.tab.selected.clear();
        self.tickets.tab.anchor = None;
        if let Some(index) = self.selected_ticket_index()
            && let Some(key) = self.tickets.row_ticket(index).map(|ticket| ticket.key.clone())
        {
            self.tickets.tab.selected.insert(key.clone());
            self.tickets.tab.anchor = Some(key);
            self.tickets.tab.scroll.scroll_to_item(index, ScrollStrategy::Nearest);
        }
    }

    /// A switch prioritizes this View if it is still queued; fresh Views do not search again.
    pub(super) fn ensure_ticket_view(&mut self, window: &Window, cx: &mut Context<Self>) {
        if let Some((query, group)) = self.tickets.tab.query.clone().zip(self.ticket_view().map(|view| view.group_by))
            && self.session.as_ref().is_some_and(|session| session.backend.trackers.in_tracker(&query.key.desk, &query.tracker_id).is_ok())
        {
            self.tickets.views.enqueue(query, group, true);
        }
        self.pump_ticket_searches(window, cx);
    }

    fn ticket_view_connected(&self) -> bool {
        self.session
            .as_ref()
            .zip(self.tickets.tab.query.as_ref())
            .is_some_and(|(session, query)| session.backend.trackers.in_tracker(&query.key.desk, &query.tracker_id).is_ok())
    }

    fn ticket_view_busy(&self) -> bool {
        self.tickets.tab.query.as_ref().is_some_and(|query| {
            let views = &self.tickets.views;
            let generation = views.generation(query);
            views.queued.iter().any(|job| &job.query == query && job.generation == generation) || views.running.contains_key(&(query.key.clone(), generation))
        })
    }

    fn refresh_tickets_now(&mut self, window: &Window, cx: &mut Context<Self>) {
        if !self.ticket_view_connected() || self.ticket_view_busy() {
            return;
        }
        let Some((desk, active)) = self.desk().zip(self.tickets.tab.query.as_ref()) else { return };
        let sources = desk.trackers.iter().map(|tracker| TrackerSource::new(&desk.name, &tracker.id)).collect();
        self.summary_request_origin(FeedOrigin::Tracker(TrackerSource::new(&desk.name, &active.tracker_id)));
        self.invalidate_ticket_views(&sources, window, cx);
    }

    /// Only Views of the specified Trackers become stale. Renew the shown View if affected.
    pub(super) fn invalidate_ticket_views(&mut self, sources: &BTreeSet<TrackerSource>, window: &Window, cx: &mut Context<Self>) {
        if sources.is_empty() {
            return;
        }
        let affected = |query: &ViewQuery| sources.contains(&TrackerSource::new(&query.key.desk, &query.tracker_id));
        let searches = &mut self.tickets.views;
        searches.serial += 1;
        for source in sources {
            searches.invalidated.insert(source.clone(), searches.serial);
        }
        searches.queued.retain(|job| !affected(&job.query));
        if self.tickets.tab.query.as_ref().is_some_and(affected) {
            self.ensure_ticket_view(window, cx);
            cx.notify();
        }
    }

    fn pump_ticket_searches(&mut self, window: &Window, cx: &mut Context<Self>) {
        let Some(backend) = self.session.as_ref().map(|session| session.backend.clone()) else { return };
        let searches = &mut self.tickets.views;
        let shown = self.tickets.desk.as_deref();
        let shown_busy =
            shown.is_some_and(|name| searches.queued.iter().any(|job| job.query.key.desk == name) || searches.running.keys().any(|(key, _)| key.desk == name));
        while let Some(next) = searches.queued.iter().position(|job| {
            (!shown_busy || Some(job.query.key.desk.as_str()) == shown)
                && searches.running.values().filter(|(tracker, _)| tracker == &job.query.tracker).count() < 2
        }) {
            let job = searches.queued.remove(next).unwrap();
            let key = (job.query.key.clone(), job.generation);
            let tracker = job.query.tracker.clone();
            let provider = backend.clone();
            let demo_delay = self.demo && std::env::var("HJ_DESK_DEMO_TRACKER_DELAY").as_deref() == Ok("800");
            #[cfg(test)]
            let test_delay = self.tickets.search_delay;
            #[cfg(test)]
            self.tickets.searches.push((job.query.key.desk.clone(), job.query.text.clone()));
            let task = cx.spawn_in(window, async move |this, cx| {
                #[cfg(test)]
                if !test_delay.is_zero() {
                    cx.background_executor().timer(test_delay).await;
                }
                let query = job.query.clone();
                let result = cx
                    .background_spawn(async move {
                        if demo_delay {
                            std::thread::sleep(std::time::Duration::from_millis(800));
                        }
                        provider.trackers.search(&query.key.desk, &query.tracker_id, &query.text).ok()
                    })
                    .await;
                let _ = this.update_in(cx, |this, window, cx| this.finish_ticket_search(job, result, window, cx));
            });
            searches.running.insert(key, (tracker, task));
        }
        let completed: Vec<_> = searches
            .dirty
            .keys()
            .filter(|desk| !searches.queued.iter().any(|job| &job.query.key.desk == *desk) && !searches.running.keys().any(|(key, _)| &key.desk == *desk))
            .cloned()
            .collect();
        let batches: Vec<_> = completed.into_iter().filter_map(|desk| searches.dirty.remove(&desk).map(|views| (desk, views))).collect();
        for (desk, views) in batches {
            self.save_ticket_views(desk, views, cx);
        }
        self.pump_summary(window, cx);
    }

    fn finish_ticket_search(&mut self, job: ViewRequest, result: Option<Vec<Ticket>>, window: &Window, cx: &mut Context<Self>) {
        let shown = self.tickets.tab.query.as_ref() == Some(&job.query);
        let query = job.query;
        let key = query.key.clone();
        let searches = &mut self.tickets.views;
        searches.running.remove(&(key.clone(), job.generation));
        if searches.generation(&query) == job.generation {
            if let Some(tickets) = result {
                let data = Arc::new(TicketView {
                    tracker_id: query.tracker_id,
                    tracker: query.tracker,
                    query: query.text,
                    group_by: job.group,
                    fetched_at: hj_desk_providers::time::now(),
                    tickets,
                });
                let previous = searches.results.insert(key.clone(), ViewResult { data: data.clone(), generation: job.generation });
                let source = TrackerSource::new(&key.desk, &data.tracker_id);
                searches.dirty.entry(key.desk).or_default().insert(key.id, data.clone());
                if let Some(previous) = previous.filter(|previous| previous.data.query == data.query && previous.data.tracker == data.tracker) {
                    self.invalidate_changed_ticket_details(&source, &previous.data.tickets, &data.tickets);
                }
                if shown {
                    self.tickets.tab.result = Some(data);
                    self.update_deploy_waiting();
                    self.rebuild_ticket_rows();
                }
            } else if !searches.results.get(&key).is_some_and(|result| query.matches(&result.data)) {
                searches.unavailable.insert(key);
            }
        }
        if shown {
            cx.notify();
        }
        self.pump_ticket_searches(window, cx);
    }

    pub(super) fn switch_ticket_view(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(view) = self.desk().and_then(|desk| desk.views.get(index)) else { return };
        if self.tickets.tab.active.as_ref() == Some(&view.id) {
            return;
        }
        let id = view.id.clone();
        self.measure_ticket_paint(TicketPaint::View(id.clone()), window);
        self.show_ticket_view(Some(id), cx);
        self.ensure_ticket_view(window, cx);
    }

    pub(super) fn group_save_pending(&self) -> bool {
        self.tickets.save_task.is_some()
    }

    pub(super) fn save_ticket_group(&mut self, by: GroupBy, window: &Window, cx: &mut Context<Self>) {
        if self.session.is_none() || self.tickets.save_task.is_some() || self.tickets.view_ui.writing() {
            return;
        }
        let Some(view) = self.ticket_view() else { return };
        let old = view.group_by;
        if old == by {
            return;
        }
        let Some(path) = self.config_path.clone() else { return };
        let Some(desk) = self.desk().map(|desk| desk.name.clone()) else { return };
        let id = view.id.clone();
        self.measure_ticket_paint(TicketPaint::Group(by), window);
        let change_group = move |config: &mut Config, expected, value| {
            let view = config
                .desk_mut(&desk)
                .and_then(|desk| desk.views.iter_mut().find(|view| view.id == id))
                .ok_or_else(|| anyhow::anyhow!("View {id} no longer exists"))?;
            anyhow::ensure!(view.group_by == expected || view.group_by == value, "Grouping changed on disk");
            view.group_by = value;
            anyhow::Ok(())
        };
        let config = &mut self.session.as_mut().unwrap().config;
        change_group(Arc::make_mut(config), old, by).expect("shown View is in the session");
        self.rebuild_ticket_rows();
        let write_group = change_group.clone();
        self.tickets.save_task = Some(cx.spawn_in(window, async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    // Patch the latest settings, leaving any unrelated external edits alone.
                    let before = Config::load(&path)?;
                    let mut next = before.clone();
                    write_group(&mut next, old, by)?;
                    if next != before {
                        anyhow::ensure!(super::settings::persist_settings(&path, &before, &before, &next)?, "Settings changed on disk");
                    }
                    anyhow::Ok(())
                })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.tickets.save_task = None;
                if let Err(error) = result {
                    if let Some(session) = &mut this.session {
                        let _ = change_group(Arc::make_mut(&mut session.config), by, old);
                    }
                    this.rebuild_ticket_rows();
                    this.action_error(format!("Could not save grouping: {error:#}"), window, cx);
                }
                this.check_settings(window, cx);
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn selected_ticket_index(&self) -> Option<usize> {
        let (key, source) = self.ui.selected.as_ref()?.ticket_ref()?;
        self.tickets.rows.iter().position(|row| match row {
            TicketRow::Group { .. } => false,
            TicketRow::Ticket(index) => {
                let ticket = &self.tickets.all()[*index];
                &ticket.key == key && ticket.source.as_ref() == source
            }
        })
    }

    fn focus_ticket(&mut self, index: Option<usize>, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(index) = index {
            self.tickets.tab.scroll.scroll_to_item(index, ScrollStrategy::Nearest);
        }
        let selection = index.and_then(|index| self.tickets.row_ticket(index)).map(Selection::from_ticket);
        if self.ui.selected != selection {
            self.ui.selected = selection;
            self.work.clear_selection();
            self.rebuild_toolbar();
            self.reload_detail(window, cx);
        }
        cx.notify();
    }

    fn focused_ticket_index(&self) -> Option<usize> {
        self.selected_ticket_index()
            .filter(|&index| self.tickets.row_ticket(index).is_some_and(|ticket| self.tickets.tab.selected.contains(&ticket.key)))
            .or_else(|| self.tickets.selected_rows().next().map(|(index, _)| index))
    }

    fn select_ticket(&mut self, index: usize, modifiers: Modifiers, window: &mut Window, cx: &mut Context<Self>) {
        let Some(key) = self.tickets.row_ticket(index).map(|ticket| ticket.key.clone()) else { return };
        self.tickets.focus.focus(window, cx);
        let mut focus = Some(index);
        if modifiers.shift {
            let anchor = self
                .tickets
                .tab
                .anchor
                .as_ref()
                .and_then(|key| self.tickets.selected_rows().find(|(_, ticket)| &ticket.key == key).map(|(index, _)| index))
                .or_else(|| self.focused_ticket_index())
                .unwrap_or(index);
            self.tickets.tab.anchor = self.tickets.row_ticket(anchor).map(|ticket| ticket.key.clone());
            self.tickets.tab.selected =
                (anchor.min(index)..=anchor.max(index)).filter_map(|index| self.tickets.row_ticket(index).map(|ticket| ticket.key.clone())).collect();
        } else if modifiers.platform && self.tickets.tab.selected.remove(&key) {
            focus = self.focused_ticket_index();
            if self.tickets.tab.anchor.as_ref() == Some(&key) {
                self.tickets.tab.anchor = focus.and_then(|index| self.tickets.row_ticket(index)).map(|ticket| ticket.key.clone());
            }
        } else {
            if !modifiers.platform {
                self.tickets.tab.selected.clear();
            }
            self.tickets.tab.selected.insert(key.clone());
            self.tickets.tab.anchor = Some(key);
        }
        self.focus_ticket(focus, window, cx);
    }

    pub(super) fn collapse_ticket_selection(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.tickets.tab.selected.len() < 2 {
            return false;
        }
        if let Some(index) = self.focused_ticket_index() {
            self.select_ticket(index, Modifiers::default(), window, cx);
        }
        true
    }

    fn move_ticket(&mut self, movement: Move, extend: bool, window: &mut Window, cx: &mut Context<Self>) {
        let selected = self.focused_ticket_index();
        let len = self.tickets.rows.len();
        let is_ticket = |index: &usize| matches!(self.tickets.rows[*index], TicketRow::Ticket(_));
        let next = match movement {
            Move::First => (0..len).find(is_ticket),
            Move::Last => (0..len).rev().find(is_ticket),
            Move::Previous => (0..selected.unwrap_or(len)).rev().find(is_ticket),
            Move::Next => (selected.map_or(0, |index| index + 1)..len).find(is_ticket),
        };
        if let Some(index) = next.or(selected) {
            self.select_ticket(index, Modifiers { shift: extend, ..Modifiers::default() }, window, cx);
        }
    }

    fn keyboard_ticket_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(index) = self.focused_ticket_index() else {
            return;
        };
        self.focus_ticket(Some(index), window, cx);
        let ticket = self.tickets.row_ticket(index).expect("the selection is a ticket").clone();
        let position = {
            let list = self.tickets.tab.scroll.0.borrow();
            let bounds = list.base_handle.bounds();
            let row_y = bounds.top() + px(ROW_HEIGHT * (index + 1) as f32) + list.base_handle.offset().y;
            point(bounds.left() + px(12.), row_y.clamp(bounds.top(), bounds.bottom()))
        };
        if let Some(target @ Target::Tickets { .. }) = self.selected_ticket_target() {
            self.open_menu(target, position, window, cx);
        } else if let Some(target) = self.tickets.cached_target(&ticket) {
            self.open_menu(target, position, window, cx);
        } else {
            self.load_ticket_transitions(ticket, MenuDestination::Keyboard(position), window, cx);
        }
    }

    pub(super) fn selected_ticket_actions(&mut self, window: &mut Window, cx: &mut Context<Self>) -> TicketActions {
        let Some(index) = self.selected_ticket_index() else { return TicketActions::None };
        let Some(ticket) = self.tickets.row_ticket(index).filter(|ticket| self.tickets.tab.selected.contains(&ticket.key)) else {
            return TicketActions::None;
        };
        if let Some(target) = self.tickets.cached_target(ticket) {
            TicketActions::Ready(target)
        } else {
            self.load_ticket_transitions(ticket.clone(), MenuDestination::Palette, window, cx);
            TicketActions::Loading
        }
    }

    /// Multiple opens of one ticket share the same provider read until its status changes.
    fn load_ticket_transitions(&mut self, ticket: Ticket, menu: MenuDestination, window: &Window, cx: &mut Context<Self>) {
        let Some(source) = ticket.source.clone() else { return };
        let identity = (ticket.key.clone(), source);
        if let Some((status, Transitions::Loading { menus, .. })) = self.tickets.transitions.get_mut(&identity)
            && status == &ticket.status
        {
            menus.push(menu);
            return;
        }
        let Some(backend) = self.session.as_ref().map(|session| session.backend.clone()) else {
            return;
        };
        let request = identity.clone();
        let status = ticket.status.clone();
        #[cfg(test)]
        {
            self.tickets.transition_loads += 1;
        }
        let task = cx.spawn_in(window, async move |this, cx| {
            let (key, source) = request.clone();
            let result = cx.background_spawn(async move { backend.trackers.for_ticket(&key, Some(&source))?.transitions(&key) }).await;
            let _ = this.update_in(cx, |this, window, cx| {
                let Some((status, Transitions::Loading { menus, .. })) = this.tickets.transitions.remove(&request) else {
                    return;
                };
                let (transitions, problem) = match result {
                    Ok(values) => {
                        this.tickets.transitions.insert(request, (status, Transitions::Ready(values.clone())));
                        (values, None)
                    }
                    Err(error) => (Vec::new(), Some(format!("Status actions unavailable: {error:#}"))),
                };
                let selection = Some(Selection::from_ticket(&ticket));
                let target = Target::Ticket { ticket, transitions };
                let desk = cx.entity().downgrade();
                for menu in menus {
                    match menu {
                        MenuDestination::Context(popup) => {
                            let (target, desk, problem) = (target.clone(), desk.clone(), problem.clone());
                            window.defer(cx, move |window, cx| {
                                let _ = popup.update(cx, |popup, cx| {
                                    popup.rebuild(window, cx, |mut popup, window, cx| {
                                        if let Some(problem) = problem {
                                            popup = popup.label(problem);
                                        }
                                        HjDesk::build_menu(popup, target, &desk, window, cx)
                                    })
                                });
                            });
                        }
                        MenuDestination::Keyboard(position) if this.ui.selected == selection && this.tickets.focus.is_focused(window) => {
                            if let Some(problem) = &problem {
                                this.action_error(problem, window, cx);
                            }
                            this.open_menu(target.clone(), position, window, cx);
                        }
                        MenuDestination::Palette if this.ui.selected == selection => {
                            this.refresh_palette(target.clone(), problem.clone(), window, cx);
                        }
                        MenuDestination::Keyboard(_) | MenuDestination::Palette => {}
                    }
                }
            });
        });
        self.tickets.transitions.insert(identity, (status, Transitions::Loading { _task: task, menus: vec![menu] }));
    }

    fn render_ticket_row(&self, index: usize, desk: &WeakEntity<Self>, multi: Option<(&Desk, &HashMap<&str, usize>)>, cx: &App) -> AnyElement {
        let theme = cx.theme();
        match &self.tickets.rows[index] {
            TicketRow::Group { title, count, collapsed, category, mix } => {
                let owner = desk.clone();
                let title = title.clone();
                let action = if *collapsed { "Expand" } else { "Collapse" };
                let noun = if *count == 1 { "ticket" } else { "tickets" };
                let dot = category.map(|category| {
                    div().id(SharedString::from(format!("tickets-group-dot-{title}"))).test_support().size_2().rounded_full().flex_none().bg(match category {
                        StatusCategory::Todo => theme.muted_foreground,
                        StatusCategory::InProgress => theme.info,
                        StatusCategory::Done => theme.success,
                    })
                });
                let bar = (self.tickets.tab.by == Some(GroupBy::Sprint))
                    .then(|| group_status_bar(SharedString::from(format!("tickets-group-bar-{title}")), *mix, cx));
                let id = SharedString::from(format!("tickets-group-{title}"));
                let row = ListItem::new(id.clone())
                    .accessibility_id(id)
                    .role(Role::Button)
                    .aria_expanded(!collapsed)
                    .accessibility_label(format!("{action} {title}, {count} {noun}"))
                    .h(gpui_kit::rems(ROW_HEIGHT / super::BASE_REM))
                    .py_0()
                    .px_2()
                    .w_full()
                    .text_size(ROW_META_FONT)
                    .font_semibold()
                    .text_color(theme.muted_foreground)
                    .child(
                        h_flex()
                            .w_full()
                            .gap_2()
                            .child(Icon::new(if *collapsed { IconName::ChevronRight } else { IconName::ChevronDown }).xsmall())
                            .children(dot)
                            .child(div().flex_1().min_w_0().truncate().child(title.clone()))
                            .children(bar)
                            .child(div().flex_none().child(count.to_string())),
                    )
                    .on_click(move |_, window, cx| {
                        let _ = owner.update(cx, |this, cx| {
                            if !this.tickets.tab.collapsed.remove(&title) {
                                this.tickets.tab.collapsed.insert(title.clone());
                            }
                            this.tickets.focus.focus(window, cx);
                            this.rebuild_ticket_rows();
                            cx.notify();
                        });
                    });
                row.into_any_element()
            }
            TicketRow::Ticket(ticket_index) => {
                let ticket = &self.tickets.all()[*ticket_index];
                let key = ticket.key.clone();
                let selected = self.tickets.tab.selected.contains(&key);
                let show_status = self.tickets.tab.by != Some(GroupBy::Status);
                let status_width = rems(4.);
                let status = show_status.then(|| {
                    let tag = match ticket.status.category {
                        StatusCategory::Todo => Tag::secondary(),
                        StatusCategory::InProgress => Tag::info(),
                        StatusCategory::Done => Tag::success(),
                    };
                    compact_tag(tag.outline())
                        .flex_none()
                        .max_w(status_width)
                        .child(
                            div()
                                .id("tickets-row-status")
                                .test_support()
                                .role(Role::Label)
                                .aria_label(ticket.status.name.clone())
                                .min_w_0()
                                .truncate()
                                .child(ticket.status.name.clone()),
                        )
                        .into_any_element()
                });
                let waiting = self.menus.waits(&key);
                let waiting_label = if waiting { ", waiting for deploy" } else { "" };
                let status = if waiting {
                    // Keep a first line even when the group header supplies the status.
                    // The waiting tag wraps out of view as a whole at the title's floor.
                    Some(
                        h_flex()
                            .min_w(if show_status { status_width } else { rems(0.) })
                            .h(gpui_kit::rems(ROW_HEIGHT / super::BASE_REM))
                            .flex_wrap()
                            .content_start()
                            .overflow_hidden()
                            .when(show_status, |slot| slot.gap_1())
                            .child(h_flex().flex_none().h_full().children(status))
                            .child(
                                h_flex().flex_none().h_full().child(
                                    div()
                                        .id("tickets-waiting-deploy")
                                        .test_support()
                                        .tooltip(|window, cx| Tooltip::new("Moves when the deploy message arrives").build(window, cx))
                                        .child(compact_tag(Tag::info().outline()).child("waiting for deploy")),
                                ),
                            )
                            .into_any_element(),
                    )
                } else {
                    status
                };
                let links = self.ticket_work_items(&key).and_then(|mut items| {
                    if let Some((desk, ordinals)) = multi {
                        let groups = ordered_ticket_links(items, ordinals);
                        if groups.is_empty() {
                            return None;
                        }
                        let agent = AgentState::most_urgent(groups.iter().flat_map(|(_, items)| items.iter().flat_map(|item| &item.agents)));
                        let pr = LinkedPr::new(
                            groups.iter().flat_map(|(repo, items)| items.iter().flat_map(move |item| item.prs.iter().map(move |pr| (*repo, pr)))),
                        );
                        return Some(
                            h_flex()
                                .flex_none()
                                .gap_1()
                                .child(ticket_repo_dots(desk, &groups, cx))
                                .children(agent.map(|agent| agent.indicator("tickets-agent", Some(CHIP_H))))
                                .children(pr.as_ref().map(|pr| pr.chip("tickets-pr")))
                                .into_any_element(),
                        );
                    }
                    let agent = AgentState::most_urgent(items.clone().flat_map(|item| &item.agents));
                    let work = match items.find_map(|item| item.prs.first()).map(|pr| (pr.id, pr.state)) {
                        Some((id, state)) => compact_tag(match state {
                            PrState::Open => Tag::info(),
                            PrState::Draft => Tag::secondary().outline(),
                            PrState::Merged => Tag::success(),
                            PrState::Declined => Tag::danger().outline(),
                        })
                        .flex_none()
                        .child(format!("#{id}"))
                        .into_any_element(),
                        None => div()
                            .id("tickets-branch")
                            .flex_none()
                            .role(Role::Image)
                            .aria_label("Linked branch")
                            .tooltip(|window, cx| Tooltip::new("Linked branch").build(window, cx))
                            .text_color(theme.muted_foreground)
                            .child(Icon::new(IconName::Network).xsmall())
                            .into_any_element(),
                    };
                    // Keep the blocked indicator first if space only allows one link indicator.
                    Some(
                        h_flex()
                            .min_w_0()
                            .overflow_hidden()
                            .gap_1()
                            .children(agent.map(|agent| agent.indicator("tickets-agent", None)))
                            .child(work)
                            .into_any_element(),
                    )
                });
                let count = ticket.comment_count;
                let title = div().id("tickets-summary").test_support().flex_1().min_w_0().truncate().child(ticket.title.clone());
                let title = if count == 0 {
                    title.when(multi.is_none(), |title| title.min_w(rems(9.))).into_any_element()
                } else {
                    h_flex()
                        .flex_1()
                        .min_w_0()
                        .when(multi.is_none(), |title| title.min_w(rems(9.)))
                        .overflow_hidden()
                        .gap_1()
                        .child(title)
                        .child(
                            h_flex()
                                .id("tickets-comment-count")
                                .test_support()
                                .flex_none()
                                .gap(px(2.))
                                .text_size(ROW_META_FONT)
                                .text_color(theme.muted_foreground)
                                .font_features(tabular_numbers())
                                .child(COMMENT_ICON.with(Clone::clone))
                                .child(count.to_string()),
                        )
                        .into_any_element()
                };
                let label = if count == 0 {
                    format!("{key}: {}, {}{waiting_label}", ticket.title, ticket.status.name)
                } else {
                    let noun = if count == 1 { "comment" } else { "comments" };
                    format!("{key}: {}, {count} {noun}, {}{waiting_label}", ticket.title, ticket.status.name)
                };
                let click_owner = desk.clone();
                let menu_owner = desk.clone();
                let id = SharedString::from(format!("tickets-row-{key}"));
                ListItem::new(id.clone())
                    .accessibility_id(id)
                    .role(Role::ListItem)
                    .aria_selected(selected)
                    .accessibility_label(label)
                    .h(gpui_kit::rems(ROW_HEIGHT / super::BASE_REM))
                    .py_0()
                    .px_2()
                    .w_full()
                    .text_size(ROW_FONT)
                    .selected(selected)
                    .child(
                        h_flex()
                            .w_full()
                            .gap_1()
                            .child(
                                div()
                                    .w(px(56.))
                                    .flex_shrink_0()
                                    .truncate()
                                    .text_size(ROW_META_FONT)
                                    .font_family(theme.mono_font_family.clone())
                                    .text_color(theme.muted_foreground)
                                    .child(key.to_string()),
                            )
                            .child(title)
                            .children(links)
                            .children(status),
                    )
                    .on_click(move |event, window, cx| {
                        let _ = click_owner.update(cx, |this, cx| this.select_ticket(index, event.modifiers(), window, cx));
                    })
                    .context_menu(move |popup, window, cx| {
                        let Some(owner) = menu_owner.upgrade() else {
                            return popup;
                        };
                        let state = owner.read(cx);
                        if state.session.is_none() {
                            return popup;
                        }
                        let Some(ticket) = state.tickets.row_ticket(index).filter(|ticket| ticket.key == key) else {
                            return popup;
                        };
                        let target = if state.tickets.tab.selected.len() > 1
                            && state.tickets.tab.selected.contains(&key)
                            && let Some(target @ Target::Tickets { .. }) = state.selected_ticket_target()
                        {
                            target
                        } else {
                            state.tickets.cached_target(ticket).unwrap_or_else(|| Target::Ticket { ticket: ticket.clone(), transitions: Vec::new() })
                        };
                        HjDesk::build_ticket_actions_menu(popup, target, &menu_owner, window, cx)
                    })
                    .into_any_element()
            }
        }
    }

    fn render_ticket_list(&self, cx: &mut Context<Self>) -> AnyElement {
        let desk = cx.entity().downgrade();
        let handle = &self.tickets.tab.scroll;
        let list = uniform_list("tickets-rows", self.tickets.rows.len(), move |range, _, cx| {
            let Some(owner) = desk.upgrade() else {
                return Vec::new();
            };
            let owner = owner.read(cx);
            // One ordinal table for the visible range; a row looks up each of
            // its linked Work Items once instead of rescanning them per Repository.
            let multi = owner.desk().filter(|desk| desk.repos.len() >= 2).map(|desk| {
                let ordinals: HashMap<_, _> = desk.repos.iter().enumerate().map(|(index, repo)| (repo.as_str(), index)).collect();
                (desk, ordinals)
            });
            let multi = multi.as_ref().map(|(desk, ordinals)| (*desk, ordinals));
            range.map(|index| owner.render_ticket_row(index, &desk, multi, cx)).collect()
        })
        .size_full()
        .track_scroll(handle);
        div()
            .id("tickets-list")
            .accessibility_id("tickets-list")
            .test_support()
            .role(Role::List)
            .aria_label("Tickets")
            .relative()
            .flex_1()
            .min_h_0()
            .pt_1()
            .key_context("DeskTickets")
            .track_focus(&self.tickets.focus)
            .on_action(cx.listener(|this, _: &Previous, window, cx| this.move_ticket(Move::Previous, false, window, cx)))
            .on_action(cx.listener(|this, _: &Next, window, cx| this.move_ticket(Move::Next, false, window, cx)))
            .on_action(cx.listener(|this, _: &ExtendPrevious, window, cx| this.move_ticket(Move::Previous, true, window, cx)))
            .on_action(cx.listener(|this, _: &ExtendNext, window, cx| this.move_ticket(Move::Next, true, window, cx)))
            .on_action(cx.listener(|this, _: &First, window, cx| this.move_ticket(Move::First, false, window, cx)))
            .on_action(cx.listener(|this, _: &Last, window, cx| this.move_ticket(Move::Last, false, window, cx)))
            .on_action(cx.listener(|this, _: &Toggle, window, cx| {
                if let Some(index) = this.focused_ticket_index() {
                    this.select_ticket(index, Modifiers { platform: true, ..Modifiers::default() }, window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &Open, window, cx| this.keyboard_ticket_menu(window, cx)))
            .child(list)
            .child(Scrollbar::vertical(handle))
            .into_any_element()
    }

    fn build_ticket_actions_menu(popup: PopupMenu, target: Target, desk: &WeakEntity<Self>, window: &mut Window, cx: &mut Context<PopupMenu>) -> PopupMenu {
        if let Target::Ticket { ticket, .. } = &target
            && let Some(owner) = desk.upgrade()
            && owner.read(cx).tickets.cached_target(ticket).is_none()
            && ticket.source.is_some()
        {
            let ticket = ticket.clone();
            let menu = MenuDestination::Context(cx.entity().downgrade());
            owner.update(cx, |this, cx| this.load_ticket_transitions(ticket, menu, window, cx));
            return popup.label("Loading actions…");
        }
        Self::build_menu(popup, target, desk, window, cx)
    }

    pub(super) fn selected_ticket_target(&self) -> Option<Target> {
        match self.tickets.tab.selected.len() {
            0 => None,
            1 => {
                let (_, ticket) = self.tickets.selected_rows().next()?;
                Some(self.tickets.cached_target(ticket).unwrap_or_else(|| Target::Ticket { ticket: ticket.clone(), transitions: Vec::new() }))
            }
            _ => Some(Target::Tickets { tickets: self.tickets.selected_rows().map(|(_, ticket)| ticket.clone()).collect() }),
        }
    }

    pub(super) fn clear_ticket_selection_after_start(&self, target: &Target) -> Option<super::menus::OnDone> {
        let Target::Tickets { tickets } = target else { return None };
        let desk_name = self.tickets.desk.clone()?;
        let query = self.tickets.tab.query.clone();
        let keys: BTreeSet<_> = tickets.iter().map(|ticket| ticket.key.clone()).collect();
        Some(Box::new(move |desk, report, window, cx| {
            if report.failed.is_some() {
                return;
            }
            let shown = desk.tickets.desk.as_deref() == Some(&desk_name);
            let tab = if shown { Some(&mut desk.tickets.tab) } else { desk.tickets.kept.get_mut(&desk_name) };
            if let Some(tab) = tab.filter(|tab| tab.query == query) {
                tab.selected.retain(|key| !keys.contains(key));
                tab.anchor = tab.anchor.take().filter(|key| tab.selected.contains(key));
                if shown && desk.ui.selected.as_ref().and_then(Selection::ticket_ref).is_some_and(|(key, _)| keys.contains(key)) {
                    desk.focus_ticket(desk.focused_ticket_index(), window, cx);
                }
                cx.notify();
            }
        }))
    }

    pub(super) fn render_ticket_view_age(&self) -> Option<impl IntoElement> {
        let result = self.tickets.tab.result.as_ref()?;
        let query = self.tickets.tab.query.as_ref()?;
        let searches = &self.tickets.views;
        let fresh = searches.results.get(&query.key).is_some_and(|entry| entry.generation != 0 && entry.generation == searches.generation(query));
        // The footer already shows the Snapshot fetch time. Distinguish Tickets
        // only when the active View is still using a cached result.
        (!fresh).then(|| {
            let fetched_at = result.fetched_at;
            let age = crate::model::ago(hj_desk_providers::time::now(), fetched_at);
            let label = format!("Tickets cached · fetched {age}");
            div()
                .id("tickets-cached-age")
                .test_support()
                .role(Role::Label)
                .aria_label(label.clone())
                .flex_none()
                .text_size(ROW_META_FONT)
                .font_features(tabular_numbers())
                .child(label)
                .tooltip(move |window, cx| Tooltip::new(format!("Tickets fetched {}", hj_desk_providers::time::local_day_clock(fetched_at))).build(window, cx))
        })
    }

    pub(super) fn render_tickets(&self, has_body: bool, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let border = theme.border;
        let desk = self.desk();
        let views = desk.map_or(&[][..], |desk| desk.views.as_slice());
        let view = self.ticket_view();
        let group_by = view.map(|view| view.group_by);
        let connected = self.ticket_view_connected();
        let refreshing = self.ticket_view_busy();
        let refresh_tooltip = if connected {
            "Refresh tickets"
        } else if desk.is_some_and(|desk| !desk.trackers.is_empty()) && views.is_empty() {
            "Add a View first"
        } else {
            "Connect a tracker in Settings first"
        };
        let actions = h_flex()
            .flex_none()
            .items_center()
            .gap(px(4.))
            .child(
                Button::new("tickets-refresh")
                    .accessibility_id("tickets-refresh")
                    .accessibility_label(if refreshing { "Refreshing tickets" } else { "Refresh tickets" })
                    .tooltip(refresh_tooltip)
                    .small()
                    .ghost()
                    .size_6()
                    .px_0()
                    .icon(REFRESH_ICON.with(Clone::clone))
                    .loading(refreshing)
                    .disabled(refreshing || !connected)
                    .on_click(cx.listener(|desk, _, window, cx| desk.refresh_tickets_now(window, cx))),
            )
            .child(self.view_add_button(cx));
        let header_content = if views.is_empty() {
            h_flex().size_full().px_3().justify_between().child(div().font_semibold().text_size(UI_FONT).child("Tickets")).child(actions).into_any_element()
        } else {
            let tabs = TabBar::new("tickets-views")
                .underline()
                .xsmall()
                .h_full()
                .min_w_0()
                .flex_1()
                .selected_index(views.iter().position(|view| Some(&view.id) == self.tickets.tab.active.as_ref()).unwrap_or(0))
                .children(views.iter().map(|view| desk_tab(view.name.clone()).accessibility_id(format!("tickets-view-{}", view.id))))
                .on_click(cx.listener(|this, index: &usize, window, cx| this.switch_ticket_view(*index, window, cx)));
            h_flex().size_full().px_3().child(self.view_tab_menu(tabs, cx)).child(actions).into_any_element()
        };
        let groups = group_by.map(|group_by| {
            h_flex().id("tickets-groups").test_support().h(PANE_SUBBAR_H).flex_none().px_3().gap_1().children(GROUPS.map(|(group, id, label)| {
                let id = SharedString::from(format!("tickets-group-by-{id}"));
                Button::new(id.clone())
                    .accessibility_id(id)
                    .small()
                    .h_5()
                    .ghost()
                    .desk_label(label)
                    .selected(group_by == group)
                    .disabled(self.session.is_none() || self.tickets.save_task.is_some() || self.tickets.view_ui.writing())
                    .on_click(cx.listener(move |this, _, window, cx| this.save_ticket_group(group, window, cx)))
            }))
        });
        let muted = theme.muted_foreground;
        let problem =
            self.session.as_ref().zip(desk).zip(view).and_then(|((session, desk), view)| session.backend.trackers.problem_for(&desk.name, &view.tracker));
        let result = self.tickets.tab.result.as_ref();
        let unavailable = self.tickets.tab.query.as_ref().is_some_and(|query| self.tickets.views.unavailable.contains(&query.key));
        let content = if let Some(desk) = desk.filter(|desk| desk.trackers.is_empty()) {
            let name = desk.name.clone();
            let command = SharedString::from(Token { name: JIRA_API_TOKEN.into(), found: false }.add_command());
            let full_command = command.clone();
            v_flex()
                .id("tickets-connect")
                .test_support()
                .p_3()
                .gap_2()
                .text_color(muted)
                .child({
                    let message = format!("No tracker is connected to {name}");
                    div().id("tickets-connect-message").test_support().role(Role::Label).aria_label(message.clone()).child(message)
                })
                .child(
                    Button::new("tickets-connect-jira")
                        .small()
                        .outline()
                        .desk_label("Connect Jira")
                        .disabled(self.session.is_none())
                        .on_click(cx.listener(move |this, _, window, cx| this.open_desk_connections(&name, ConnectionFocus::Tracker, window, cx))),
                )
                .child(
                    h_flex()
                        .min_w_0()
                        .gap_1()
                        .child(
                            div()
                                .id("tickets-connect-command")
                                .test_support()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_xs()
                                .font_family(theme.mono_font_family.clone())
                                .tooltip(move |window, cx| Tooltip::new(full_command.clone()).build(window, cx))
                                .child(command.clone()),
                        )
                        .child(
                            Button::new("tickets-copy-token-command")
                                .small()
                                .ghost()
                                .icon(IconName::Copy)
                                .accessibility_label("Copy Jira token command")
                                .on_click(move |_, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(command.to_string()))),
                        ),
                )
                .into_any_element()
        } else if (self.loading() || (problem.is_none() && !views.is_empty())) && result.is_none() && !unavailable {
            v_flex()
                .id("tickets-loading")
                .test_support()
                .role(Role::Group)
                .aria_label("Loading tickets")
                .px_3()
                .children([0.74, 0.91, 0.61, 0.83, 0.70].into_iter().map(|width| {
                    h_flex()
                        .items_center()
                        .h(gpui_kit::rems(ROW_HEIGHT / super::BASE_REM))
                        .gap_2()
                        .child(div().size(px(14.)).flex_none().rounded_sm().bg(theme.skeleton))
                        .child(div().w(relative(width)).h(px(8.)).rounded_sm().bg(theme.skeleton))
                }))
                .into_any_element()
        } else if desk.is_none() && self.session.is_none() {
            div().p_3().text_color(muted).child("Settings not loaded").into_any_element()
        } else if let Some(problem) = problem.filter(|_| result.is_none()) {
            v_flex()
                .p_3()
                .gap_2()
                .child(h_flex().gap_2().text_color(theme.warning).child(Icon::new(IconName::TriangleAlert).small()).child("Tickets are not connected"))
                .child(div().text_size(ROW_META_FONT).text_color(muted).child(problem.to_owned()))
                .into_any_element()
        } else if views.is_empty() {
            let name = desk.map_or("<desk>", |desk| desk.name.as_str());
            let command = SharedString::from(format!("hj-desk view add --desk \"{name}\" --name <name> --query <query>"));
            let copied = command.to_string();
            v_flex()
                .p_3()
                .gap_2()
                .text_color(muted)
                .child(format!("{name} has no view yet"))
                .child(
                    h_flex().gap_1().child(div().min_w_0().text_size(ROW_META_FONT).font_family(theme.mono_font_family.clone()).child(command)).child(
                        Button::new("tickets-copy-view-command")
                            .small()
                            .ghost()
                            .icon(IconName::Copy)
                            .accessibility_label("Copy view command")
                            .on_click(move |_, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(copied.clone()))),
                    ),
                )
                .into_any_element()
        } else if result.is_none() {
            div().p_3().text_color(muted).child("Tickets unavailable. Fetch to try again.").into_any_element()
        } else if self.tickets.all().is_empty() {
            if let Some((desk, reason)) = desk.zip(view).and_then(|(desk, view)| {
                desk.projects
                    .iter()
                    .filter(|project| project.tracker == view.tracker)
                    .find_map(|project| self.snapshot.status_problems.get(&project.key))
                    .map(|reason| (desk, reason))
            }) {
                let name = desk.name.clone();
                let reason = SharedString::from(reason.clone());
                v_flex()
                    .p_3()
                    .gap_2()
                    .child(
                        div().id("tickets-status-problem").test_support().role(Role::Label).aria_label(reason.clone()).text_color(theme.warning).child(reason),
                    )
                    .child(
                        Button::new("tickets-status-settings")
                            .small()
                            .outline()
                            .desk_label("Open settings")
                            .on_click(cx.listener(move |this, _, window, cx| this.open_desk_connections(&name, ConnectionFocus::Tracker, window, cx))),
                    )
                    .into_any_element()
            } else {
                let message = "No tickets in this view";
                div().id("tickets-empty").test_support().role(Role::Label).aria_label(message).p_3().text_color(muted).child(message).into_any_element()
            }
        } else if self.tickets.rows.is_empty() && !self.ui.filter.trim().is_empty() {
            self.filter_empty_state("tickets-empty", "tickets-clear-filter", "No tickets match", cx).into_any_element()
        } else {
            self.render_ticket_list(cx)
        };
        let count = self.tickets.tab.selected.len();
        let bulk = (count > 0).then(|| {
            let desk = cx.entity().downgrade();
            let session_reason =
                self.session.is_none().then(|| if self.config_problem.is_some() { "HjDesk could not connect" } else { "Wait for HjDesk to connect" });
            let start_reason = if self.desk().is_none_or(|desk| desk.repos.is_empty()) && !self.has_sendable_running_agent() {
                Some("Connect a Git repository to start work")
            } else {
                session_reason
            };
            let start = Button::new("tickets-bulk-start-agent")
                .accessibility_id("tickets-bulk-start-agent")
                .small()
                .primary()
                .icon(Icon::new(IconName::Bot).size_3p5())
                .desk_label("Start with Agent…")
                .when_some(start_reason, |button, reason| button.disabled(true).tooltip(reason))
                .on_click(cx.listener(|this, _, window, cx| {
                    let tickets = this.tickets.selected_rows().map(|(_, ticket)| ticket.clone()).collect();
                    this.open_auto_start_work(tickets, window, cx);
                }));
            let actions = Button::new("tickets-bulk-actions").accessibility_id("tickets-bulk-actions").small().ghost().desk_label("Actions");
            let actions = if let Some(reason) = session_reason {
                actions.disabled(true).tooltip(reason).into_any_element()
            } else {
                actions
                    // GPUI only advertises Click when the button has a click listener.
                    // Its accessibility press sends mouse down/up; the dropdown already handles mouse down.
                    .on_click(|_, _, _| {})
                    .dropdown_menu_with_anchor(Anchor::BottomLeft, move |popup, window, cx| {
                        let Some(target) = desk.upgrade().and_then(|owner| owner.read(cx).selected_ticket_target()) else {
                            return popup;
                        };
                        HjDesk::build_ticket_actions_menu(popup, target, &desk, window, cx)
                    })
                    .into_any_element()
            };
            h_flex()
                .id("tickets-bulk")
                .accessibility_id("tickets-bulk")
                .test_support()
                .role(Role::Group)
                .aria_label("Selected ticket actions")
                .h(BULK_BAR_H)
                .flex_none()
                .px_3()
                .gap_2()
                .border_t_1()
                .border_color(cx.theme().border)
                .child(
                    div()
                        .id("tickets-bulk-count")
                        .accessibility_id("tickets-bulk-count")
                        .test_support()
                        .role(Role::Label)
                        .aria_label(format!("{count} selected"))
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(ROW_META_FONT)
                        .text_color(muted)
                        .font_features(tabular_numbers())
                        .child(format!("{count} selected")),
                )
                .child(start)
                .child(actions)
                .when(count >= 2, |bar| {
                    bar.child(Button::new("tickets-bulk-clear").accessibility_id("tickets-bulk-clear").small().ghost().desk_label("Clear").on_click(
                        cx.listener(|this, _, window, cx| {
                            this.collapse_ticket_selection(window, cx);
                        }),
                    ))
                })
        });
        v_flex()
            .id("tickets-pane")
            .accessibility_id("tickets-pane")
            .test_support()
            .role(Role::Group)
            .aria_label("Tickets pane")
            .bg(cx.theme().sidebar)
            .size_full()
            .min_w_0()
            .min_h_0()
            .child(
                div()
                    .id("tickets-header")
                    .test_support()
                    .relative()
                    .w_full()
                    .h(PANE_HEADER_H)
                    .flex_none()
                    .child(header_content)
                    // Keep one full-width baseline without taking 1px out of the tab strip.
                    .when(has_body, |header| {
                        header.child(div().id("tickets-header-rule").test_support().absolute().left_0().right_0().bottom_0().h(px(1.)).bg(border))
                    }),
            )
            .children(self.render_pending_view(cx))
            .children(groups)
            .child(v_flex().flex_1().min_h_0().child(content))
            .children(bulk)
            .into_any_element()
    }
}

#[cfg(test)]
pub(super) fn open_work_start_fixture(cx: &mut gpui_kit::TestAppContext) -> (gpui_kit::AnyWindowHandle, gpui_kit::Entity<HjDesk>) {
    use crate::demo::SHOP;
    use hj_desk_core::{config::Project, fixture, ticket::TicketProvider};

    fn with_board(mut backend: Backend, board: Arc<fixture::Tickets>) -> Backend {
        backend.trackers.connect_tracker(SHOP, "jira", Ok(board.clone()));
        let reconnect = backend.reconnect;
        backend.reconnect = Arc::new(move |config| with_board(reconnect(config), board.clone()));
        backend
    }

    let (mut config, backend) = crate::demo::build().unwrap();
    // The fixture Tracker serves only its own ABC project, regardless of the demo seed.
    config.repos.iter_mut().find(|repo| repo.id == "shop").unwrap().projects = vec!["ABC".into()];
    config.desk_mut(SHOP).unwrap().projects = vec![Project { key: "ABC".into(), tracker: "jira".into(), ..Project::default() }];
    config.save(&backend.config_path).unwrap();
    let mut first = fixture::ticket("ABC-1", "Index the audit timeline", "To Do", None);
    first.description = "Retain the source timestamp for every row.".into();
    let key = first.key.clone();
    let board = Arc::new(fixture::Tickets::new(vec![first, fixture::ticket("ABC-2", "Mark failed imports", "To Do", None)]));
    board.add_comment(&key, "Cover rows imported from an archive.").unwrap();
    let (handle, desk) = super::cache_tests::open_with(cx, config, with_board(backend, board), std::time::Duration::ZERO);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    (handle, desk)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::demo::{PAY, SHOP};
    use crate::model::RefreshKind;
    use crate::tests::{open_demo, wait_for_first_snapshot};
    use gpui_kit::{AnyWindowHandle, Entity, ScrollDelta, TestAppContext, component::WindowExt as _, test::TestWindowExt as _};
    use std::time::Duration;

    fn frame<R>(cx: &mut TestAppContext, handle: AnyWindowHandle, f: impl FnOnce(&mut Window, &mut App) -> R) -> R {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            f(window, cx)
        })
        .unwrap()
    }

    #[test]
    fn mr4_grouping_visits_each_link_once_per_paint() {
        let items: Vec<_> = (0..100)
            .rev()
            .map(|n| WorkItem {
                repo: format!("repo-{n}"),
                branch: "fix".into(),
                tickets: vec![],
                local: None,
                remote: None,
                worktree: None,
                prs: vec![],
                agents: vec![],
                servers: vec![],
            })
            .collect();
        let ordinals: HashMap<_, _> = items.iter().rev().enumerate().map(|(ordinal, item)| (item.repo.as_str(), ordinal)).collect();
        for _ in 0..5 {
            let mut visits = 0;
            let groups = ordered_ticket_links(items.iter().inspect(|_| visits += 1), &ordinals);
            assert_eq!(visits, items.len());
            assert!(groups.iter().map(|(repo, _)| *repo).eq(items.iter().rev().map(|item| item.repo.as_str())));
        }
    }

    fn demo(cx: &mut TestAppContext) -> (AnyWindowHandle, Entity<HjDesk>) {
        let (handle, desk) = open_demo(cx);
        wait_for_first_snapshot(cx, &desk);
        (handle, desk)
    }

    #[gpui_kit::test]
    fn ticket_comment_count_only_appears_for_nonzero_rows(cx: &mut TestAppContext) {
        let (handle, desk) = demo(cx);
        frame(cx, handle, |window, cx| {
            let ticket = desk.read(cx).tickets.all().iter().find(|ticket| ticket.key.as_str() == "ABC-136").unwrap();
            assert_eq!(ticket.comment_count, 1);
            let status = ticket.status.name.clone();
            let id = "tickets-row-ABC-136";
            let row = window.find(id);
            assert!(row.label().unwrap().contains("1 comment"));
            assert!(row.label().unwrap().ends_with(&status));
            let scope = window.within(id);
            let summary = scope.find("tickets-summary").bounds();
            let badge = scope.find("tickets-comment-count").bounds();
            assert!(summary.right() <= badge.left() && badge.right() <= row.bounds().right());
            assert!(badge.top() >= row.bounds().top() && badge.bottom() <= row.bounds().bottom());
            let empty = window.find("tickets-row-ABC-134");
            assert!(!empty.label().unwrap().contains("comment"));
            assert!(window.within("tickets-row-ABC-134").try_find("tickets-comment-count").is_none());
        });
    }

    #[derive(Default)]
    struct RefreshForge(std::sync::atomic::AtomicUsize);

    impl hj_desk_providers::http::Http for RefreshForge {
        fn send(&self, request: &hj_desk_providers::http::Request) -> anyhow::Result<serde_json::Value> {
            self.0.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            Ok(if request.url.contains("?state=OPEN") {
                serde_json::json!({"values":[{"id":1,"title":"Fixture pull request","state":"OPEN"}]})
            } else {
                serde_json::json!({"values":[]})
            })
        }
    }

    fn refresh_fixture(cx: &mut TestAppContext) -> (AnyWindowHandle, Entity<HjDesk>, Arc<RefreshForge>) {
        use hj_desk_core::fixture::{self, WORKFLOW};
        use hj_desk_providers::{bitbucket::Bitbucket, time};

        let (mut config, mut backend) = crate::demo::build().unwrap();
        let desk = config.desk_mut(SHOP).unwrap();
        desk.projects = vec![hj_desk_core::config::Project { key: "SYN".into(), tracker: "jira".into(), ..Default::default() }];
        desk.views[0].query = WORKFLOW[1].0.into();
        desk.views[1].query = "No matches".into();
        let repo = desk.repos[0].clone();
        let updated = time::iso_utc(time::now() - 180);
        let first = Ticket { updated: updated.clone(), ..fixture::ticket("SYN-1", "Visible ticket", WORKFLOW[1].0, None) };
        let second = Ticket { assignee: None, updated, ..fixture::ticket("SYN-2", "Outside both Views", WORKFLOW[0].0, None) };
        let board = Arc::new(fixture::Tickets::new(vec![first, second]));
        let forge = Arc::new(RefreshForge::default());
        let http = forge.clone();
        let reconnect = backend.reconnect;
        backend.reconnect = Arc::new(move |config| {
            let mut backend = reconnect(config);
            backend.trackers.connect_tracker(SHOP, "jira", Ok(board.clone()));
            backend.forges.insert(repo.clone(), Box::new(Bitbucket::new(http.clone(), "fixture", "repo", "fixture@example.test", "fixture")));
            backend
        });
        config.save(&backend.config_path).unwrap();
        let (handle, desk) = super::super::cache_tests::open_with(cx, config, backend, Duration::ZERO);
        cx.update(|cx| {
            desk.update(cx, |desk, _| {
                // Native file events are unrelated to these Tickets and Summary refresh tests.
                desk.watch_in_test = false;
                desk.git_watch = None;
            });
        });
        wait_for_first_snapshot(cx, &desk);
        cx.read(|cx| assert!(desk.read(cx).git_watch.is_none(), "the refresh fixture must not start the native Git watcher"));
        (handle, desk, forge)
    }

    #[gpui_kit::test]
    fn tickets_refresh_reloads_only_the_active_view_and_disables_while_loading(cx: &mut TestAppContext) {
        use hj_desk_core::fixture::WORKFLOW;

        let (handle, desk, forge) = refresh_fixture(cx);
        // Hold the search pending without waking the 1s Herdr and config timers.
        let delay = Duration::from_millis(50);
        let (runner, commands, forge_calls) = frame(cx, handle, |window, cx| {
            window.find("tickets-row-SYN-1");
            assert!(window.try_find("tickets-row-SYN-2").is_none());
            desk.update(cx, |desk, _| {
                desk.tickets.search_delay = delay;
                desk.tickets.searches.clear();
            });
            let backend = &desk.read(cx).session.as_ref().unwrap().backend;
            let tracker = backend.trackers.in_tracker(SHOP, "jira").unwrap();
            tracker.transition(&TicketKey::parse("SYN-2").unwrap(), "1").unwrap();
            let runner = backend.demo_runner.as_ref().unwrap().clone();
            let commands = runner.commands().len();
            let forge_calls = forge.0.load(std::sync::atomic::Ordering::Relaxed);
            assert!(forge_calls > 0, "the connected Forge supplied pull requests during initial load");
            let actions = window.within("tickets-header");
            let button = actions.find("tickets-refresh");
            assert_eq!(button.label(), Some("Refresh tickets"));
            let add = actions.find("tickets-view-add").bounds();
            assert_eq!(button.bounds().right() + px(4.), add.left());
            window.click("tickets-refresh", cx);
            window.render_frame(cx);
            let button = window.find("tickets-refresh");
            assert_eq!(button.label(), Some("Refreshing tickets"));
            assert_eq!(button.disabled(), Some(true));
            assert_eq!(window.find("tickets-view-add").bounds(), add);
            window.click("tickets-refresh", cx);
            (runner, commands, forge_calls)
        });
        cx.executor().advance_clock(delay);
        cx.run_until_parked();
        frame(cx, handle, |window, cx| {
            window.find("tickets-row-SYN-2");
            let button = window.find("tickets-refresh");
            assert_eq!(button.label(), Some("Refresh tickets"));
            assert_ne!(button.disabled(), Some(true));
            let desk = desk.read(cx);
            assert_eq!(desk.tickets.searches, [(SHOP.into(), WORKFLOW[1].0.into())]);
            assert!(
                desk.snapshot.feed.iter().any(|item| matches!(&item.target,
                    hj_desk_core::feed::FeedTarget::Ticket { key, source, .. } if key.as_str() == "SYN-2" && source.desk == SHOP
                )),
                "Summary sees the new View ticket after the search settles"
            );
        });
        assert_eq!(forge.0.load(std::sync::atomic::Ordering::Relaxed), forge_calls, "Tickets refresh cannot query the Forge");
        let unexpected: Vec<_> =
            runner.commands()[commands..].iter().filter(|cmd| matches!(cmd.program.as_str(), "git" | "hc" | "hc-team")).map(|cmd| cmd.display()).collect();
        assert!(unexpected.is_empty(), "Tickets refresh ran unexpected commands: {unexpected:#?}");
    }

    #[gpui_kit::test]
    fn summary_refresh_shows_new_assignments_and_updates_without_refreshing_views(cx: &mut TestAppContext) {
        let (handle, desk, _) = refresh_fixture(cx);
        frame(cx, handle, |window, cx| window.click("summary-scope", cx));
        cx.run_until_parked();
        let outside = "Comment on a newly assigned ticket";
        let inside = "Comment on a cached ticket";
        frame(cx, handle, |window, cx| {
            assert_eq!(window.find("summary-scope").label(), Some("This Desk"));
            desk.update(cx, |desk, _| desk.tickets.searches.clear());
            let desk = desk.read(cx);
            assert!(!desk.tickets.all().iter().any(|ticket| ticket.key.as_str() == "SYN-2"));
            assert_eq!(desk.tickets.all().iter().find(|ticket| ticket.key.as_str() == "SYN-1").unwrap().comment_count, 0);
            let tracker = desk.session.as_ref().unwrap().backend.trackers.in_tracker(SHOP, "jira").unwrap();
            let key = TicketKey::parse("SYN-2").unwrap();
            tracker.assign_to_me(&key).unwrap();
            tracker.add_comment(&key, outside).unwrap();
            tracker.add_comment(&TicketKey::parse("SYN-1").unwrap(), inside).unwrap();
            window.click("summary-refresh", cx);
        });
        cx.run_until_parked();
        frame(cx, handle, |window, cx| {
            let desk = desk.read(cx);
            for (key, text) in [("SYN-2", outside), ("SYN-1", inside)] {
                assert!(desk.snapshot.feed.iter().any(|item| item.excerpt == text));
                assert!((0..8).any(|ix| {
                    window
                        .try_find(format!("summary-item-{ix}"))
                        .and_then(|item| item.label().map(str::to_owned))
                        .is_some_and(|label| label.contains(key) && label.contains(text))
                }));
            }
            assert!(desk.tickets.searches.is_empty());
            assert!(window.try_find("tickets-row-SYN-2").is_none());
        });
    }

    fn delayed_views(cx: &mut TestAppContext) -> (AnyWindowHandle, Entity<HjDesk>) {
        delayed_views_with(cx, 0)
    }

    fn delayed_views_with(cx: &mut TestAppContext, extras: usize) -> (AnyWindowHandle, Entity<HjDesk>) {
        use hj_desk_core::fixture;

        let (mut config, mut backend) = crate::demo::build().unwrap();
        let desk = config.desk_mut(SHOP).unwrap();
        desk.views[0].query = "ABC-1".into();
        desk.views[1].query = "ABC-2".into();
        for number in 3..(3 + extras) {
            desk.views.push(View { id: format!("test-{number}"), name: format!("Test {number}"), query: format!("ABC-{number}"), ..desk.views[1].clone() });
        }
        let board = Arc::new(fixture::Tickets::new(vec![
            fixture::ticket("ABC-1", "Mine only", "할 일", None),
            fixture::ticket("ABC-2", "Sprint only", "리뷰 중", Some("Sprint 1")),
        ]));
        let reconnect = backend.reconnect;
        backend.reconnect = Arc::new(move |config| {
            let mut backend = reconnect(config);
            backend.trackers.connect_tracker(SHOP, "jira", Ok(board.clone()));
            backend
        });
        config.save(&backend.config_path).unwrap();
        let (window, desk) = super::super::cache_tests::open_with(cx, config, backend, Duration::ZERO);
        frame(cx, window, |_, cx| desk.update(cx, |desk, _| desk.tickets.search_delay = Duration::from_millis(800)));
        wait_for_first_snapshot(cx, &desk);
        (window, desk)
    }

    #[gpui_kit::test]
    fn prefetched_view_switches_immediately_and_never_searches_again_in_the_fetch(cx: &mut TestAppContext) {
        let (handle, desk) = delayed_views(cx);
        for _ in 0..2 {
            cx.executor().advance_clock(Duration::from_millis(800));
            cx.run_until_parked();
        }
        frame(cx, handle, |window, cx| {
            window.find("tickets-row-ABC-1");
            desk.update(cx, |desk, _| desk.tickets.searches.clear());
            for (index, row) in [(1, "tickets-row-ABC-2"), (0, "tickets-row-ABC-1"), (1, "tickets-row-ABC-2")] {
                desk.update(cx, |desk, cx| desk.switch_ticket_view(index, window, cx));
                window.render_frame(cx);
                assert!(window.find(row).bounds().size.width > px(0.));
                assert!(window.try_find("tickets-loading").is_none());
            }
            assert!(desk.read(cx).tickets.searches.is_empty());
            desk.update(cx, |desk, cx| desk.invalidate_ticket_views(&BTreeSet::from([TrackerSource::new(SHOP, "jira")]), window, cx));
            desk.update(cx, |desk, cx| desk.switch_ticket_view(0, window, cx));
            window.render_frame(cx);
            window.find("tickets-row-ABC-1"); // An old result stays while the Tracker answers.
            assert!(window.try_find("tickets-loading").is_none());
            assert_eq!(desk.read(cx).tickets.searches.iter().filter(|(_, query)| query == "ABC-1").count(), 1);
        });
    }

    #[gpui_kit::test]
    fn a_ticket_move_finishing_on_another_desk_only_renews_the_written_tracker(cx: &mut TestAppContext) {
        use hj_desk_core::{action::Answers, fixture::WORKFLOW};

        let (handle, desk) = delayed_views(cx);
        for _ in 0..2 {
            cx.executor().advance_clock(Duration::from_millis(800));
            cx.run_until_parked();
        }
        let completed = Rc::new(Cell::new(false));
        let moved = WORKFLOW[1].0;
        let key = TicketKey::parse("ABC-1").unwrap();
        frame(cx, handle, |window, cx| {
            desk.update(cx, |desk, cx| {
                let ticket = desk.tickets.all().iter().find(|ticket| ticket.key == key).unwrap().clone();
                let transitions = desk.session.as_ref().unwrap().backend.trackers.in_tracker(SHOP, "jira").unwrap().transitions(&key).unwrap();
                let id = &transitions.iter().find(|transition| transition.to.name == moved).unwrap().id;
                desk.tickets.searches.clear();
                let result = completed.clone();
                desk.invoke_with(
                    Target::Ticket { ticket, transitions: transitions.clone() },
                    &format!("ticket.transition:{id}"),
                    Answers::new(),
                    Some(Box::new(move |_, report, _, _| {
                        assert!(report.ok(), "{:?}", report.failed);
                        result.set(true);
                    })),
                    window,
                    cx,
                );
                // Switch before yielding to the async action, so it cannot finish on Shop.
                desk.switch_desk(PAY, window, cx);
                assert!(!completed.get());
            });
        });
        cx.run_until_parked();
        assert!(completed.get());
        frame(cx, handle, |window, cx| {
            assert!(window.try_find("tickets-cached-age").is_none());
            assert!(desk.read(cx).tickets.searches.is_empty(), "the unrelated Pay tracker must not search");
            desk.update(cx, |desk, cx| desk.switch_desk(SHOP, window, cx));
            window.render_frame(cx);
            window.within("desk-status").find("tickets-cached-age");
            assert!(window.find("tickets-row-ABC-1").label().unwrap().ends_with(WORKFLOW[0].0));
            assert_eq!(desk.read(cx).tickets.searches, [(SHOP.into(), "ABC-1".into())]);
        });
        cx.executor().advance_clock(Duration::from_millis(800));
        cx.run_until_parked();
        frame(cx, handle, |window, _| {
            assert!(window.try_find("tickets-cached-age").is_none());
            assert!(window.find("tickets-row-ABC-1").label().unwrap().ends_with(moved));
        });
    }

    #[gpui_kit::test]
    fn a_queued_view_gets_the_next_slot_without_exceeding_two_searches_per_tracker(cx: &mut TestAppContext) {
        let (handle, desk) = delayed_views_with(cx, 2);
        frame(cx, handle, |window, cx| {
            assert_eq!(desk.read(cx).tickets.views.running.len(), 2);
            assert_eq!(desk.read(cx).tickets.searches.iter().map(|(_, query)| query.as_str()).collect::<Vec<_>>(), ["ABC-1", "ABC-2"]);
            desk.update(cx, |desk, cx| desk.switch_ticket_view(3, window, cx));
        });
        cx.executor().advance_clock(Duration::from_millis(800));
        cx.run_until_parked();
        cx.read(|cx| {
            assert_eq!(desk.read(cx).tickets.views.running.len(), 2);
            assert_eq!(desk.read(cx).tickets.searches.iter().map(|(_, query)| query.as_str()).collect::<Vec<_>>(), ["ABC-1", "ABC-2", "ABC-4", "ABC-3"]);
        });
    }

    #[gpui_kit::test]
    fn cold_view_shows_skeleton_rows_before_the_tracker_answers(cx: &mut TestAppContext) {
        let (handle, desk) = delayed_views(cx);
        frame(cx, handle, |window, cx| {
            desk.update(cx, |desk, cx| desk.switch_ticket_view(1, window, cx));
            window.render_frame(cx);
            assert_eq!(window.find("tickets-loading").label(), Some("Loading tickets"));
            assert!(window.find("tickets-loading").bounds().size.height >= px(5. * ROW_HEIGHT));
            assert!(window.try_find("tickets-row-ABC-2").is_none());
        });
        cx.executor().advance_clock(Duration::from_millis(800));
        cx.run_until_parked();
        frame(cx, handle, |window, _| {
            window.find("tickets-row-ABC-2");
            assert!(window.try_find("tickets-loading").is_none());
        });
    }

    #[gpui_kit::test]
    fn grouping_is_visible_before_save_and_own_settings_events_do_not_reload(cx: &mut TestAppContext) {
        let (handle, desk) = delayed_views(cx);
        cx.executor().advance_clock(Duration::from_millis(800));
        cx.run_until_parked();
        let backend = cx.read(|cx| desk.read(cx).session.as_ref().unwrap().backend.clone());
        frame(cx, handle, |window, cx| {
            window.find("tickets-group-할 일");
            window.click("tickets-group-by-none", cx);
            window.render_frame(cx);
            assert!(window.try_find("tickets-group-할 일").is_none());
            window.find("tickets-row-ABC-1");
        });
        cx.executor().advance_clock(Duration::from_secs(1));
        cx.run_until_parked();
        cx.read(|cx| {
            let desk = desk.read(cx);
            assert!(Arc::ptr_eq(&backend, &desk.session.as_ref().unwrap().backend), "an own write must not reconnect");
            assert_eq!(desk.config_revision, 0, "an own write must not request Reload");
            assert_eq!(Config::load(desk.config_path.as_ref().unwrap()).unwrap().desk(SHOP).unwrap().views[0].group_by, GroupBy::None);
        });
    }

    #[gpui_kit::test]
    fn outside_settings_write_still_reconnects(cx: &mut TestAppContext) {
        let (handle, desk) = delayed_views(cx);
        let (path, backend) = cx.read(|cx| {
            let desk = desk.read(cx);
            (desk.config_path.clone().unwrap(), desk.session.as_ref().unwrap().backend.clone())
        });
        let mut outside = Config::load(&path).unwrap();
        outside.desk_mut(SHOP).unwrap().views[0].name = "Changed outside".into();
        outside.poll_seconds += 5; // A non-View settings change still takes the ordinary Reload path.
        outside.save(&path).unwrap();
        cx.executor().advance_clock(Duration::from_secs(1));
        cx.run_until_parked();
        frame(cx, handle, |window, cx| {
            assert_eq!(window.within("tickets-views").find_by_label("Changed outside").selected(), Some(true));
            assert!(!Arc::ptr_eq(&backend, &desk.read(cx).session.as_ref().unwrap().backend));
        });
    }

    fn click_menu(window: &mut Window, label: &str, cx: &mut App) {
        let mut menu = window.within("popup-menu");
        let item = menu.find_by_label(label);
        menu.click(item.path().last().unwrap().clone(), cx);
    }

    #[gpui_kit::test]
    fn view_creation_plus_stays_at_the_right_of_the_ticket_tabs(cx: &mut TestAppContext) {
        let (handle, _) = demo(cx);
        frame(cx, handle, |window, _| {
            let header = window.find("tickets-header").bounds();
            let plus = window.find("tickets-view-add").bounds();
            let sprint = window.within("tickets-views").find_by_label("Sprint").bounds();
            assert!(sprint.right() <= plus.left());
            assert!(plus.right() <= header.right() && header.right() - plus.right() <= px(16.));
            assert!(header.top() <= plus.top() && plus.bottom() <= header.bottom());
            assert_eq!(plus.center().y, header.center().y);
            assert!((plus.center().y - sprint.center().y).abs() <= px(1.));
        });
    }

    #[gpui_kit::test]
    fn view_creation_query_preview_and_add_select_the_new_tab(cx: &mut TestAppContext) {
        let (handle, _) = demo(cx);
        frame(cx, handle, |window, cx| window.click("tickets-view-add", cx));
        frame(cx, handle, |window, cx| click_menu(window, "Write a query…", cx));
        cx.run_until_parked();
        frame(cx, handle, |window, cx| {
            window.click("view-field-name", cx);
            window.input("All payment tickets", cx);
            window.click("view-query-field", cx);
            window.input("PAY", cx);
            window.render_frame(cx);
            window.click("view-form-test", cx);
        });
        cx.run_until_parked();
        frame(cx, handle, |window, cx| {
            assert_eq!(window.find("view-test-count").label(), Some("3 tickets"));
            window.click("view-form-submit", cx);
        });
        cx.run_until_parked();
        cx.executor().advance_clock(Duration::from_secs(1));
        cx.run_until_parked();
        frame(cx, handle, |window, cx| {
            assert!(!window.has_active_dialog(cx));
            assert_eq!(window.within("tickets-views").find_by_label("All payment tickets").selected(), Some(true));
            window.find("tickets-row-PAY-21");
        });
    }

    #[gpui_kit::test]
    fn view_creation_applies_an_external_write_before_the_tracker_answers(cx: &mut TestAppContext) {
        let (handle, desk) = delayed_views(cx);
        let (send, receive) = smol::channel::bounded(1);
        let (path, backend) = frame(cx, handle, |window, cx| {
            desk.update(cx, |desk, cx| {
                desk.config_watch = None;
                desk.config_watch_input = Some(receive);
                desk.watch_config(window, cx);
                (desk.config_path.clone().unwrap(), desk.session.as_ref().unwrap().backend.clone())
            })
        });
        let args = ["view", "add", "--new", "--desk", SHOP, "--name", "Outside", "--query", "ABC-2"].map(str::to_owned);
        hj_desk_core::cli::run(&args, &path).unwrap();
        send.try_send(()).unwrap();
        cx.run_until_parked();
        frame(cx, handle, |window, cx| {
            assert_eq!(window.within("tickets-views").find_by_label("Outside").selected(), Some(true));
            window.find("tickets-loading");
            assert!(window.try_find("tickets-row-ABC-2").is_none());
            let desk = desk.read(cx);
            assert!(Arc::ptr_eq(&backend, &desk.session.as_ref().unwrap().backend));
            assert_eq!(desk.config_revision, 1);
            assert_eq!(desk.refresh_revision(RefreshKind::Reload), 1);
            assert_eq!(desk.refresh_revision(RefreshKind::Fetch), 0);
            assert_eq!(desk.refresh_revision(RefreshKind::Keep), 0);
        });
        for _ in 0..2 {
            cx.executor().advance_clock(Duration::from_millis(800));
            cx.run_until_parked();
        }
        frame(cx, handle, |window, _| {
            window.find("tickets-row-ABC-2");
            assert!(window.try_find("tickets-loading").is_none());
        });
    }

    fn right_click_view(window: &mut Window, label: &str, cx: &mut App) {
        let mut views = window.within("tickets-views");
        let id = views.find_by_label(label).path().last().unwrap().clone();
        views.right_click(id, cx);
    }

    #[gpui_kit::test]
    fn view_edit_from_an_inactive_tab_replaces_only_its_cached_query(cx: &mut TestAppContext) {
        let (handle, desk) = delayed_views(cx);
        for _ in 0..2 {
            cx.executor().advance_clock(Duration::from_millis(800));
            cx.run_until_parked();
        }
        let (path, mut before) = frame(cx, handle, |window, cx| {
            window.find("tickets-row-ABC-1");
            let path = desk.update(cx, |desk, _| {
                desk.config_watch = None; // A local edit must refresh without a filesystem notification.
                desk.tickets.searches.clear();
                desk.config_path.clone().unwrap()
            });
            let before = Config::load(&path).unwrap();
            assert_eq!(window.within("tickets-views").find_by_label("Mine").selected(), Some(true));
            right_click_view(window, "Sprint", cx);
            (path, before)
        });
        frame(cx, handle, |window, cx| {
            let menu = window.within("popup-menu");
            assert!(menu.find_by_label("Edit query…").bounds().top() < menu.find_by_label("Rename…").bounds().top());
            click_menu(window, "Edit query…", cx);
        });
        frame(cx, handle, |window, cx| {
            assert_eq!(window.find("view-field-name").value(), Some("Sprint"));
            assert_eq!(window.within("view-query-field").find_by_label("JQL").value(), Some("ABC-2"));
            assert_eq!(window.find("view-form-submit").label(), Some("Save"));
            window.click("view-query-field", cx);
            window.press(if cfg!(target_os = "macos") { "cmd-a" } else { "ctrl-a" }, cx);
            window.input("ABC-1", cx);
            window.render_frame(cx);
            window.click("view-form-test", cx);
        });
        cx.run_until_parked();
        before.desk_mut(SHOP).unwrap().views[0].name = "My work (external)".into();
        before.save(&path).unwrap();
        frame(cx, handle, |window, cx| {
            assert_eq!(window.find("view-test-count").label(), Some("1 tickets"));
            window.click("view-form-submit", cx);
        });
        cx.run_until_parked();
        frame(cx, handle, |window, cx| {
            assert!(!window.has_active_dialog(cx));
            let tabs = window.within("tickets-views");
            let mine = tabs.find_by_label("My work (external)");
            let sprint = tabs.find_by_label("Sprint");
            assert!(mine.bounds().left() < sprint.bounds().left());
            assert_eq!(sprint.selected(), Some(true));
            window.find("tickets-loading");
            assert!(window.try_find("tickets-row-ABC-2").is_none());
            assert_eq!(desk.read(cx).tickets.searches, [(SHOP.into(), "ABC-1".into())]);
        });
        let mut expected = before;
        expected.desk_mut(SHOP).unwrap().views[1].query = "ABC-1".into();
        assert_eq!(Config::load(&path).unwrap(), expected, "editing must preserve the stable id and all other settings");
        cx.executor().advance_clock(Duration::from_millis(800));
        cx.run_until_parked();
        frame(cx, handle, |window, _| {
            window.find("tickets-row-ABC-1");
            assert!(window.try_find("tickets-row-ABC-2").is_none());
        });
    }

    #[gpui_kit::test]
    fn view_edit_rejects_a_concurrent_change_to_the_same_view(cx: &mut TestAppContext) {
        let (handle, desk) = delayed_views(cx);
        let path = frame(cx, handle, |window, cx| {
            let path = desk.update(cx, |desk, _| {
                desk.config_watch = None; // The save itself must compare with the latest disk value.
                desk.config_path.clone().unwrap()
            });
            right_click_view(window, "Sprint", cx);
            path
        });
        frame(cx, handle, |window, cx| click_menu(window, "Edit query…", cx));
        frame(cx, handle, |window, cx| {
            assert_eq!(window.find("view-field-name").value(), Some("Sprint"));
            window.click("view-field-name", cx);
            window.press(if cfg!(target_os = "macos") { "cmd-a" } else { "ctrl-a" }, cx);
            window.input("My sprint", cx);
        });
        let mut concurrent = Config::load(&path).unwrap();
        concurrent.desk_mut(SHOP).unwrap().views[1].query = "ABC-1".into();
        concurrent.save(&path).unwrap();
        frame(cx, handle, |window, cx| {
            assert_ne!(window.find("view-form-submit").disabled(), Some(true));
            window.click("view-form-submit", cx);
        });
        cx.run_until_parked();
        let saved = Config::load(&path).unwrap();
        assert_eq!(saved.desk(SHOP).unwrap().views[1], concurrent.desk(SHOP).unwrap().views[1], "a stale edit must not overwrite the newer query");
        frame(cx, handle, |window, cx| {
            assert!(window.has_active_dialog(cx));
            assert_eq!(window.find("view-field-name").value(), Some("My sprint"));
            assert_eq!(window.find("view-form-error").label(), Some("This View changed on disk; reopen it to edit the latest settings"));
            window.click("view-form-cancel", cx);
        });
        frame(cx, handle, |window, cx| right_click_view(window, "Sprint", cx));
        frame(cx, handle, |window, cx| click_menu(window, "Edit query…", cx));
        frame(cx, handle, |window, _| assert_eq!(window.within("view-query-field").find_by_label("JQL").value(), Some("ABC-1")));
    }

    #[gpui_kit::test]
    fn view_edit_plus_opens_the_active_view_and_cancel_preserves_it(cx: &mut TestAppContext) {
        let (handle, desk) = delayed_views(cx);
        let path = frame(cx, handle, |window, cx| {
            desk.update(cx, |desk, cx| {
                desk.switch_ticket_view(1, window, cx);
                desk.config_path.clone().unwrap()
            })
        });
        let before = Config::load(&path).unwrap();
        frame(cx, handle, |window, cx| window.click("tickets-view-add", cx));
        frame(cx, handle, |window, cx| click_menu(window, "Edit \"Sprint\" query…", cx));
        frame(cx, handle, |window, cx| {
            assert_eq!(window.find("view-field-name").value(), Some("Sprint"));
            assert_eq!(window.within("view-query-field").find_by_label("JQL").value(), Some("ABC-2"));
            let expected = GROUPS.iter().find(|(group, ..)| *group == before.desk(SHOP).unwrap().views[1].group_by).unwrap().2;
            assert_eq!(window.find("view-field-group").value(), Some(expected));
            let select_all = if cfg!(target_os = "macos") { "cmd-a" } else { "ctrl-a" };
            window.click("view-field-name", cx);
            window.press(select_all, cx);
            window.press("backspace", cx);
            window.render_frame(cx);
            assert_eq!(window.find("view-form-submit").disabled(), Some(true));
            window.input("Edited name", cx);
            window.render_frame(cx);
            assert_ne!(window.find("view-form-submit").disabled(), Some(true));
            window.click("view-query-field", cx);
            window.press(select_all, cx);
            window.press("backspace", cx);
            window.render_frame(cx);
            assert_eq!(window.find("view-form-submit").disabled(), Some(true));
            assert_eq!(window.find("view-form-test").disabled(), Some(true));
            window.click("view-form-cancel", cx);
            assert!(!window.has_active_dialog(cx));
        });
        assert_eq!(Config::load(&path).unwrap(), before);
    }

    #[gpui_kit::test]
    fn view_creation_context_edits_persist_and_keep_or_replace_the_selection(cx: &mut TestAppContext) {
        let (handle, desk) = demo(cx);
        let (send, receive) = smol::channel::bounded(1);
        let path = frame(cx, handle, |window, cx| {
            desk.update(cx, |desk, cx| {
                desk.config_watch = None;
                desk.config_watch_input = Some(receive);
                desk.watch_config(window, cx);
                desk.switch_ticket_view(1, window, cx);
                desk.config_path.clone().unwrap()
            })
        });
        let publish = |cx: &mut TestAppContext, names: &[&str], selected: &str| {
            cx.run_until_parked();
            let config = Config::load(&path).unwrap();
            let saved: Vec<_> = config.desk(SHOP).unwrap().views.iter().map(|view| view.name.as_str()).collect();
            assert_eq!(saved, names);
            send.try_send(()).unwrap();
            cx.run_until_parked();
            frame(cx, handle, |window, _| {
                let tabs = window.within("tickets-views");
                for &name in names {
                    assert_eq!(tabs.find_by_label(name).selected(), Some(name == selected));
                }
                for pair in names.windows(2) {
                    assert!(tabs.find_by_label(pair[0]).bounds().left() < tabs.find_by_label(pair[1]).bounds().left());
                }
            });
        };

        frame(cx, handle, |window, cx| right_click_view(window, "Sprint", cx));
        frame(cx, handle, |window, cx| click_menu(window, "Rename…", cx));
        frame(cx, handle, |window, _| assert_eq!(window.find("view-rename-name").value(), Some("Sprint")));
        #[cfg(target_os = "macos")]
        let select_all = "cmd-a";
        #[cfg(not(target_os = "macos"))]
        let select_all = "ctrl-a";
        frame(cx, handle, |window, cx| {
            window.click("view-rename-name", cx);
            window.dispatch_keystroke(gpui_kit::Keystroke::parse(select_all).unwrap(), cx);
            window.input("Current sprint", cx);
            window.render_frame(cx);
            window.click("view-rename-submit", cx);
        });
        publish(cx, &["Mine", "Current sprint"], "Current sprint");

        frame(cx, handle, |window, cx| right_click_view(window, "Current sprint", cx));
        frame(cx, handle, |window, cx| click_menu(window, "Move left", cx));
        publish(cx, &["Current sprint", "Mine"], "Current sprint");

        frame(cx, handle, |window, cx| right_click_view(window, "Current sprint", cx));
        frame(cx, handle, |window, cx| click_menu(window, "Delete view…", cx));
        frame(cx, handle, |window, cx| window.click("view-delete-submit", cx));
        publish(cx, &["Mine"], "Mine");
        frame(cx, handle, |window, _| assert!(window.within("tickets-views").try_find_by_label("Current sprint").is_none()));
    }

    #[gpui_kit::test]
    fn view_tab_menus_share_the_painted_config_with_long_queries(cx: &mut TestAppContext) {
        let (handle, desk) = demo(cx);
        frame(cx, handle, |window, cx| {
            desk.update(cx, |desk, cx| {
                let config = Arc::make_mut(&mut desk.session.as_mut().unwrap().config);
                for (index, view) in config.desk_mut(SHOP).unwrap().views.iter_mut().enumerate() {
                    view.query = format!("project = ABC AND text ~ \"{}{index}\"", "query ".repeat(8192));
                }
                cx.notify();
            });
            for _ in 0..3 {
                window.render_frame(cx);
                desk.update(cx, |desk, cx| {
                    let config = desk.presentation_config().unwrap();
                    let refs = Arc::strong_count(config);
                    let tabs = desk.view_tab_menu(TabBar::new("view-menu-snapshot-test"), cx);
                    assert_eq!(Arc::strong_count(config), refs + 1, "menu must retain the painted config, not duplicate its queries");
                    drop(tabs);
                    assert_eq!(Arc::strong_count(config), refs);
                });
            }
            right_click_view(window, "Sprint", cx);
        });
        frame(cx, handle, |window, cx| {
            let menu = window.within("popup-menu");
            assert_ne!(menu.find_by_label("Move left").disabled(), Some(true));
            assert_eq!(menu.find_by_label("Move right").disabled(), Some(true));
            click_menu(window, "Rename…", cx);
        });
        frame(cx, handle, |window, _| assert_eq!(window.find("view-rename-name").value(), Some("Sprint")));
    }

    #[gpui_kit::test]
    fn view_creation_cannot_delete_the_last_view(cx: &mut TestAppContext) {
        let (handle, desk) = demo(cx);
        frame(cx, handle, |window, cx| desk.update(cx, |desk, cx| desk.switch_desk(PAY, window, cx)));
        cx.run_until_parked();
        frame(cx, handle, |window, cx| right_click_view(window, "Payments", cx));
        frame(cx, handle, |window, _| assert_eq!(window.within("popup-menu").find_by_label("Delete view…").disabled(), Some(true)));
    }

    #[gpui_kit::test]
    fn view_creation_asking_an_agent_starts_one_hc_agent_with_a_read_only_task(cx: &mut TestAppContext) {
        let (handle, desk) = demo(cx);
        let (send, receive) = smol::channel::bounded(1);
        let runner = frame(cx, handle, |window, cx| {
            desk.update(cx, |desk, cx| {
                desk.config_watch = None;
                desk.config_watch_input = Some(receive);
                desk.watch_config(window, cx);
                desk.session.as_ref().unwrap().backend.demo_runner.as_ref().unwrap().clone()
            })
        });
        frame(cx, handle, |window, cx| window.click("tickets-view-add", cx));
        frame(cx, handle, |window, cx| click_menu(window, "Make with an agent in Herdr…", cx));
        cx.run_until_parked();
        frame(cx, handle, |window, cx| {
            window.click("view-ask-field", cx);
            window.input("Open bugs assigned to me", cx);
            window.render_frame(cx);
            window.click("view-ask-submit", cx);
        });
        cx.run_until_parked();
        let commands = runner.commands();
        let label = format!("{}={SHOP}", hj_desk_core::herdr::VIEW_LABEL);
        let starts: Vec<_> = commands.iter().filter(|cmd| cmd.program == "hc" && cmd.args.contains(&label)).collect();
        assert_eq!(starts.len(), 1);
        let args = &starts[0].args;
        assert_eq!(&args[..4], &["run", "--bg", "--json", "--no-parent"]);
        let [tools, bash, mcp, permission, mode, allowed, test, add, separator, task] = &args[args.len() - 10..] else {
            panic!("expected the Claude View agent guard");
        };
        assert_eq!(
            [tools, bash, mcp, permission, mode, allowed, separator],
            ["--tools", "Bash", "--strict-mcp-config", "--permission-mode", "dontAsk", "--allowedTools", "--"]
        );
        for (rule, suffix) in [(test, "view test *)"), (add, "view add --new *)")] {
            assert!(rule.starts_with("Bash(") && rule.ends_with(suffix));
        }
        assert!(task.contains("Read only. Never create, edit, move, assign or comment on a ticket"));
        assert!(task.contains("Use no tracker tool or connector of your own"));
        frame(cx, handle, |window, cx| {
            assert!(!window.has_active_dialog(cx));
            assert_eq!(window.find("tickets-view-pending-text").label(), Some("Making “Open bugs assigned to me” in Herdr"));
            assert_ne!(window.find("tickets-view-agent").disabled(), Some(true));
        });
        send.try_send(()).unwrap();
        cx.run_until_parked();
        frame(cx, handle, |window, _| {
            assert_eq!(window.within("tickets-views").find_by_label("My agent view").selected(), Some(true));
            assert!(window.try_find("tickets-view-pending").is_none());
        });
    }

    #[gpui_kit::test]
    fn view_creation_dismisses_a_stopped_agent_without_a_view(cx: &mut TestAppContext) {
        let (handle, desk) = demo(cx);
        let (path, runner) = cx.read(|cx| {
            let desk = desk.read(cx);
            (desk.config_path.clone().unwrap(), desk.session.as_ref().unwrap().backend.demo_runner.as_ref().unwrap().clone())
        });
        let saved = Config::load(&path).unwrap();
        runner.skip_view_write();
        frame(cx, handle, |window, cx| window.click("tickets-view-add", cx));
        frame(cx, handle, |window, cx| click_menu(window, "Make with an agent in Herdr…", cx));
        frame(cx, handle, |window, cx| {
            window.click("view-ask-field", cx);
            window.input("Find open bugs", cx);
            window.render_frame(cx);
            window.click("view-ask-submit", cx);
        });
        cx.run_until_parked();
        let address = frame(cx, handle, |window, cx| {
            assert_eq!(window.find("tickets-view-pending-text").label(), Some("Making “Find open bugs” in Herdr"));
            assert!(window.try_find("tickets-view-pending-dismiss").is_none());
            desk.read(cx)
                .snapshot
                .terminals
                .iter()
                .find(|terminal| terminal.labels.get(hj_desk_core::herdr::VIEW_LABEL).is_some_and(|name| name == SHOP))
                .unwrap()
                .address
                .clone()
        });
        runner.emit(serde_json::json!({"method":"event","params":{
            "type":"status","terminal":address,"data":{"status":{"app":"claude","state":"done"}}
        }}));
        cx.run_until_parked();
        frame(cx, handle, |window, cx| {
            assert_eq!(window.find("tickets-view-pending-text").label(), Some("Agent stopped without a view"));
            window.click("tickets-view-pending-dismiss", cx);
        });
        frame(cx, handle, |window, _| {
            assert!(window.try_find("tickets-view-pending").is_none());
            assert_eq!(window.within("tickets-views").find_by_label("Mine").selected(), Some(true));
        });
        assert_eq!(Config::load(&path).unwrap().desk(SHOP).unwrap().views, saved.desk(SHOP).unwrap().views);
    }

    #[gpui_kit::test]
    fn a_desk_tab_shows_its_own_views_and_tickets(cx: &mut TestAppContext) {
        let (handle, desk) = demo(cx);
        frame(cx, handle, |window, _| {
            window.find("tickets-row-ABC-134");
            let views = window.within("tickets-views");
            assert_eq!(views.find_by_label("Mine").selected(), Some(true));
            assert_eq!(views.find_by_label("Sprint").selected(), Some(false));
        });
        frame(cx, handle, |window, cx| desk.update(cx, |desk, cx| desk.switch_desk(PAY, window, cx)));
        cx.run_until_parked();
        frame(cx, handle, |window, _| {
            for key in ["PAY-21", "PAY-22", "PAY-19"] {
                window.find(format!("tickets-row-{key}"));
            }
            assert!(window.try_find("tickets-row-ABC-134").is_none());
            assert_eq!(window.within("tickets-views").find_by_label("Payments").selected(), Some(true));
            assert!(window.within("tickets-views").try_find_by_label("Sprint").is_none());
        });
    }

    #[gpui_kit::test]
    fn returning_to_a_tab_keeps_visible_rows_before_the_reload(cx: &mut TestAppContext) {
        let (handle, desk) = demo(cx);
        frame(cx, handle, |window, cx| desk.update(cx, |desk, cx| desk.switch_ticket_view(1, window, cx)));
        cx.run_until_parked();
        frame(cx, handle, |window, cx| {
            window.press("cmd-f", cx);
            window.input("sprint", cx);
        });
        cx.run_until_parked();
        frame(cx, handle, |window, cx| {
            assert_eq!(desk.read(cx).ui.filter, "sprint");
            window.click("tickets-group-Sprint 41", cx);
            window.click("tickets-row-ABC-140", cx);
        });
        frame(cx, handle, |window, cx| {
            let pane = window.find("tickets-pane").bounds();
            let list = window.find("tickets-list").bounds();
            let x = pane.center().x;
            window.drag(point(x, pane.bottom()), point(x, list.top() + BULK_BAR_H.to_pixels(window.rem_size()) + px(48.)), cx);
        });
        let before = |desk: &HjDesk| desk.tickets.tab.scroll.0.borrow().base_handle.offset().y;
        let mut scroll = px(0.);
        frame(cx, handle, |window, cx| {
            window.scroll("tickets-list", ScrollDelta::Pixels(point(px(0.), px(-24.))), cx);
            window.render_frame(cx);
            scroll = before(desk.read(cx));
            assert!(scroll < px(0.), "the test viewport must scroll");
            desk.update(cx, |desk, cx| desk.switch_desk(PAY, window, cx));
            assert!(desk.read(cx).selected_ticket_target().is_none());
            assert_eq!(desk.read(cx).filter.read(cx).value().as_ref(), "");
        });
        cx.run_until_parked();
        frame(cx, handle, |window, cx| {
            window.press("cmd-f", cx);
            window.input("vat", cx);
        });
        cx.run_until_parked();
        frame(cx, handle, |window, cx| {
            assert_eq!(desk.read(cx).ui.filter, "vat");
            desk.update(cx, |desk, cx| desk.switch_desk(SHOP, window, cx));
            window.render_frame(cx);
            // No executor turn has published a fresh result yet.
            let desk = desk.read(cx);
            assert!(desk.tickets.views.running.is_empty(), "switching to a prefetched View does not search");
            assert_eq!(desk.filter.read(cx).value().as_ref(), "sprint");
            assert_eq!(desk.ui.selected, Some(Selection::TicketRow { key: TicketKey::parse("ABC-140").unwrap(), source: TrackerSource::new(SHOP, "jira") }));
            assert_eq!(window.within("tickets-views").find_by_label("Sprint").selected(), Some(true));
            assert_eq!(desk.tickets.tab.by, Some(GroupBy::Sprint));
            assert!(desk.tickets.tab.collapsed.contains("Sprint 41"));
            assert_eq!(before(desk), scroll);
            window.find("tickets-list");
            let Some(Target::Ticket { ticket, .. }) = desk.selected_ticket_target() else { panic!("the selection must survive") };
            assert_eq!(ticket.key.as_str(), "ABC-140");
        });
        frame(cx, handle, |window, cx| {
            desk.update(cx, |desk, cx| desk.switch_desk(PAY, window, cx));
            assert_eq!(desk.read(cx).filter.read(cx).value().as_ref(), "vat");
            assert!(desk.read(cx).selected_ticket_target().is_none());
        });
    }

    #[gpui_kit::test]
    fn explicit_refresh_searches_every_view_shown_desk_first(cx: &mut TestAppContext) {
        let (handle, desk) = demo(cx);
        frame(cx, handle, |window, cx| desk.update(cx, |desk, cx| desk.switch_desk(PAY, window, cx)));
        cx.run_until_parked();
        frame(cx, handle, |window, cx| {
            desk.update(cx, |desk, _| desk.tickets.searches.clear());
            window.press("cmd-r", cx);
        });
        cx.run_until_parked();
        cx.read(|cx| {
            let desk = desk.read(cx);
            let searches = &desk.tickets.searches;
            assert_eq!(searches.len(), 3);
            assert_eq!(searches[0], (PAY.to_owned(), "PAY".to_owned()));
            assert!(searches[1..].iter().all(|(desk, _)| desk == SHOP));
            let session = desk.session.as_ref().unwrap();
            for desk in &session.config.desks {
                let cache = crate::model::load_cache(&session.backend.state_dir, &session.config, desk).unwrap();
                assert_eq!(cache.data.ticket_views.len(), desk.views.len());
                assert!(desk.views.iter().all(|view| cache.data.ticket_views.contains_key(&view.id)));
            }
        });
    }

    #[gpui_kit::test]
    fn a_tab_without_a_tracker_offers_its_own_jira_connection(cx: &mut TestAppContext) {
        let (handle, desk) = demo(cx);
        let path = cx.read(|cx| desk.read(cx).config_path.clone().unwrap());
        let mut config = Config::load(&path).unwrap();
        config.desk_mut(PAY).unwrap().remove_tracker("jira").unwrap();
        config.save(&path).unwrap();
        cx.executor().advance_clock(Duration::from_secs(1));
        cx.run_until_parked();
        frame(cx, handle, |window, cx| desk.update(cx, |desk, cx| desk.switch_desk(PAY, window, cx)));
        frame(cx, handle, |window, cx| {
            let refresh = window.find("tickets-refresh");
            assert_eq!(refresh.label(), Some("Refresh tickets"));
            assert_eq!(refresh.disabled(), Some(true));
            let connect = window.within("tickets-connect");
            assert_eq!(connect.find("tickets-connect-message").label(), Some("No tracker is connected to Pay"));
            let command = connect.find("tickets-connect-command").bounds();
            let copy = connect.find("tickets-copy-token-command").bounds();
            assert!((command.center().y - copy.center().y).abs() <= px(2.), "the command and Copy must stay on the same row");
            assert!(command.right() <= copy.left() && copy.right() <= window.find("tickets-connect").bounds().right());
            assert!(window.try_find("tickets-list").is_none());
            window.click("tickets-copy-token-command", cx);
            let copied = cx.read_from_clipboard().and_then(|item| item.text()).unwrap();
            assert_eq!(copied, Token { name: JIRA_API_TOKEN.into(), found: false }.add_command());
            window.click("tickets-connect-jira", cx);
            window.render_frame(cx);
            window.find("settings-draft");
        });
    }

    #[gpui_kit::test]
    fn an_empty_view_reports_a_project_problem_in_its_desk_by_accessible_name(cx: &mut TestAppContext) {
        use hj_desk_core::config::Project;

        const EMPTY: &str = "No tickets in this view";
        const REASON: &str = "example.atlassian.net has no project OPS, or this account cannot see it";

        let (handle, desk) = demo(cx);
        let path = cx.read(|cx| desk.read(cx).config_path.clone().unwrap());
        let mut config = Config::load(&path).unwrap();
        let configured = config.desk_mut(PAY).unwrap();
        configured.projects.push(Project { key: "OPS".into(), tracker: configured.views[0].tracker.clone(), ..Project::default() });
        configured.views[0].query = "project = OPS".into();
        config.save(&path).unwrap();
        cx.executor().advance_clock(Duration::from_secs(1));
        cx.run_until_parked();
        frame(cx, handle, |window, cx| desk.update(cx, |desk, cx| desk.switch_desk(PAY, window, cx)));
        cx.run_until_parked();
        frame(cx, handle, |window, cx| {
            desk.update(cx, |desk, cx| {
                Arc::make_mut(&mut desk.snapshot).status_problems.insert("ABC".into(), "Unrelated workflow error".into());
                cx.notify();
            });
            window.render_frame(cx);
            let pane = window.within("tickets-pane");
            pane.find_by_label(EMPTY);
            assert!(pane.try_find_by_label("Open settings").is_none());
        });
        frame(cx, handle, |window, cx| {
            desk.update(cx, |desk, cx| {
                Arc::make_mut(&mut desk.snapshot).status_problems.insert("OPS".into(), REASON.into());
                cx.notify();
            });
            window.render_frame(cx);
            let mut pane = window.within("tickets-pane");
            pane.find_by_label(REASON);
            assert!(pane.try_find_by_label(EMPTY).is_none());
            let settings = pane.find_by_label("Open settings");
            pane.click(settings.path().last().unwrap().clone(), cx);
            window.render_frame(cx);
            assert_eq!(window.find("settings-desk").value(), Some(PAY));
            window.find("settings-connect-jira");
        });
    }

    #[gpui_kit::test]
    fn ticket_actions_get_the_workflow_of_the_ticket_key_project(cx: &mut TestAppContext) {
        let (handle, desk) = demo(cx);
        for (tab, key, expected) in [
            (SHOP, "ABC-134", &["진행 중", "리뷰 중", "dev 반영", "완료"][..]),
            (SHOP, "PAY-21", &["진행 중", "QA", "완료"][..]),
            (PAY, "PAY-21", &["진행 중", "QA", "완료"][..]),
        ] {
            frame(cx, handle, |window, cx| desk.update(cx, |desk, cx| desk.switch_desk(tab, window, cx)));
            cx.run_until_parked();
            frame(cx, handle, |window, cx| window.right_click(format!("tickets-row-{key}"), cx));
            cx.run_until_parked();
            frame(cx, handle, |window, cx| {
                window.within("popup-menu").find_by_label("Status");
                let pane = &desk.read(cx).tickets;
                let ticket = pane.all().iter().find(|ticket| ticket.key.as_str() == key).unwrap();
                let Some(Target::Ticket { transitions, .. }) = pane.cached_target(ticket) else { panic!("the workflow must be loaded") };
                assert_eq!(transitions.iter().map(|transition| transition.name.as_str()).collect::<Vec<_>>(), expected);
                window.press("escape", cx);
            });
        }
    }

    #[gpui_kit::test]
    fn configured_tabs_run_their_own_queries(cx: &mut TestAppContext) {
        let (handle, desk) = demo(cx);
        let path = cx.read(|cx| desk.read(cx).config_path.clone().unwrap());
        let args = ["view", "add", "--desk", SHOP, "--id", "sprint", "--name", "Sprint", "--query", "PAY", "--group-by", "sprint"].map(str::to_owned);
        hj_desk_core::cli::run(&args, &path).unwrap();
        cx.executor().advance_clock(Duration::from_secs(1));
        cx.run_until_parked();
        frame(cx, handle, |window, cx| {
            window.find("tickets-row-ABC-134");
            let mut tabs = window.within("tickets-views");
            assert_eq!(tabs.find_by_label("Mine").selected(), Some(true));
            let sprint = tabs.find_by_label("Sprint");
            tabs.click(sprint.path().last().unwrap().clone(), cx);
        });
        cx.run_until_parked();
        frame(cx, handle, |window, _| {
            assert_eq!(window.within("tickets-views").find_by_label("Sprint").selected(), Some(true));
            window.find("tickets-row-PAY-22");
            assert!(window.try_find("tickets-row-ABC-134").is_none());
        });
    }

    #[gpui_kit::test]
    fn grouping_counts_fold_and_persist(cx: &mut TestAppContext) {
        let (handle, desk) = demo(cx);
        let path = cx.read(|cx| desk.read(cx).config_path.clone().unwrap());
        frame(cx, handle, |window, cx| {
            let group = window.find("tickets-group-할 일");
            assert_eq!(group.bounds().size.height, px(ROW_HEIGHT));
            assert_eq!(group.label(), Some("Collapse 할 일, 3 tickets"));
            window.click("tickets-group-할 일", cx);
            assert!(window.try_find("tickets-row-ABC-134").is_none());
            window.click("tickets-group-by-sprint", cx);
        });
        cx.run_until_parked();
        let config = Config::load(&path).unwrap();
        assert_eq!(config.desk(SHOP).unwrap().views.iter().find(|view| view.id == "mine").unwrap().group_by, GroupBy::Sprint);
        assert_eq!(config.desk(PAY).unwrap().views[0].group_by, GroupBy::Status);
        cx.executor().advance_clock(Duration::from_secs(1));
        cx.run_until_parked();
        frame(cx, handle, |window, _| {
            window.find("tickets-group-Sprint 42");
            window.find("tickets-row-ABC-134");
            assert!(window.try_find("tickets-group-할 일").is_none());
        });
    }

    #[gpui_kit::test]
    fn s135_sprint_status_uses_a_fifteen_pixel_outline(cx: &mut TestAppContext) {
        let (handle, _) = demo(cx);
        frame(cx, handle, |window, cx| {
            let mut tabs = window.within("tickets-views");
            let sprint = tabs.find_by_label("Sprint");
            tabs.click(sprint.path().last().unwrap().clone(), cx);
        });
        cx.run_until_parked();
        frame(cx, handle, |window, cx| {
            let scale = window.scale_factor();
            let label = window.within("tickets-row-ABC-136").find("tickets-row-status").bounds().scale(scale);
            assert!(
                window.painted_quads().iter().any(|quad| {
                    let bounds = quad.bounds;
                    bounds.size.height == CHIP_H.to_pixels(window.rem_size()).scale(scale)
                        && bounds.left() <= label.left()
                        && bounds.right() >= label.right()
                        && bounds.center().y == label.center().y
                        && quad.border_color == cx.theme().info
                        && quad.background.is_transparent()
                }),
                "Sprint status should be a 15 px outline, not a filled PR-style chip"
            );
        });
    }

    #[gpui_kit::test]
    fn status_grouping_leaves_more_title_room_and_sprint_groups_show_their_mix(cx: &mut TestAppContext) {
        let (handle, _desk) = demo(cx);
        let mut status_width = px(0.);
        let statuses = ["할 일", "진행 중", "리뷰 중", "dev 반영", "완료"];
        let sprints =
            [("Sprint 41", "0 to do, 1 in progress, 1 done"), ("Sprint 42", "3 to do, 2 in progress, 0 done"), ("No sprint", "0 to do, 2 in progress, 0 done")];
        frame(cx, handle, |window, cx| {
            assert_eq!(window.find("tickets-row-ABC-134").label(), Some("ABC-134: Fix login redirect loop, 할 일"));
            assert!(window.within("tickets-row-ABC-134").try_find("tickets-row-status").is_none());
            for title in &statuses[..3] {
                let dot = window.find(SharedString::from(format!("tickets-group-dot-{title}"))).bounds();
                assert_eq!((dot.size.width, dot.size.height), (px(8.), px(8.)));
            }
            let group = window.find("tickets-group-할 일");
            assert_eq!(group.label(), Some("Collapse 할 일, 3 tickets"));
            assert_eq!(group.bounds().size.height, px(ROW_HEIGHT));
            status_width = window.within("tickets-row-ABC-136").find("tickets-summary").bounds().size.width;
            for (title, _) in sprints {
                assert!(window.try_find(SharedString::from(format!("tickets-group-bar-{title}"))).is_none());
            }
            // The last groups can be outside the virtualized viewport when the PR pane is open.
            window.scroll("tickets-list", ScrollDelta::Pixels(point(px(0.), px(-1000.))), cx);
            window.render_frame(cx);
            for title in &statuses[3..] {
                let dot = window.find(SharedString::from(format!("tickets-group-dot-{title}"))).bounds();
                assert_eq!((dot.size.width, dot.size.height), (px(8.), px(8.)));
            }
            window.scroll("tickets-list", ScrollDelta::Pixels(point(px(0.), px(1000.))), cx);
            window.click("tickets-group-by-sprint", cx);
        });
        cx.run_until_parked();
        cx.executor().advance_clock(Duration::from_secs(1));
        cx.run_until_parked();
        frame(cx, handle, |window, cx| {
            assert_eq!(window.within("tickets-row-ABC-134").find("tickets-row-status").label(), Some("할 일"));
            assert!(window.within("tickets-row-ABC-136").find("tickets-summary").bounds().size.width < status_width);
            for title in statuses {
                assert!(window.try_find(SharedString::from(format!("tickets-group-dot-{title}"))).is_none());
            }
            for (title, label) in sprints {
                let id = SharedString::from(format!("tickets-group-bar-{title}"));
                if window.try_find(id.clone()).is_none() {
                    window.scroll("tickets-list", ScrollDelta::Pixels(point(px(0.), px(-1000.))), cx);
                    window.render_frame(cx);
                }
                let bar = window.find(id);
                assert_eq!(bar.label(), Some(label));
                assert_eq!((bar.bounds().size.width, bar.bounds().size.height), (px(48.), px(4.)));
            }
            window.scroll("tickets-list", ScrollDelta::Pixels(point(px(0.), px(1000.))), cx);
            window.render_frame(cx);
            assert_eq!(window.find("tickets-group-Sprint 42").label(), Some("Collapse Sprint 42, 5 tickets"));
            window.click("tickets-group-Sprint 42", cx);
            assert_eq!(window.find("tickets-group-bar-Sprint 42").label(), Some("3 to do, 2 in progress, 0 done"));
            window.click("tickets-group-by-none", cx);
        });
        cx.run_until_parked();
        cx.executor().advance_clock(Duration::from_secs(1));
        cx.run_until_parked();
        frame(cx, handle, |window, _| {
            assert!(window.try_find("tickets-group-Sprint 42").is_none());
            assert!(window.try_find("tickets-group-bar-Sprint 42").is_none());
        });
    }

    #[gpui_kit::test]
    fn spacing_tickets_header_has_a_full_width_border_and_a_12_pixel_tab_inset(cx: &mut TestAppContext) {
        let (handle, _) = demo(cx);
        frame(cx, handle, |window, cx| {
            let header = window.find("tickets-header").bounds();
            assert_eq!(header.size.height, px(32.));
            let first = window.within("tickets-views").find_by_label("Mine").bounds();
            assert_eq!(first.left() - header.left(), px(12.));
            let rule = window.find("tickets-header-rule").bounds();
            assert_eq!(rule.left(), header.left());
            assert_eq!(rule.right(), header.right());
            assert_eq!(rule.bottom(), header.bottom());
            assert_eq!(rule.size.height, px(1.));
            let scale = window.scale_factor();
            assert!(
                window.painted_quads().iter().any(|quad| quad.bounds == rule.scale(scale) && quad.background == cx.theme().border.into()),
                "the header paints a full-width bottom border"
            );
        });
    }

    #[gpui_kit::test]
    fn spacing_ticket_groups_and_rows_follow_the_header_without_a_status_strip(cx: &mut TestAppContext) {
        let (handle, _) = demo(cx);
        frame(cx, handle, |window, _| {
            let header = window.find("tickets-header").bounds();
            assert!(window.try_find("tickets-status-bar").is_none());
            assert!(window.try_find("tickets-status-counts").is_none());
            assert!(window.within("desk-status").find("desk-updated").label().unwrap().starts_with("Fetched "));
            let groups = window.find("tickets-groups").bounds();
            let row = window.find("tickets-group-할 일").bounds();
            assert_eq!(groups.top(), header.bottom());
            assert_eq!(groups.size.height, px(24.));
            assert_eq!(row.top() - groups.bottom(), px(4.));
            assert_eq!(row.size.height, px(24.));
            let ticket = window.find("tickets-row-ABC-134").bounds();
            assert_eq!(ticket.size.height, px(24.));
        });
    }

    #[gpui_kit::test]
    fn ticket_rows_stay_cached_across_frames_and_filter_after_folding(cx: &mut TestAppContext) {
        let (handle, desk) = demo(cx);
        frame(cx, handle, |window, cx| {
            let rows = desk.read(cx).tickets.row_storage();
            for _ in 0..2 {
                desk.update(cx, |_, cx| cx.notify());
                window.render_frame(cx);
                assert_eq!(desk.read(cx).tickets.row_storage(), rows);
            }
            window.click("tickets-group-할 일", cx);
            assert!(window.try_find("tickets-row-ABC-134").is_none());
            window.press("cmd-f", cx);
            window.input("PAY", cx);
        });
        cx.run_until_parked();
        frame(cx, handle, |window, cx| {
            window.find("tickets-row-PAY-22");
            window.press("cmd-a", cx);
            window.input("zzz", cx);
        });
        cx.run_until_parked();
        frame(cx, handle, |window, _| assert_eq!(window.find("tickets-empty").label(), Some("No tickets match “zzz”")));
    }

    #[gpui_kit::test]
    fn detail_start_opens_the_existing_form_with_the_ticket(cx: &mut TestAppContext) {
        let (handle, _) = open_work_start_fixture(cx);
        frame(cx, handle, |window, cx| window.click("tickets-row-ABC-1", cx));
        cx.run_until_parked();
        frame(cx, handle, |window, cx| {
            let start = window.find("detail-start-work");
            assert_eq!(start.label(), Some("Start…"));
            assert!(start.bounds().size.width > px(0.));
            window.click("detail-start-work", cx);
        });
        frame(cx, handle, |window, _| {
            let branch = window.find("menu-field-branch");
            assert!(branch.value().unwrap().contains("ABC-1"));
        });
    }

    #[gpui_kit::test]
    fn clicking_one_ticket_reveals_the_action_bar_without_a_checkbox(cx: &mut TestAppContext) {
        let (handle, _) = open_work_start_fixture(cx);
        frame(cx, handle, |window, cx| {
            assert!(window.try_find("tickets-check-ABC-1").is_none());
            assert!(window.try_find("tickets-bulk").is_none());
            window.click("tickets-row-ABC-1", cx);
            assert_eq!(window.find("tickets-row-ABC-1").selected(), Some(true));
            assert_eq!(window.find("tickets-row-ABC-2").selected(), Some(false));
            assert_eq!(window.find("tickets-bulk-count").label(), Some("1 selected"));
            assert_eq!(window.find("tickets-bulk-start-agent").label(), Some("Start with Agent…"));
            assert!(window.try_find("tickets-bulk-clear").is_none());
            window.click("tickets-bulk-actions", cx);
        });
        cx.run_until_parked();
        frame(cx, handle, |window, _| {
            window.within("popup-menu").find_by_label("Status");
        });
    }

    #[gpui_kit::test]
    fn range_spans_visible_groups_and_escape_and_clear_keep_the_focus(cx: &mut TestAppContext) {
        let (handle, desk) = demo(cx);
        frame(cx, handle, |window, cx| {
            let boundary = window.find("tickets-group-진행 중").bounds().center().y;
            assert!(window.find("tickets-row-PAY-21").bounds().center().y < boundary);
            assert!(boundary < window.find("tickets-row-ABC-136").bounds().center().y);
            window.click("tickets-row-ABC-135", cx);
            window.click_with_modifiers("tickets-row-ABC-136", Modifiers { shift: true, ..Default::default() }, cx);
            for key in ["ABC-135", "PAY-21", "ABC-136"] {
                assert_eq!(window.find(format!("tickets-row-{key}")).selected(), Some(true));
            }
            let Some(Target::Tickets { tickets }) = desk.read(cx).selected_ticket_target() else { panic!("expected a bulk target") };
            assert_eq!(tickets.iter().map(|ticket| ticket.key.as_str()).collect::<Vec<_>>(), ["ABC-135", "PAY-21", "ABC-136"]);
            assert_eq!(window.find("tickets-bulk-count").label(), Some("3 selected"));
            let bar = window.find("tickets-bulk").bounds();
            let start = window.find("tickets-bulk-start-agent").bounds();
            assert_eq!(bar.size.height, px(28.));
            assert!(bar.top() < start.top() && start.bottom() < bar.bottom());
            window.press("shift-up", cx);
            assert_eq!(window.find("tickets-bulk-count").label(), Some("2 selected"));
            window.press("shift-down", cx);
            assert_eq!(window.find("tickets-bulk-count").label(), Some("3 selected"));
            window.press("escape", cx);
            assert_eq!(window.find("tickets-bulk-count").label(), Some("1 selected"));
            assert_eq!(window.find("tickets-row-ABC-136").selected(), Some(true));
            window.press("shift-up", cx);
            assert_eq!(window.find("tickets-bulk-count").label(), Some("2 selected"));
            window.click("tickets-bulk-clear", cx);
            assert_eq!(window.find("tickets-bulk-count").label(), Some("1 selected"));
            assert_eq!(window.find("tickets-row-PAY-21").selected(), Some(true));
        });
    }

    #[gpui_kit::test]
    fn command_click_toggles_nonadjacent_tickets_and_remembers_a_selected_focus(cx: &mut TestAppContext) {
        let (handle, desk) = demo(cx);
        frame(cx, handle, |window, cx| {
            let cmd = Modifiers { platform: true, ..Default::default() };
            window.click("tickets-row-ABC-134", cx);
            window.click_with_modifiers("tickets-row-ABC-136", cmd, cx);
            for (key, selected) in [("ABC-134", true), ("ABC-135", false), ("ABC-136", true)] {
                assert_eq!(window.find(format!("tickets-row-{key}")).selected(), Some(selected));
            }
            assert_eq!(window.find("tickets-bulk-count").label(), Some("2 selected"));
            window.click_with_modifiers("tickets-row-ABC-136", cmd, cx);
            assert_eq!(window.find("tickets-bulk-count").label(), Some("1 selected"));
            assert_eq!(desk.read(cx).ui.selected.as_ref().and_then(Selection::ticket_ref).unwrap().0.as_str(), "ABC-134");
            window.click_with_modifiers("tickets-row-ABC-134", cmd, cx);
            assert!(window.try_find("tickets-bulk").is_none());
            assert!(desk.read(cx).ui.selected.is_none());
        });
    }

    #[gpui_kit::test]
    fn start_with_agent_stays_visible_and_disabled_without_a_repository_or_agent(cx: &mut TestAppContext) {
        let (mut config, backend) = crate::demo::build().unwrap();
        config.desk_mut(SHOP).unwrap().repos.clear();
        config.save(&backend.config_path).unwrap();
        let (handle, desk) = super::super::cache_tests::open_with(cx, config, backend, Duration::ZERO);
        wait_for_first_snapshot(cx, &desk);
        frame(cx, handle, |window, cx| {
            desk.update(cx, |desk, cx| {
                Arc::make_mut(&mut desk.snapshot).terminals.clear();
                cx.notify();
            });
            window.click("tickets-row-ABC-134", cx);
            let start = window.find("tickets-bulk-start-agent");
            assert_eq!(start.label(), Some("Start with Agent…"));
            assert_eq!(start.disabled(), Some(true));
            assert_eq!(start.description(), Some("Connect a Git repository to start work"));
            assert!(start.bounds().size.width > px(0.));
        });
    }

    #[gpui_kit::test]
    fn successful_bulk_start_clears_the_ticket_selection(cx: &mut TestAppContext) {
        let (handle, _) = open_work_start_fixture(cx);
        frame(cx, handle, |window, cx| {
            window.click("tickets-row-ABC-1", cx);
            window.click_with_modifiers("tickets-row-ABC-2", Modifiers { platform: true, ..Default::default() }, cx);
            window.click("tickets-bulk-actions", cx);
            click_menu(window, "Start one branch for 2 tickets in shop…", cx);
        });
        cx.run_until_parked();
        frame(cx, handle, |window, cx| {
            assert_eq!(window.find("menu-field-team").label(), Some("Team: Select a team…"));
            window.click("menu-field-team", cx);
            assert!(window.within("popup-menu").find_by_label("bugfix-triage").visible());
            window.press("escape", cx);
            window.click("menu-form-submit", cx);
        });
        cx.run_until_parked();
        frame(cx, handle, |window, _| {
            assert!(window.try_find("tickets-bulk").is_none());
            assert_eq!(window.find("tickets-row-ABC-1").selected(), Some(false));
            assert_eq!(window.find("tickets-row-ABC-2").selected(), Some(false));
        });
    }

    #[gpui_kit::test]
    fn selected_tickets_send_one_bulk_branch_request(cx: &mut TestAppContext) {
        let (handle, desk) = demo(cx);
        frame(cx, handle, |window, cx| {
            window.click("tickets-row-ABC-134", cx);
            assert!(window.try_find("tickets-bulk-actions").is_some());
            window.click_with_modifiers("tickets-row-ABC-135", Modifiers { platform: true, ..Default::default() }, cx);
            assert_eq!(window.find("tickets-bulk-count").label(), Some("2 selected"));
            window.click("tickets-bulk-actions", cx);
            click_menu(window, "Start one branch for 2 tickets in shop…", cx);
        });
        cx.run_until_parked();
        cx.read(|cx| {
            let request = desk.read(cx).menus.last_request.as_ref().unwrap();
            assert_eq!(request.id, "work.start:shop");
            let Target::Tickets { tickets } = &request.target else { panic!("expected a bulk target") };
            assert_eq!(tickets.iter().map(|ticket| ticket.key.as_str()).collect::<Vec<_>>(), ["ABC-134", "ABC-135"]);
        });
    }

    #[gpui_kit::test]
    fn bulk_actions_open_with_the_accessibility_press_events(cx: &mut TestAppContext) {
        use gpui_kit::{Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, PlatformInput};

        let (handle, _) = demo(cx);
        frame(cx, handle, |window, cx| {
            window.click("tickets-row-ABC-134", cx);
            window.click_with_modifiers("tickets-row-ABC-135", Modifiers { platform: true, ..Default::default() }, cx);
            let position = window.find("tickets-bulk-actions").bounds().center();
            // GPUI's AccessKit Click fallback sends these events without moving the cursor first.
            window.dispatch_event(
                PlatformInput::MouseDown(MouseDownEvent {
                    button: MouseButton::Left,
                    position,
                    modifiers: Modifiers::default(),
                    click_count: 1,
                    first_mouse: false,
                }),
                cx,
            );
            window.dispatch_event(
                PlatformInput::MouseUp(MouseUpEvent { button: MouseButton::Left, position, modifiers: Modifiers::default(), click_count: 1 }),
                cx,
            );
            window.render_frame(cx);
            let menu = window.within("popup-menu");
            menu.find_by_label("Start one branch for 2 tickets in shop…");
            menu.find_by_label("Move all to status…");
        });
    }

    #[gpui_kit::test]
    fn clicking_and_keyboard_navigation_select_visible_tickets(cx: &mut TestAppContext) {
        let (handle, desk) = demo(cx);
        frame(cx, handle, |window, cx| {
            let summary = window.within("tickets-row-ABC-136").find("tickets-summary");
            assert!(summary.bounds().size.width >= window.rem_size() * 9., "ABC-136 summary must retain 9rem at default width: {summary:?}");
            window.click("tickets-row-ABC-134", cx);
            assert_eq!(
                desk.read(cx).ui.selected,
                Some(Selection::TicketRow { key: TicketKey::parse("ABC-134").unwrap(), source: TrackerSource::new(SHOP, "jira") })
            );
            window.press("down", cx);
            assert_eq!(
                desk.read(cx).ui.selected,
                Some(Selection::TicketRow { key: TicketKey::parse("ABC-135").unwrap(), source: TrackerSource::new(SHOP, "jira") })
            );
            assert_eq!(window.find("tickets-row-ABC-135").selected(), Some(true));
            assert_eq!(window.find("tickets-row-ABC-134").selected(), Some(false));
            window.press("cmd-f", cx);
            window.input("password reset", cx);
        });
        cx.run_until_parked();
        frame(cx, handle, |window, cx| {
            assert_eq!(desk.read(cx).ui.filter, "password reset");
            assert!(window.try_find("tickets-row-ABC-135").is_none());
            assert!(window.try_find("tickets-bulk").is_none());
            window.find("tickets-row-ABC-136");
            window.press("cmd-1", cx);
            window.press("home", cx);
            assert_eq!(
                desk.read(cx).ui.selected,
                Some(Selection::TicketRow { key: TicketKey::parse("ABC-136").unwrap(), source: TrackerSource::new(SHOP, "jira") })
            );
            window.press("enter", cx);
        });
        cx.run_until_parked();
        frame(cx, handle, |window, _| {
            window.within("popup-menu").find_by_label("Status");
        });
    }

    #[gpui_kit::test]
    fn a_ticket_right_click_opens_with_agent_and_workspace(cx: &mut TestAppContext) {
        let (handle, desk) = demo(cx);
        let key = cx.read(|cx| desk.read(cx).snapshot.item("shop", crate::demo::MAIL).unwrap().tickets[0].clone());
        frame(cx, handle, |window, cx| window.right_click(format!("tickets-row-{key}"), cx));
        cx.run_until_parked();
        frame(cx, handle, |window, _| {
            let popup = window.within("popup-menu");
            let heading = popup.find_by_label("Agent & Workspace").bounds();
            let first = popup.find_by_label("Go to agent (pi, blocked)").bounds();
            let ticket = popup.find_by_label("Ticket").bounds();
            assert!(heading.bottom() <= first.top() && first.bottom() <= ticket.top());
            popup.find_by_label("Open in Zed");
        });
    }

    #[gpui_kit::test]
    fn copying_multiple_tickets_uses_visible_order_from_every_menu(cx: &mut TestAppContext) {
        let (handle, desk) = demo(cx);
        let runner = frame(cx, handle, |window, cx| {
            assert!(window.find("tickets-row-ABC-134").bounds().top() < window.find("tickets-row-ABC-135").bounds().top());
            window.click("tickets-row-ABC-135", cx);
            window.click_with_modifiers("tickets-row-ABC-134", Modifiers { platform: true, ..Default::default() }, cx);
            assert_eq!(window.find("tickets-bulk-count").label(), Some("2 selected"));
            desk.read(cx).session.as_ref().unwrap().backend.demo_runner.as_ref().unwrap().clone()
        });
        let assert_copied = |before, expected| {
            let commands = runner.commands();
            let copies: Vec<_> = commands[before..].iter().filter(|cmd| cmd.program == "pbcopy").filter_map(|cmd| cmd.stdin.as_deref()).collect();
            assert_eq!(copies, [expected]);
        };

        for route in ["tickets-row-ABC-134", "tickets-row-ABC-135", "tickets-bulk-actions", "enter", "cmd-k"] {
            for (label, expected) in [
                ("Copy keys", "ABC-134, ABC-135"),
                ("Copy links", "https://example.atlassian.net/browse/ABC-134, https://example.atlassian.net/browse/ABC-135"),
            ] {
                let before = runner.commands().len();
                frame(cx, handle, |window, cx| match route {
                    "tickets-bulk-actions" => window.click(route, cx),
                    "enter" => {
                        let focus = desk.read(cx).tickets.focus.clone();
                        focus.focus(window, cx);
                        window.press(route, cx);
                    }
                    "cmd-k" => window.press(route, cx),
                    _ => window.right_click(route, cx),
                });
                cx.run_until_parked();
                if route == "cmd-k" {
                    frame(cx, handle, |window, cx| window.input(label, cx));
                    frame(cx, handle, |window, cx| {
                        window.within("desk-palette").find_by_label(label);
                        window.press("enter", cx);
                    });
                } else {
                    frame(cx, handle, |window, cx| {
                        let popup = window.within("popup-menu");
                        assert!(popup.try_find_by_label("Copy key").is_none(), "{route} should act on the whole selection");
                        popup.find_by_label("Move all to status…");
                        click_menu(window, label, cx);
                    });
                }
                cx.run_until_parked();
                assert_copied(before, expected);
            }
        }

        let before = runner.commands().len();
        frame(cx, handle, |window, cx| window.right_click("tickets-row-ABC-136", cx));
        cx.run_until_parked();
        frame(cx, handle, |window, cx| {
            let popup = window.within("popup-menu");
            assert!(popup.try_find_by_label("Copy keys").is_none());
            assert!(popup.try_find_by_label("Copy links").is_none());
            popup.find_by_label("Copy link");
            assert_eq!(window.find("tickets-bulk-count").label(), Some("2 selected"));
            click_menu(window, "Copy key", cx);
        });
        cx.run_until_parked();
        assert_copied(before, "ABC-136");
    }

    #[gpui_kit::test]
    fn right_click_supplies_real_transitions_and_reuses_the_read(cx: &mut TestAppContext) {
        const ROW: &str = "tickets-row-ABC-134";
        let (handle, desk) = demo(cx);
        frame(cx, handle, |window, cx| window.click(ROW, cx));
        for _ in 0..2 {
            let before = frame(cx, handle, |window, cx| {
                assert_eq!(window.find("tickets-bulk-count").label(), Some("1 selected"));
                let before = desk.read(cx).tickets.selected_row_queries.get();
                window.right_click(ROW, cx);
                before
            });
            cx.run_until_parked();
            frame(cx, handle, |window, cx| {
                window.within("popup-menu").find_by_label("Status");
                assert_eq!(desk.read(cx).tickets.selected_row_queries.get(), before, "single-ticket right-click should use the clicked row index");
                click_menu(window, "Start work in shop…", cx);
            });
            cx.run_until_parked();
            cx.read(|cx| {
                let request = desk.read(cx).menus.last_request.as_ref().unwrap();
                let Target::Ticket { ticket, transitions } = &request.target else { panic!("expected a ticket target") };
                assert_eq!(ticket.key.as_str(), "ABC-134");
                assert!(!transitions.is_empty());
                assert_eq!(desk.read(cx).tickets.transition_loads, 1);
            });
            frame(cx, handle, |window, cx| window.press("escape", cx));
        }
    }

    #[gpui_kit::test]
    fn deploy_wait_tag_tracks_the_poll_and_gives_the_title_priority(cx: &mut TestAppContext) {
        use hj_desk_core::forge::MergeStrategy;

        let (handle, desk) = demo(cx);
        // At 1440 the docked Summary shares the width budget with the other panes.
        // Use the wide layout to exercise the same narrow and expanded Ticket widths.
        cx.simulate_window_resize(handle, gpui_kit::size(px(1920.), px(900.)));
        let session = cx.read(|cx| desk.read(cx).session.as_ref().unwrap().clone());
        cx.executor().advance_clock(Duration::from_secs(1));
        cx.run_until_parked();
        assert!(session.backend.automation_state.exists(), "the first poll takes a baseline");
        session.backend.forges["shop"].merge(7, MergeStrategy::Squash).unwrap();
        frame(cx, handle, |window, cx| window.press("cmd-r", cx));
        cx.run_until_parked();

        const ROW: &str = "tickets-row-ABC-140";
        const BADGE: &str = "tickets-waiting-deploy";
        frame(cx, handle, |window, cx| {
            let rem = window.rem_size();
            let divider = |window: &mut Window| {
                let pane = window.find("tickets-pane").bounds();
                point(pane.right(), pane.center().y)
            };
            let seam = divider(window);
            window.drag(seam, point(seam.x - rem * 10., seam.y), cx);
            window.render_frame(cx);
            let row = window.find(ROW);
            assert!(row.bounds().size.width <= rem * 20., "the ticket pane is at its minimum width");
            assert!(row.label().is_some_and(|label| label.ends_with(", waiting for deploy")));
            assert!(window.within(ROW).find("tickets-summary").bounds().size.width >= rem * 9.);
            assert!(window.within(ROW).try_find(BADGE).is_none_or(|badge| badge.bounds().top() >= row.bounds().bottom()));

            let seam = divider(window);
            window.drag(seam, point(seam.x + rem * 12., seam.y), cx);
            window.render_frame(cx);
            let before = desk.read(cx).menus.waiting_queries;
            for _ in 0..5 {
                desk.update(cx, |_, cx| cx.notify());
                window.render_frame(cx);
                let row = window.find(ROW).bounds();
                let badge = window.within(ROW).find(BADGE);
                assert!(badge.visible() && badge.bounds().bottom() <= row.bottom() && badge.bounds().right() <= row.right());
                assert_eq!(window.find_all(BADGE).len(), 1, "only ABC-140 waits");
            }
            assert_eq!(desk.read(cx).menus.waiting_queries, before, "painting must use the cached waiting set");
        });

        let answer = session.backend.automation_state.parent().unwrap().join(crate::demo::SLACK_ANSWER);
        std::fs::write(answer, r#"{"ok":true,"messages":[{"ts":"1800000100.000100","text":"Deploy finished: shop dev"}]}"#).unwrap();
        cx.executor().advance_clock(Duration::from_secs(session.config.poll_interval()));
        cx.run_until_parked();
        frame(cx, handle, |window, _| {
            assert!(window.find(ROW).label().is_some_and(|label| label.ends_with("dev 반영")));
            assert!(window.find_all(BADGE).is_empty());
        });
    }

    #[gpui_kit::test]
    fn taking_a_ticket_moves_it_to_in_progress(cx: &mut TestAppContext) {
        let (handle, desk) = demo(cx);
        frame(cx, handle, |window, cx| window.right_click("tickets-row-ABC-134", cx));
        cx.run_until_parked();
        frame(cx, handle, |window, cx| click_menu(window, "Start work in shop…", cx));
        cx.run_until_parked();
        frame(cx, handle, |window, cx| {
            assert_eq!(window.find("menu-field-status").checked(), Some(true));
            window.click("menu-form-submit", cx);
        });
        cx.run_until_parked();
        frame(cx, handle, |window, cx| {
            let ticket = desk.read(cx).tickets.all().iter().find(|ticket| ticket.key.as_str() == "ABC-134").unwrap();
            assert_eq!(ticket.status.name, "진행 중");
            assert!(window.find("tickets-row-ABC-134").bounds().top() > window.find("tickets-group-진행 중").bounds().top());
        });
    }

    #[gpui_kit::test]
    fn provider_status_change_moves_the_ticket_to_another_group(cx: &mut TestAppContext) {
        let (handle, desk) = demo(cx);
        let key = TicketKey::parse("ABC-134").unwrap();
        let group_counts = |desk: &HjDesk| {
            desk.tickets
                .rows
                .iter()
                .filter_map(|row| match row {
                    TicketRow::Group { title, count, .. } if title == "할 일" || title == "진행 중" => Some(*count),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        cx.read(|cx| assert_eq!(group_counts(desk.read(cx)), [3, 2]));
        let backend = cx.read(|cx| desk.read(cx).session.as_ref().unwrap().backend.clone());
        assert!(backend.trackers.of("ABC").unwrap().transition_to(&key, "진행 중").unwrap());
        frame(cx, handle, |window, cx| {
            let sources = BTreeSet::from([TrackerSource::new(SHOP, "jira")]);
            desk.update(cx, |desk, cx| desk.invalidate_ticket_views(&sources, window, cx));
            desk.update(cx, |desk, cx| desk.invalidate_ticket_views(&sources, window, cx));
        });
        cx.run_until_parked();
        frame(cx, handle, |window, cx| {
            assert_eq!(group_counts(desk.read(cx)), [2, 3]);
            assert!(window.find("tickets-row-ABC-134").bounds().top() > window.find("tickets-group-진행 중").bounds().top());
        });
    }
}
