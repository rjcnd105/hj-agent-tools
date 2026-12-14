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
            text: desk.view_query(view).into_owned(),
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
mod tests;
