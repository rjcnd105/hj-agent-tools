//! Repository history in the center pane. `ui.selected` owns selection; the
//! graph only remembers what it has loaded and which tip still needs scrolling.

use super::{
    CHIP_H, DeskButtonLabel, HEADER_CONTROL_H, HjDesk, PANE_HEADER_H, ROW_FONT, ROW_META_FONT, UI_FONT, dropdown_trigger, repo_mark, repo_mark_color_at,
    repo_mark_dot, tabular_numbers,
};
use crate::model::{self, DragRef, Selection, SelectionKind as Kind, Snapshot};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, FocusableExt as _, Icon, Selectable as _, Sizable as _, StyledExt as _, ThemeStyled as _,
    button::{Button, ButtonGroup, ButtonVariants as _},
    h_flex,
    input::{Input, InputEvent, InputState},
    list::ListItem,
    menu::{ContextMenuExt as _, DropdownMenu as _, PopupMenu, PopupMenuItem, ShowContextMenu},
    popover::Popover,
    scroll::{ScrollableMask, Scrollbar, ScrollbarMode},
    spinner::Spinner,
    tooltip::Tooltip,
    v_flex,
};
use gpui_kit::{
    AnyElement, App, AppContext as _, Bounds, Context, CursorStyle, Entity, FocusHandle, Focusable as _, Font, Hsla, InteractiveElement as _, IntoElement,
    Modifiers, MouseButton, MouseDownEvent, MouseExitEvent, MouseMoveEvent, MouseUpEvent, ParentElement as _, PathBuilder, Pixels, Point, Role, ScrollEvent,
    ScrollHandle, ScrollStrategy, SharedString, Size, StatefulInteractiveElement as _, Styled as _, Subscription, Task, TestSupportExt as _,
    UniformListScrollHandle, WeakEntity, Window, anchored, canvas, deferred, div, point, prelude::FluentBuilder as _, px, size,
};
use gpui_kit::{AssetSource as _, assets::IconName};
use hj_desk_core::action::{self, RefTarget, RepoEnv, Target, ViewOp};
use hj_desk_core::diff::{self, DraftStat};
use hj_desk_core::git::{
    self, Commit, RefKind,
    graph::{Layout, Row as Lanes},
};
use hj_desk_core::{forge::PrState, run::Runner, store};
use hj_desk_providers::time;
use std::{
    cell::{Cell, RefCell},
    collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque},
    path::PathBuf,
    rc::Rc,
    sync::Arc,
    time::Duration,
};

#[cfg(test)]
mod scale_tests;

const DEFAULT_COMMIT_LIMIT: usize = 500;
const DEFAULT_RECENT_LOCALS: usize = 20;
const DEFAULT_RECENT_REMOTES: usize = 15;
const ROW: f32 = 21.;
const COLUMN_GAP: f32 = 8.;
const REF_CELL_INSET: f32 = 5.;
const LANE_STEP: f32 = 9.;
const MAX_RENDERED_LANES: usize = 12;
const LANE_PADDING: f32 = 4.;
const GRAPH_MIN_WIDTH: f32 = 48.;
const DEFAULT_LANES_WIDTH: f32 = 80.;
const MAX_GRAPH_HISTORIES: usize = 12;
const DESCRIPTION_MIN_WIDTH: f32 = 96.;
const COMPACT_DESCRIPTION_MIN_WIDTH: f32 = 148.;
const COMPACT_VIEWPORT_MAX: Pixels = px(480.);
const COLUMN_INSET: f32 = 12.;
const COLUMN_STATE: &str = "graph-columns";
const COLUMN_STATE_VERSION: u32 = 1;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Column {
    Lanes,
    Refs,
    Author,
    Date,
    Commit,
}

impl Column {
    const ALL: [Self; 5] = [Self::Lanes, Self::Refs, Self::Author, Self::Date, Self::Commit];

    const fn handle(self) -> (&'static str, &'static str) {
        match self {
            Self::Lanes => ("graph-resize-lanes", "Resize Graph"),
            Self::Refs => ("graph-resize-refs", "Resize Branch / Tag"),
            Self::Author => ("graph-resize-author", "Resize Author"),
            Self::Date => ("graph-resize-date", "Resize Date"),
            Self::Commit => ("graph-resize-commit", "Resize Commit"),
        }
    }

    const fn expands_right(self) -> bool {
        matches!(self, Self::Lanes | Self::Refs)
    }

    const fn limits(self) -> (f32, f32) {
        match self {
            Self::Lanes => (GRAPH_MIN_WIDTH, 240.),
            Self::Refs => (72., 320.),
            Self::Author => (44., 220.),
            Self::Date => (40., 140.),
            Self::Commit => (40., 96.),
        }
    }

    fn default_width(self) -> f32 {
        match self {
            Self::Lanes => DEFAULT_LANES_WIDTH,
            Self::Refs => 140.,
            Self::Author => 60.,
            Self::Date => 52.,
            Self::Commit => 46.,
        }
    }
}

/// An unset width follows the column's default, including topology auto-fit for Graph.
#[derive(Clone, Copy, Default, PartialEq, serde::Deserialize, serde::Serialize)]
pub(super) struct GraphColumnWidths {
    lanes: Option<f32>,
    refs: Option<f32>,
    author: Option<f32>,
    date: Option<f32>,
    commit: Option<f32>,
}

impl GraphColumnWidths {
    fn slot(&mut self, column: Column) -> &mut Option<f32> {
        match column {
            Column::Lanes => &mut self.lanes,
            Column::Refs => &mut self.refs,
            Column::Author => &mut self.author,
            Column::Date => &mut self.date,
            Column::Commit => &mut self.commit,
        }
    }

    fn layout(mut self, viewport: Pixels, scale: f32) -> ColumnLayout {
        let compact = viewport <= COMPACT_VIEWPORT_MAX;
        let widths = Column::ALL.map(|column| {
            let (min, max) = column.limits();
            self.slot(column).filter(|w| w.is_finite()).map_or_else(
                || match (compact, column) {
                    (true, Column::Refs) => 112.,
                    (true, Column::Lanes | Column::Date | Column::Commit) => min,
                    _ => column.default_width(),
                },
                |w| w.clamp(min, max),
            )
        });
        ColumnLayout { widths, description_min: if compact { COMPACT_DESCRIPTION_MIN_WIDTH } else { DESCRIPTION_MIN_WIDTH }, scale }
    }
}

/// Resolved for this viewport only. Persisted widths never include responsive defaults.
#[derive(Clone, Copy)]
struct ColumnLayout {
    widths: [f32; Column::ALL.len()],
    description_min: f32,
    scale: f32,
}

impl ColumnLayout {
    fn width(self, column: Column) -> f32 {
        self.widths[column as usize]
    }

    fn min_width(self) -> f32 {
        self.widths.into_iter().sum::<f32>() + Column::ALL.len() as f32 * COLUMN_GAP + 2. * COLUMN_INSET + self.description_min
    }

    fn guide_inset(self, column: Column) -> Pixels {
        let mut inset = COLUMN_INSET + COLUMN_GAP / 2.;
        let mut columns = Column::ALL;
        if !column.expands_right() {
            columns.reverse();
        }
        for other in columns {
            inset += self.width(other);
            if other == column {
                break;
            }
            inset += COLUMN_GAP;
        }
        px(inset)
    }
}

/// The Desk has one Graph. A FIFO worker keeps its state-file I/O off the UI
/// thread and orders reads and writes even across state-directory changes.
#[derive(Clone)]
pub(super) struct GraphColumnStore(smol::channel::Sender<ColumnIo>);

enum ColumnIo {
    Read(PathBuf, smol::channel::Sender<GraphColumnWidths>),
    Write(PathBuf, GraphColumnWidths),
    #[cfg(test)]
    Pause(smol::channel::Receiver<()>),
}

impl GraphColumnStore {
    fn new(cx: &Context<HjDesk>) -> Self {
        let (sender, jobs) = smol::channel::unbounded();
        cx.background_spawn(async move {
            while let Ok(job) = jobs.recv().await {
                match job {
                    ColumnIo::Read(dir, reply) => {
                        let widths = store::load(&dir, COLUMN_STATE, COLUMN_STATE_VERSION).map_or_else(GraphColumnWidths::default, |stored| stored.data);
                        let _ = reply.try_send(widths);
                    }
                    ColumnIo::Write(dir, widths) => {
                        if let Err(error) = store::save(&dir, COLUMN_STATE, COLUMN_STATE_VERSION, &widths) {
                            eprintln!("Could not save Graph column widths: {error}");
                        }
                    }
                    #[cfg(test)]
                    ColumnIo::Pause(gate) => {
                        let _ = gate.recv().await;
                    }
                }
            }
        })
        .detach();
        Self(sender)
    }

    pub(super) async fn load(&self, dir: PathBuf) -> GraphColumnWidths {
        let (reply, widths) = smol::channel::bounded(1);
        if self.0.try_send(ColumnIo::Read(dir, reply)).is_err() {
            return GraphColumnWidths::default();
        }
        widths.recv().await.unwrap_or_default()
    }
}

struct ColumnDrag {
    column: Column,
    origin_x: Pixels,
    origin_width: f32,
    previous: Option<f32>,
}

impl ColumnDrag {
    fn width(&self, x: Pixels) -> Option<f32> {
        let dx = f32::from(x - self.origin_x);
        let (min, max) = self.column.limits();
        let width = (self.origin_width + if self.column.expands_right() { dx } else { -dx }).clamp(min, max);
        if width == self.origin_width { self.previous } else { Some(width) }
    }
}
const PICKER_ROW: f32 = 26.;
const PICKER_ROWS: f32 = 8.;
const AUTHOR_PICKER_CONTEXT: &str = "DeskAuthorPicker";
pub(super) const REMOTE_ICON: IconName = IconName::Cloud;

gpui_kit::assets::icon_assets!(GraphIcons, [Check, Cloud, CloudCheck, Funnel, GitBranch, Inbox, Laptop, Search, Tag]);

pub(super) fn ref_icon(name: IconName) -> Icon {
    // Icon::data copies the SVG. Cache that copy; each virtual row shares it.
    thread_local! {
        static ICONS: RefCell<HashMap<IconName, Icon>> = RefCell::new(HashMap::new());
    }
    ICONS.with(|icons| {
        icons
            .borrow_mut()
            .entry(name)
            .or_insert_with(|| {
                let svg = GraphIcons.load(name.path().as_ref()).expect("embedded graph icon").expect("icon listed in GraphIcons");
                Icon::new(name).data(&svg)
            })
            .clone()
    })
}

pub(super) struct GraphPane {
    pub(super) focus: FocusHandle,
    refs_mode: bool,
    scope: GraphScope,
    scroll: UniformListScrollHandle,
    refs_scroll: UniformListScrollHandle,
    history: Option<History>,
    parked: VecDeque<(History, UniformListScrollHandle)>,
    desk: Option<String>,
    author_picker: Option<AuthorPicker>,
    ref_stack: Option<GraphRefStack>,
    suppressed_ref_hover: Option<Point<Pixels>>,
    compare_drag: Option<WeakEntity<CompareDrag>>,
    columns: GraphColumnWidths,
    column_drag: Option<ColumnDrag>,
    column_state_dir: Option<PathBuf>,
    pub(super) column_store: GraphColumnStore,
    horizontal_scroll: ScrollHandle,
    #[cfg(test)]
    materialized_commit_shas: usize,
}

struct AuthorPicker {
    repo: String,
    search: Entity<InputState>,
    highlighted: Option<usize>,
    scroll: ScrollHandle,
    _edits: Subscription,
    _keys: Subscription,
}

#[derive(Default)]
struct GraphAuthors {
    known: BTreeMap<String, Author>,
    selected: BTreeSet<String>,
    me: Option<String>,
}

#[derive(Default)]
struct Author {
    name: String,
    count: usize,
    lane: usize,
}

impl GraphAuthors {
    fn choices(&self, query: &str) -> Vec<(&str, &Author, bool)> {
        let query = query.trim().to_lowercase();
        let mut choices: Vec<_> = self
            .known
            .iter()
            .map(|(email, author)| (email.as_str(), author, self.me.as_ref() == Some(email)))
            .filter(|(email, author, you)| {
                query.is_empty() || (*you && "you".contains(&query)) || email.to_lowercase().contains(&query) || author.name.to_lowercase().contains(&query)
            })
            .collect();
        choices.sort_by(|a, b| b.2.cmp(&a.2).then_with(|| b.1.count.cmp(&a.1.count)).then_with(|| a.1.name.cmp(&b.1.name)).then_with(|| a.0.cmp(b.0)));
        choices
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum GraphScope {
    #[default]
    Recent,
    Current,
    All,
}

impl GraphScope {
    const ALL: [Self; 3] = [Self::Recent, Self::Current, Self::All];

    fn label(self) -> &'static str {
        match self {
            Self::Recent => "Recent",
            Self::Current => "Current",
            Self::All => "All",
        }
    }

    fn description(self) -> &'static str {
        match self {
            Self::Recent => "Recent branches and active work",
            Self::Current => "HEAD and base branch",
            Self::All => "All branches and tags",
        }
    }
}

struct History {
    repo: String,
    path: PathBuf,
    scope: GraphScope,
    roots: git::GraphRoots,
    authors: GraphAuthors,
    task: Option<Task<()>>,
    stale: bool,
    rows: Vec<Entry>,
    /// Branch decorations on the installed pages, including stacked refs.
    branch_refs: Option<Arc<BTreeSet<String>>>,
    drafts: DraftRows,
    selection: Option<CommitSelection>,
    refs: Option<Vec<RefEntry>>,
    layout: Layout,
    walk: Option<git::GraphWalk>,
    more: bool,
    error: Option<String>,
    tip: Option<String>,
    reveal_from: Option<usize>,
}

/// Indices belong to the installed history: paging appends rows; a reset drops them.
struct CommitSelection {
    anchor: usize,
    focus: usize,
    rows: Vec<usize>,
    action: Option<CommitAction>,
}

struct CommitAction {
    target: Target,
    // Invalidated with History when the checkout (SHA or attachment) changes.
    disabled: Option<&'static str>,
}

impl History {
    fn selected_commit<'a>(&self, selection: Option<&'a Selection>) -> Option<&'a str> {
        match selection? {
            Selection::InRepo { repo, kind: Kind::Commit, name } if *repo == self.repo => Some(name),
            _ => None,
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
struct DraftHead {
    name: String,
    sha: String,
    path: PathBuf,
}

#[derive(Default)]
struct DraftRows {
    source: std::sync::Weak<Snapshot>,
    heads: Vec<DraftHead>,
    // (display index, commit index, worktree index), ordered by display index.
    placed: Vec<(usize, usize, usize)>,
    indexed: usize,
}

impl DraftRows {
    fn commit_index(&self, list_index: usize) -> usize {
        list_index - self.placed.partition_point(|&(index, _, _)| index < list_index)
    }

    fn list_index(&self, commit_index: usize) -> usize {
        commit_index + self.placed.partition_point(|&(_, index, _)| index <= commit_index)
    }

    fn at(&self, list_index: usize) -> Option<(&DraftHead, usize)> {
        let position = self.placed.binary_search_by_key(&list_index, |&(index, _, _)| index).ok()?;
        let (_, commit, head) = self.placed[position];
        Some((&self.heads[head], commit))
    }

    fn sync(&mut self, snapshot: &Arc<Snapshot>, repo: &str, rows: &[Entry], scroll: &UniformListScrollHandle) {
        // Holding a weak pointer also prevents in-place Arc::make_mut from keeping the same identity.
        let changed = if std::ptr::eq(self.source.as_ptr(), Arc::as_ptr(snapshot)) {
            false
        } else {
            self.source = Arc::downgrade(snapshot);
            let mut heads = Vec::new();
            if let Some(data) = snapshot.repos.iter().find(|data| data.id == repo).filter(|data| !data.drafts.is_empty())
                && let Some(env) = snapshot.repo_env(repo)
            {
                heads.reserve(data.drafts.len());
                heads.extend(env.worktrees.iter().filter(|tree| data.drafts.contains_key(&tree.path)).map(|tree| DraftHead {
                    name: tree.branch.as_ref().unwrap_or(&tree.sha).clone(),
                    sha: tree.sha.clone(),
                    path: tree.path.clone(),
                }));
            }
            let changed = heads != self.heads;
            if changed {
                self.heads = heads;
            }
            changed
        };
        if !changed && self.indexed == rows.len() {
            return;
        }
        let scroll = scroll.0.borrow().base_handle.clone();
        let offset = scroll.offset();
        let anchor = self.commit_index((f32::from(-offset.y) / ROW).floor().max(0.) as usize);
        let before = self.list_index(anchor);
        let was_loaded = self.indexed != 0;
        if changed || self.indexed > rows.len() {
            self.placed.clear();
            self.indexed = 0;
        }
        if !self.heads.is_empty() {
            let mut by_sha = HashMap::<&str, Vec<usize>>::new();
            for (ix, head) in self.heads.iter().enumerate() {
                by_sha.entry(&head.sha).or_default().push(ix);
            }
            for (ix, entry) in rows.iter().enumerate().skip(self.indexed) {
                if let Some(heads) = by_sha.get(entry.commit.sha.as_str()) {
                    for &head in heads {
                        self.placed.push((ix + self.placed.len(), ix, head));
                    }
                }
            }
        }
        self.indexed = rows.len();
        let after = self.list_index(anchor);
        if was_loaded && before != after {
            scroll.set_offset(point(offset.x, offset.y + px((before as f32 - after as f32) * ROW)));
        }
    }
}

struct Entry {
    commit: Commit,
    lanes: Arc<Lanes>,
    refs: CommitRefs,
}

#[derive(Default)]
struct CommitRefs {
    head: bool,
    items: Option<Arc<[CommitChip]>>,
    width: Option<Box<RefStackWidth>>,
    #[cfg(test)]
    width_probes: usize,
}

struct RefStackWidth {
    font: Font,
    size: Pixels,
    next: usize,
    widest: Pixels,
}

impl CommitRefs {
    fn primary(&self) -> Option<&CommitChip> {
        self.items.as_deref()?.first()
    }

    fn stack(&self) -> Option<&Arc<[CommitChip]>> {
        self.items.as_ref().filter(|items| items.len() >= 2)
    }

    fn stack_width(&mut self, window: &Window, cap: Pixels) -> Pixels {
        let text_style = window.text_style();
        let font_size = ROW_META_FONT.to_pixels(window.rem_size());
        self.measure_stack_width(text_style.font(), font_size, cap, |name| {
            let run = text_style.to_run(name.len());
            window.text_system().shape_line(name, font_size, &[run], None).width()
        })
    }

    fn measure_stack_width(&mut self, font: Font, size: Pixels, cap: Pixels, mut measure: impl FnMut(SharedString) -> Pixels) -> Pixels {
        // Widths are in logical pixels; GPUI shapes with the resolved size and
        // Font. A higher cap can resume; a ref or metrics change starts over.
        let cached = match self.width.as_mut() {
            Some(previous) if previous.font == font && previous.size == size => previous,
            _ => self.width.insert(Box::new(RefStackWidth { font, size, next: 0, widest: px(0.) })),
        };
        let items = self.items.as_ref().expect("only disclosures request a stack width");
        while cached.widest < cap {
            let Some(chip) = items.get(cached.next) else { break };
            let StackRef(_, name, icon, head, _) = chip.stack_row();
            let icons = usize::from(icon.is_some()) + usize::from(icon.is_some() && head);
            let fixed = 2. * (REF_STACK_BORDER + REF_STACK_PAD) + (REF_STACK_ICON + REF_STACK_GAP) * icons as f32;
            cached.widest = cached.widest.max(measure(name) + fixed);
            cached.next += 1;
            #[cfg(test)]
            {
                self.width_probes += 1;
            }
        }
        cached.widest.min(cap)
    }
}

enum CommitChip {
    DetachedHead,
    Ref { id: SharedString, label: SharedString, visible: SharedString, icon: IconName, head: bool, tracking: bool, target: Arc<Target> },
}

const REF_STACK_ROW: Pixels = px(24.);
const REF_STACK_INSET: Pixels = px(8.);
const REF_STACK_PAD: Pixels = px(6.);
const REF_STACK_GAP: Pixels = px(4.);
const REF_STACK_ICON: Pixels = px(12.);
const REF_STACK_BORDER: Pixels = px(1.);
const REF_STACK_LEAVE: Duration = Duration::from_millis(120);

#[derive(Clone)]
struct RefStackAnchor {
    repo: String,
    sha: String,
    index: usize,
    items: Arc<[CommitChip]>,
    trigger: FocusHandle,
}

impl RefStackAnchor {
    fn trigger_id(&self) -> SharedString {
        format!("graph-ref-stack-trigger-{}-{}", self.repo, self.sha).into()
    }

    fn item_id(&self, prefix: &str, name: &str) -> SharedString {
        format!("graph-ref-stack-item-{}-{}-{prefix}{name}", self.repo, self.sha).into()
    }
}

struct GraphRefStack {
    anchor: RefStackAnchor,
    trigger_bounds: Bounds<Pixels>,
    bounds: Bounds<Pixels>,
    viewport: Size<Pixels>,
    scroll_offset: Point<Pixels>,
    horizontal_offset: Point<Pixels>,
    flipped: bool,
    scroll: UniformListScrollHandle,
    focus: FocusHandle,
    focused: usize,
    leave: Option<Task<()>>,
    menu: bool,
    _keys: Subscription,
}

impl GraphRefStack {
    fn width_cap(viewport: Pixels) -> Pixels {
        px(480.).min((viewport - REF_STACK_INSET * 2.).max(px(0.)))
    }

    fn position(trigger: Bounds<Pixels>, viewport: Size<Pixels>, bottom: Pixels, width: Pixels, count: usize) -> (Bounds<Pixels>, bool) {
        let border = REF_STACK_BORDER * 2.;
        let wanted = REF_STACK_ROW * count.min(8) as f32 + border;
        let end = bottom.min(viewport.height - REF_STACK_INSET);
        let below = end - trigger.top();
        let above = trigger.top() - REF_STACK_INSET + REF_STACK_ROW + border;
        let flipped = below < wanted && above > below;
        let available = if flipped { above } else { below };
        let rows = (((available - border) / REF_STACK_ROW).floor() as usize).clamp(1, count.min(8));
        let height = REF_STACK_ROW * rows as f32 + border;
        let width = width.max(trigger.size.width).min(Self::width_cap(viewport.width));
        let left = trigger.left().clamp(REF_STACK_INSET, (viewport.width - REF_STACK_INSET - width).max(REF_STACK_INSET));
        let top = if flipped { trigger.top() - REF_STACK_ROW * (rows - 1) as f32 } else { trigger.top() };
        let top = top.clamp(REF_STACK_INSET, (end - height).max(REF_STACK_INSET));
        (Bounds { origin: point(left, top), size: size(width, height) }, flipped)
    }

    fn visual_slot(&self, index: usize) -> usize {
        if self.flipped { self.anchor.items.len() - 1 - index } else { index }
    }

    fn menu_position(&self, index: usize) -> Point<Pixels> {
        let y = if index == 0 {
            if self.flipped { self.bounds.bottom() - REF_STACK_ROW } else { self.bounds.top() }
        } else {
            let offset = self.scroll.0.borrow().base_handle.offset().y;
            let base = if self.flipped { self.bounds.top() } else { self.bounds.top() + REF_STACK_ROW };
            base + REF_STACK_ROW * (self.visual_slot(index) - usize::from(!self.flipped)) as f32 + offset
        };
        point(self.bounds.left() + REF_STACK_INSET, y + REF_STACK_ROW / 2.)
    }

    fn contains(&self, position: Point<Pixels>) -> bool {
        // Bridge any gap caused by clamping the card independently of the cell.
        let primary = Bounds {
            origin: point(self.bounds.left(), if self.flipped { self.bounds.bottom() - REF_STACK_ROW } else { self.bounds.top() }),
            size: size(self.bounds.size.width, REF_STACK_ROW),
        };
        self.bounds.contains(&position) || primary.union(&self.trigger_bounds).contains(&position)
    }
}

struct Page {
    rows: Vec<Entry>,
    authors: BTreeMap<String, Author>,
    me: Option<String>,
    layout: Layout,
    walk: Option<git::GraphWalk>,
}

struct RefEntry {
    name: String,
    note: String,
    icon: IconName,
    target: Option<Target>,
    selection: Option<Selection>,
}

impl GraphPane {
    pub(super) fn install_columns(&mut self, dir: PathBuf, columns: GraphColumnWidths) {
        self.column_state_dir = Some(dir);
        self.column_drag = None;
        self.columns = columns;
    }

    fn save_columns(&self) {
        if let Some(dir) = &self.column_state_dir {
            let _ = self.column_store.0.try_send(ColumnIo::Write(dir.clone(), self.columns));
        }
    }

    fn reset_columns(&mut self, column: Option<Column>) -> bool {
        let before = self.columns;
        if let Some(column) = column {
            *self.columns.slot(column) = None;
        } else {
            self.columns = GraphColumnWidths::default();
        }
        if self.columns != before {
            self.save_columns();
            return true;
        }
        false
    }

    fn move_column(&mut self, x: Pixels) -> bool {
        let Some(drag) = &self.column_drag else { return false };
        let slot = self.columns.slot(drag.column);
        let next = drag.width(x);
        if *slot == next {
            return false;
        }
        *slot = next;
        true
    }

    fn finish_column_drag(&mut self, commit: bool) {
        if let Some(drag) = self.column_drag.take() {
            let slot = self.columns.slot(drag.column);
            if !commit {
                *slot = drag.previous;
            } else if *slot != drag.previous {
                self.save_columns();
            }
        }
    }

    pub(super) fn new(cx: &mut Context<HjDesk>) -> Self {
        Self {
            focus: cx.focus_handle(),
            refs_mode: false,
            scope: GraphScope::default(),
            scroll: UniformListScrollHandle::new(),
            refs_scroll: UniformListScrollHandle::new(),
            history: None,
            parked: VecDeque::new(),
            desk: None,
            author_picker: None,
            ref_stack: None,
            suppressed_ref_hover: None,
            compare_drag: None,
            columns: GraphColumnWidths::default(),
            column_drag: None,
            column_state_dir: None,
            column_store: GraphColumnStore::new(cx),
            horizontal_scroll: ScrollHandle::new(),
            #[cfg(test)]
            materialized_commit_shas: 0,
        }
    }

    fn switch_desk(&mut self, desk: Option<&str>) {
        if self.desk.as_deref() == desk {
            return;
        }
        self.desk = desk.map(str::to_owned);
        self.history = None;
        self.parked.clear();
        self.author_picker = None;
        self.compare_drag = None;
        self.scroll = UniformListScrollHandle::new();
        self.refs_scroll = UniformListScrollHandle::new();
    }

    pub(super) fn scope(&self) -> GraphScope {
        self.scope
    }

    pub(super) fn work_refs(&self, desk: &str, env: &RepoEnv) -> Option<&Arc<BTreeSet<String>>> {
        if self.desk.as_deref() != Some(desk) {
            return None;
        }
        self.work_history(env)?.branch_refs.as_ref()
    }

    pub(super) fn work_roots(&self, desk: &str, env: &RepoEnv) -> Option<&git::GraphRoots> {
        (self.desk.as_deref() == Some(desk)).then(|| self.work_history(env).map(|history| &history.roots)).flatten()
    }

    fn work_history(&self, env: &RepoEnv) -> Option<&History> {
        self.history
            .iter()
            .chain(self.parked.iter().map(|(history, _)| history))
            .find(|history| history.repo == env.id && history.path == env.path && history.scope == self.scope)
    }

    fn activate(&mut self, repo: &RepoEnv, data: Option<&model::RepoData>, roots: Option<&git::GraphRoots>) {
        let matches = |history: &History| history.repo == repo.id && history.path == repo.path && history.scope == self.scope;
        if self.history.as_ref().is_some_and(matches) {
            return;
        }
        let cached = self.parked.iter().position(|(history, _)| matches(history)).and_then(|ix| self.parked.remove(ix));
        if let Some(old) = self.history.take() {
            self.parked.push_back((old, self.scroll.clone()));
        }
        if self.parked.len() == MAX_GRAPH_HISTORIES {
            self.parked.pop_front();
        }
        let (history, scroll) = cached.unwrap_or_else(|| {
            let history = History {
                repo: repo.id.clone(),
                path: repo.path.clone(),
                scope: self.scope,
                roots: roots.cloned().unwrap_or_else(|| graph_roots(data, repo, self.scope)),
                authors: GraphAuthors::default(),
                task: None,
                stale: false,
                rows: Vec::new(),
                branch_refs: None,
                drafts: DraftRows::default(),
                selection: None,
                refs: None,
                layout: Layout::default(),
                walk: None,
                more: true,
                error: None,
                tip: None,
                reveal_from: None,
            };
            (history, UniformListScrollHandle::new())
        });
        self.history = Some(history);
        self.scroll = scroll;
        self.refs_scroll = UniformListScrollHandle::new();
        self.compare_drag = None;
    }

    fn authors(&self, repo: &str) -> Option<&GraphAuthors> {
        self.history.as_ref().filter(|history| history.repo == repo).map(|history| &history.authors)
    }

    fn authors_mut(&mut self, repo: &str) -> Option<&mut GraphAuthors> {
        self.history.as_mut().filter(|history| history.repo == repo).map(|history| &mut history.authors)
    }

    pub(super) fn invalidate_git_changes(&mut self, before: &Snapshot, update: &Snapshot) {
        self.invalidate_histories(before, update, true);
    }

    pub(super) fn invalidate(&mut self, before: &Snapshot, after: &Snapshot) {
        self.invalidate_histories(before, after, false);
    }

    fn invalidate_histories(&mut self, before: &Snapshot, after: &Snapshot, partial: bool) {
        for history in self.history.iter_mut().chain(self.parked.iter_mut().map(|(history, _)| history)) {
            let id = &history.repo;
            let new_env = after.repo_env(id);
            if partial && new_env.is_none() {
                continue;
            }
            history.refs = None;
            let (old, new) = (before.repos.iter().find(|r| r.id == *id), after.repos.iter().find(|r| r.id == *id));
            let head_changed = before.repo_env(id).zip(new_env).is_none_or(|(old, new)| graph_head_changed(old, new));
            let roots = new_env.map(|env| graph_roots(new, env, history.scope)).unwrap_or_default();
            let refs_changed = old.zip(new).is_none_or(|(old, new)| {
                old.branches.iter().map(|b| (&b.kind, &b.name, &b.sha, b.is_head)).ne(new.branches.iter().map(|b| (&b.kind, &b.name, &b.sha, b.is_head)))
                    || old.tags != new.tags
            });
            if let Some((old, new)) = old.zip(new)
                && old.branches.iter().map(|b| &b.upstream).ne(new.branches.iter().map(|b| &b.upstream))
            {
                // Update the still-visible page while a new walk is pending.
                let refs = install_commit_refs(&mut history.rows, &new.branches, id);
                if let Some(old) = &mut history.branch_refs
                    && old.as_ref() != &refs
                {
                    *old = Arc::new(refs);
                }
            }
            if refs_changed || head_changed || history.roots != roots {
                history.roots = roots;
                history.replace_on_next_load();
            }
        }
    }
}

impl GraphPane {
    pub(super) fn clear_selection(&mut self) {
        if let Some(history) = &mut self.history {
            history.selection = None;
        }
    }
}

impl History {
    fn replace_on_next_load(&mut self) {
        self.task = None;
        self.walk = None;
        self.error = None;
        self.selection = None;
        self.stale = true;
    }
}

pub(super) fn graph_roots(data: Option<&model::RepoData>, env: &RepoEnv, scope: GraphScope) -> git::GraphRoots {
    let branches = data.map_or(&[][..], |data| data.branches.as_slice());
    let mut revisions = BTreeSet::new();
    let mut detached = BTreeSet::new();
    if scope != GraphScope::Current {
        // Review Worktrees are excluded by the Snapshot. Include detached tips
        // even if they also happen to be tagged or on an omitted branch.
        for tree in env.worktrees.iter().filter(|tree| !tree.prunable && tree.path != env.path) {
            match &tree.branch {
                Some(branch) if scope == GraphScope::Recent => {
                    revisions.insert(format!("refs/heads/{branch}"));
                }
                None if !tree.sha.is_empty() => {
                    detached.insert(tree.sha.as_str());
                }
                _ => {}
            }
        }
    }
    if scope != GraphScope::All {
        let base = env.base.as_str();
        // A fully qualified base needs no inference. The usual Snapshot
        // base is a bare branch name from config or origin/HEAD.
        if base.starts_with("refs/heads/") || base.starts_with("refs/remotes/") {
            revisions.insert(base.to_owned());
        } else {
            revisions.insert(format!("refs/heads/{base}"));
            let origin = format!("origin/{base}");
            let remote = branches.iter().filter(|b| matches!(b.kind, RefKind::Remote { .. }));
            let base_remote = remote
                .clone()
                .find(|b| b.name == origin || b.name == base)
                .or_else(|| remote.filter(|b| b.bare_name() == base).min_by_key(|b| b.name.as_str()));
            revisions.insert(format!("refs/remotes/{}", base_remote.map_or(origin.as_str(), |b| b.name.as_str())));
        }
    }
    if scope == GraphScope::Recent {
        let tracked: HashSet<_> = branches.iter().filter(|b| b.kind == RefKind::Local).filter_map(|b| b.upstream.as_deref()).collect();
        let pr_sources: HashSet<_> =
            data.into_iter().flat_map(|data| &data.prs).filter(|pr| matches!(pr.state, PrState::Open | PrState::Draft)).map(|pr| pr.source.as_str()).collect();
        let (mut locals, mut remotes): (Vec<_>, Vec<_>) = branches.iter().partition(|branch| branch.kind == RefKind::Local);
        for branch in &locals {
            if matches!(branch.name.as_str(), "main" | "master" | "dev" | "develop") {
                revisions.insert(format!("refs/heads/{}", branch.name));
            }
        }
        for branch in &remotes {
            let bare = branch.bare_name();
            if matches!(bare, "main" | "master" | "dev" | "develop") || tracked.contains(branch.name.as_str()) || pr_sources.contains(bare) {
                revisions.insert(format!("refs/remotes/{}", branch.name));
            }
        }
        let newest = |branches: &mut Vec<&git::Branch>, max| {
            if branches.len() > max {
                branches.select_nth_unstable_by(max, |a, b| b.committed_at.cmp(&a.committed_at).then_with(|| a.name.cmp(&b.name)));
                branches.truncate(max);
            }
        };
        newest(&mut locals, DEFAULT_RECENT_LOCALS);
        newest(&mut remotes, DEFAULT_RECENT_REMOTES);
        revisions.extend(locals.into_iter().map(|branch| format!("refs/heads/{}", branch.name)));
        revisions.extend(remotes.into_iter().map(|branch| format!("refs/remotes/{}", branch.name)));
    }
    let all_refs = scope == GraphScope::All;
    if !detached.is_empty() {
        if let Some(head) = env.configured_worktree() {
            detached.remove(head.sha.as_str());
        }
        for branch in branches {
            if !detached.contains(branch.sha.as_str()) {
                continue;
            }
            let prefix = if branch.kind == RefKind::Local { "refs/heads/" } else { "refs/remotes/" };
            if branch.is_head || all_refs || revisions.contains(&format!("{prefix}{}", branch.name)) {
                detached.remove(branch.sha.as_str());
                if detached.is_empty() {
                    break;
                }
            }
        }
        if all_refs
            && !detached.is_empty()
            && let Some(data) = data
        {
            for tag in &data.tags {
                detached.remove(tag.sha.as_str());
            }
        }
        revisions.extend(detached.into_iter().map(str::to_owned));
    }
    git::GraphRoots { all_refs, revisions: revisions.into_iter().collect() }
}

fn graph_head_changed(old: &RepoEnv, new: &RepoEnv) -> bool {
    let old_head = old.worktrees.iter().find(|tree| tree.path == old.path);
    let new_head = new.worktrees.iter().find(|tree| tree.path == new.path);
    match (old_head, new_head) {
        (Some(old), Some(new)) => old.sha != new.sha || old.branch.is_some() != new.branch.is_some(),
        // Git reports physical Worktree paths; a configured alias may match none.
        // In that case, don't substitute main HEAD or do filesystem I/O on the UI thread.
        (None, None) => old
            .worktrees
            .iter()
            .map(|tree| (&tree.path, &tree.sha, tree.branch.is_some()))
            .ne(new.worktrees.iter().map(|tree| (&tree.path, &tree.sha, tree.branch.is_some()))),
        _ => true,
    }
}

fn graph_repository_choices<'a>(
    repos: &'a [String],
    ready: impl IntoIterator<Item = &'a str>,
    branches: &HashMap<&str, &'a str>,
) -> impl Iterator<Item = (usize, &'a str, Option<&'a str>)> {
    let ready: HashSet<_> = ready.into_iter().collect();
    let choices =
        repos.iter().map(String::as_str).enumerate().filter(|(_, id)| ready.contains(id)).map(|(ordinal, id)| (ordinal, id, branches.get(id).copied()));
    // Partition without sorting or losing the Desk ordinal used for the mark.
    let (linked, other): (Vec<_>, Vec<_>) = choices.partition(|(_, _, branch)| branch.is_some());
    linked.into_iter().chain(other)
}

fn in_repo(repo: &str, kind: Kind, name: &str) -> Selection {
    Selection::InRepo { repo: repo.to_owned(), kind, name: name.to_owned() }
}

impl HjDesk {
    fn graph_ticket_item(&self) -> Option<&hj_desk_core::workitem::WorkItem> {
        let (key, _) = self.ui.selected.as_ref()?.ticket_ref()?;
        let repo = self.active_repository()?;
        // A manual picker choice can leave a Ticket selected in Detail.
        // Never reveal a tip from a different Repository in this Graph.
        super::first_ticket_item_in_repo(&self.snapshot.items, &repo.id, key)
    }

    fn graph_repo(&self) -> Option<&RepoEnv> {
        self.active_repository()
    }

    fn graph_tip(&self, repo: &str) -> Option<&str> {
        let selected = self.ui.selected.as_ref()?;
        // Use the actual branch tip, not a substring search of display labels.
        let item = match selected {
            Selection::Ticket(_) | Selection::TicketRow { .. } => self.graph_ticket_item(),
            Selection::InRepo { repo: id, kind: Kind::Item, name } if id == repo => self.snapshot.item(repo, name),
            _ => None,
        };
        if let Some(item) = item {
            return item.local.as_ref().or(item.remote.as_ref()).map(|b| b.sha.as_str()).or_else(|| item.worktree.as_ref().map(|t| t.sha.as_str()));
        }
        let Selection::InRepo { repo: id, kind, name } = selected else { return None };
        if id != repo {
            return None;
        }
        let data = self.snapshot.repos.iter().find(|r| r.id == repo)?;
        match kind {
            Kind::Commit | Kind::Stash => Some(name),
            Kind::Local | Kind::RemoteBranch => {
                data.branches.iter().find(|b| &b.name == name && (b.kind == RefKind::Local) == (*kind == Kind::Local)).map(|b| b.sha.as_str())
            }
            Kind::Tag => data.tags.iter().find(|tag| &tag.name == name).map(|tag| tag.sha.as_str()),
            Kind::Worktree => self.snapshot.repo_env(repo)?.worktrees.iter().find(|tree| tree.path.to_str() == Some(name)).map(|tree| tree.sha.as_str()),
            _ => None,
        }
    }

    pub(super) fn sync_graph(&mut self, cx: &mut Context<Self>) {
        let desk = self.desk().map(|desk| desk.name.as_str());
        let desk_changed = desk != self.graph.desk.as_deref();
        if desk_changed {
            let desk = desk.map(str::to_owned);
            self.graph.switch_desk(desk.as_deref());
        }
        let Some(repo) = self.graph_repo() else {
            let had_history = self.graph.history.take().is_some();
            self.graph.author_picker = None;
            if had_history || desk_changed {
                self.refresh_work_for_graph(cx);
            }
            return;
        };
        if self.graph.history.as_ref().is_none_or(|history| history.repo != repo.id || history.path != repo.path || history.scope != self.graph.scope) {
            let id = repo.id.clone();
            let repo = self.snapshot.repo_env(&id).expect("active Repository is in the Snapshot");
            let data = self.snapshot.repos.iter().find(|data| data.id == id);
            let roots = self.work.graph_roots(&id, self.graph.scope);
            self.graph.activate(repo, data, roots);
            if self.graph.author_picker.as_ref().is_some_and(|picker| picker.repo != id) {
                self.graph.author_picker = None;
            }
            // Activating a repo can change scope or evict an inactive History.
            self.refresh_work_for_graph(cx);
        }
        let history = self.graph.history.as_mut().unwrap();
        if history
            .selection
            .as_ref()
            .is_some_and(|set| self.graph.refs_mode || history.selected_commit(self.ui.selected.as_ref()) != Some(history.rows[set.focus].commit.sha.as_str()))
        {
            history.selection = None;
        }
        let history = self.graph.history.as_ref().unwrap();
        if self.graph.refs_mode {
            if history.refs.is_none() {
                let refs = ref_entries(&self.snapshot, &history.repo, self.snapshot_time());
                self.graph.history.as_mut().unwrap().refs = Some(refs);
            }
            return;
        }
        let tip = self.graph_tip(&history.repo);
        if tip != history.tip.as_deref() {
            let tip = tip.map(str::to_owned);
            let history = self.graph.history.as_mut().unwrap();
            history.reveal_from = tip.as_ref().map(|_| 0);
            history.tip = tip;
        }
        let history = self.graph.history.as_mut().unwrap();
        history.drafts.sync(&self.snapshot, &history.repo, &history.rows, &self.graph.scroll);
        if let Some(from) = history.reveal_from
            && let Some(rows) = history.rows.get(from..).filter(|rows| !rows.is_empty())
        {
            if let Some(ix) = rows.iter().position(|row| Some(row.commit.sha.as_str()) == history.tip.as_deref()).map(|ix| from + ix) {
                let head = history.drafts.list_index(ix);
                let prior = ix.checked_sub(1).map_or(0, |ix| history.drafts.list_index(ix) + 1);
                self.graph.scroll.scroll_to_item(head, ScrollStrategy::Nearest);
                if prior < head {
                    // The Draft belongs with this HEAD; reveal both when near the leading edge.
                    let scroll = self.graph.scroll.0.borrow();
                    if px(prior as f32 * ROW) + scroll.base_handle.offset().y < px(0.) {
                        drop(scroll);
                        self.graph.scroll.scroll_to_item(prior, ScrollStrategy::Nearest);
                    }
                }
                history.reveal_from = None;
            } else {
                // Repaints don't re-scan commits that preceded the next page.
                history.reveal_from = Some(history.rows.len());
            }
        }
        // Selecting an older tip can reveal it after explicit paging, but
        // never grows the current commit window on its own.
        if history.error.is_none() && (history.stale || history.rows.is_empty()) {
            self.load_graph_page(cx);
        }
    }

    fn load_graph_page(&mut self, cx: &mut Context<Self>) {
        let Some((history, session)) = self.graph.history.as_mut().zip(self.session.as_ref()) else { return };
        if history.task.is_some() || (!history.stale && !history.more) {
            return;
        }
        let runner = session.backend.runner.clone();
        let path = history.path.clone();
        let key = (history.repo.clone(), history.scope, path.clone());
        let walk = history.walk.take();
        let first_page = walk.is_none();
        let authors: Vec<_> = history.authors.selected.iter().cloned().collect();
        let roots = first_page.then(|| history.roots.clone());
        let mut layout = if first_page { Layout::default() } else { history.layout.clone() };
        history.error = None;
        history.task = Some(cx.spawn(async move |owner, cx| {
            let page = cx
                .background_spawn(async move {
                    let mut walk = match walk {
                        Some(walk) => walk,
                        None => git::GraphWalk::start(&*runner, &path, &authors, &roots.expect("roots for a new walk"))?,
                    };
                    #[cfg(not(test))]
                    let page = walk.page(DEFAULT_COMMIT_LIMIT).await?;
                    // GPUI's simulated executor cannot be woken by the OS pipe.
                    // Keep its test page synchronous while still exercising real Git.
                    #[cfg(test)]
                    let page = smol::block_on(walk.page(DEFAULT_COMMIT_LIMIT))?;
                    let git::GraphPage { commits, more } = page;
                    let mut known = BTreeMap::new();
                    let rows = commits
                        .into_iter()
                        .map(|git::GraphCommit { commit, email }| {
                            let parents = if authors.is_empty() { commit.parents.as_slice() } else { &[] };
                            let mut lanes = layout.push(&commit.sha, parents, &commit.refs);
                            lanes.fold_to(MAX_RENDERED_LANES);
                            let lanes = Arc::new(lanes);
                            if authors.is_empty() {
                                let author = known.entry(email).or_insert_with(|| Author { name: commit.author.clone(), count: 0, lane: lanes.lane });
                                author.count += 1;
                            }
                            Entry { commit, lanes, refs: CommitRefs::default() }
                        })
                        .collect();
                    let me = if first_page && authors.is_empty() { git::user_email(&*runner, &path).unwrap_or_default() } else { None };
                    anyhow::Ok(Page { rows, authors: known, me, layout, walk: more.then_some(walk) })
                })
                .await;
            let _ = owner.update(cx, |this, cx| {
                let (repo, scope, path) = key;
                let matches = |history: &History| history.repo == repo && history.scope == scope && history.path == path;
                let graph = &mut this.graph;
                let active = graph.history.as_ref().is_some_and(matches);
                let history =
                    if active { graph.history.as_mut() } else { graph.parked.iter_mut().map(|(history, _)| history).find(|history| matches(history)) };
                let Some(history) = history else { return };
                history.task = None;
                match page {
                    Ok(mut page) => {
                        let branches = this.snapshot.repos.iter().find(|repo| repo.id == history.repo).map_or(&[][..], |repo| repo.branches.as_slice());
                        let refs = install_commit_refs(&mut page.rows, branches, &history.repo);
                        if first_page {
                            if history.branch_refs.as_deref() != Some(&refs) {
                                history.branch_refs = Some(Arc::new(refs));
                            }
                        } else if let Some(prior) = &mut history.branch_refs
                            && refs.iter().any(|name| !prior.contains(name))
                        {
                            Arc::make_mut(prior).extend(refs);
                        }
                        let authors = &mut history.authors;
                        // A new unfiltered walk replaces its counts. Filtered
                        // pages never double-count or discard the known choices.
                        if authors.selected.is_empty() {
                            if first_page {
                                authors.known.clear();
                                authors.me = page.me;
                            }
                            for (email, author) in page.authors {
                                let count = author.count;
                                let known = authors.known.entry(email).or_insert(Author { count: 0, ..author });
                                known.count += count;
                            }
                            if let Some(email) = &authors.me {
                                authors.known.entry(email.clone()).or_insert_with(|| Author {
                                    name: email.split_once('@').map_or(email.as_str(), |(name, _)| name).to_owned(),
                                    ..Default::default()
                                });
                            }
                        }
                        if first_page {
                            history.rows = page.rows;
                            history.drafts = DraftRows::default();
                            history.selection = None;
                            if history.reveal_from.is_some() {
                                history.reveal_from = Some(0);
                            }
                        } else {
                            history.rows.extend(page.rows);
                        }
                        history.stale = false;
                        history.layout = page.layout;
                        history.more = page.walk.is_some();
                        history.walk = page.walk;
                    }
                    Err(err) => {
                        history.more = false;
                        history.error = Some(format!("{err:#}"));
                    }
                }
                if scope == this.graph.scope {
                    this.refresh_work_for_graph(cx);
                }
                if active {
                    cx.notify();
                }
            });
        }));
    }

    fn change_graph_authors(&mut self, repo: &str, author: Option<(&str, bool)>, cx: &mut Context<Self>) {
        let Some(history) = self.graph.history.as_mut().filter(|history| history.repo == repo) else { return };
        let selected = &mut history.authors.selected;
        match author {
            Some((email, true)) => {
                selected.insert(email.to_owned());
            }
            Some((email, false)) => {
                selected.remove(email);
            }
            None => selected.clear(),
        }
        history.replace_on_next_load();
        self.sync_graph(cx);
        cx.notify();
    }

    pub(super) fn select_graph_revision(&mut self, selection: Selection, window: &mut Window, cx: &mut Context<Self>) {
        self.graph.focus.focus(window, cx);
        match &selection {
            // A remote is an exact ref, not a bare Work Item name that Reveal can resolve again.
            Selection::InRepo { repo, kind: Kind::Item | Kind::Local | Kind::Tag, name } => {
                self.ui.selected = Some(selection.clone());
                self.apply_view(repo, ViewOp::Reveal(name.clone()), window, cx);
            }
            Selection::InRepo { repo, kind: Kind::Commit, .. }
                if self.ui.reveal.is_none() && self.active_repository().is_some_and(|active| &active.id == repo) =>
            {
                self.ui.selected = Some(selection);
                // Neither list's rows depend on a commit selection. Work stores its highlight
                // separately; Tickets and Pull Requests derive theirs from the current selection.
                self.work.clear_selection();
                self.rebuild_toolbar();
                if self.graph_selected_commits().is_none() {
                    self.ensure_detail(window, cx);
                }
                cx.notify();
            }
            _ => {
                self.ui.selected = Some(selection);
                self.rebuild(window, cx);
                if self.graph_selected_commits().is_none() {
                    self.reload_detail(window, cx);
                }
            }
        }
    }

    fn click_graph_commit(&mut self, ix: usize, row: &Selection, event: &gpui_kit::ClickEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(history) = &mut self.graph.history else { return };
        if !history.rows.get(ix).is_some_and(|entry| history.selected_commit(Some(row)) == Some(entry.commit.sha.as_str())) {
            return;
        }
        let modifiers = event.modifiers();
        if event.click_count() == 1
            && modifiers == Modifiers::default()
            && self.ui.selected.as_ref() == Some(row)
            && history.selection.as_ref().is_none_or(|set| set.rows.as_slice() == [ix])
        {
            self.graph.focus.focus(window, cx);
            self.clear_selection(window, cx);
            return;
        }
        let mut set = history.selection.take();
        if !modifiers.shift && !modifiers.secondary(cx) {
            self.select_graph_revision(row.clone(), window, cx);
            return;
        }
        if set.is_none()
            && let Some(current) = history.selected_commit(self.ui.selected.as_ref())
            && let Some(focus) = history.rows.iter().position(|entry| entry.commit.sha == current)
        {
            set = Some(CommitSelection { anchor: focus, focus, rows: vec![focus], action: None });
        }
        let mut set = set.unwrap_or(CommitSelection { anchor: ix, focus: ix, rows: Vec::new(), action: None });
        let changed = if modifiers.shift {
            let (start, end) = (set.anchor.min(ix), set.anchor.max(ix));
            let changed = set.rows.len() != end - start + 1 || set.rows.first() != Some(&start) || set.rows.last() != Some(&end);
            if changed {
                set.rows = (start..=end).collect();
            }
            set.focus = ix;
            changed
        } else {
            match set.rows.binary_search(&ix) {
                Err(at) => {
                    set.rows.insert(at, ix);
                    set.focus = ix;
                }
                Ok(at) => {
                    set.rows.remove(at);
                    let Some(&first) = set.rows.first() else {
                        self.graph.focus.focus(window, cx);
                        self.clear_selection(window, cx);
                        return;
                    };
                    if set.focus == ix {
                        set.focus = if set.rows.binary_search(&set.anchor).is_ok() { set.anchor } else { first };
                    }
                }
            }
            true
        };
        if changed {
            set.action = (set.rows.len() >= 2).then(|| {
                let shas: Arc<[String]> = set.rows.iter().map(|&ix| history.rows[ix].commit.sha.clone()).collect();
                #[cfg(test)]
                {
                    self.graph.materialized_commit_shas += shas.len();
                }
                let disabled = self.snapshot.repo_env(&history.repo).and_then(|repo| action::multi_cherry_pick_problem(repo, &shas));
                CommitAction { target: Target::Commits { repo: history.repo.clone(), shas }, disabled }
            });
        }
        let selection = in_repo(&history.repo, Kind::Commit, &history.rows[set.focus].commit.sha);
        history.selection = Some(set);
        self.select_graph_revision(selection, window, cx);
    }

    pub(super) fn collapse_graph_selection(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.graph_selected_commits().is_none() {
            return false;
        }
        let history = self.graph.history.as_mut().unwrap();
        let set = history.selection.take().unwrap();
        let anchor = in_repo(&history.repo, Kind::Commit, &history.rows[set.anchor].commit.sha);
        self.select_graph_revision(anchor, window, cx);
        true
    }

    fn active_commit_selection(&self) -> Option<(&History, &CommitSelection, &CommitAction)> {
        let history = self.graph.history.as_ref()?;
        let set = history.selection.as_ref()?;
        let action = set.action.as_ref()?;
        if self.graph.refs_mode || history.selected_commit(self.ui.selected.as_ref()) != Some(history.rows[set.focus].commit.sha.as_str()) {
            return None;
        }
        Some((history, set, action))
    }

    pub(super) fn graph_selected_commits(&self) -> Option<impl DoubleEndedIterator<Item = &Commit> + ExactSizeIterator> {
        let (history, set, _) = self.active_commit_selection()?;
        Some(set.rows.iter().map(|&ix| &history.rows[ix].commit))
    }

    pub(super) fn graph_commit_action(&self) -> Option<(Target, usize, Option<&'static str>)> {
        let (_, set, action) = self.active_commit_selection()?;
        Some((action.target.clone(), set.rows.len(), action.disabled))
    }

    pub(super) fn graph_commit_target(&self) -> Option<Target> {
        self.graph_commit_action().map(|(target, _, _)| target)
    }

    fn click_graph_ref(&mut self, selection: Selection, target: &Target, click_count: usize, window: &mut Window, cx: &mut Context<Self>) {
        // A local branch held by a Worktree already selects its Work Item here.
        self.select_graph_revision(selection, window, cx);
        const CHECKOUT: &str = "branch.checkout";
        if click_count == 2
            && matches!(target, Target::Branch { .. })
            && let Some(session) = &self.session
            && action::menu(target, &self.snapshot.env(&session.config)).iter().any(|item| item.id == CHECKOUT && item.disabled.is_none())
        {
            self.invoke(target.clone(), CHECKOUT, window, cx);
        }
    }

    fn ref_stack_context(&self, anchor: &RefStackAnchor) -> bool {
        !self.graph.refs_mode
            && !self.changes.active
            && self.graph.history.as_ref().is_some_and(|history| {
                history.repo == anchor.repo
                    && history
                        .rows
                        .get(anchor.index)
                        .is_some_and(|row| row.commit.sha == anchor.sha && row.refs.stack().is_some_and(|refs| Arc::ptr_eq(refs, &anchor.items)))
            })
    }

    fn ref_stack_current(&self, stack: &GraphRefStack, window: &Window) -> bool {
        self.ref_stack_context(&stack.anchor)
            && stack.viewport == window.viewport_size()
            && stack.scroll_offset == self.graph.scroll.0.borrow().base_handle.offset()
            && stack.horizontal_offset == self.graph.horizontal_scroll.offset()
    }

    fn open_ref_stack(&mut self, anchor: RefStackAnchor, trigger: Bounds<Pixels>, keyboard: bool, window: &mut Window, cx: &mut Context<Self>) {
        if !self.ref_stack_context(&anchor) || cx.has_active_drag() || (!keyboard && self.graph.suppressed_ref_hover.is_some()) {
            return;
        }
        if let Some(stack) = self.graph.ref_stack.as_mut() {
            // Moving over an adjacent trigger during the leave grace period must not steal the card.
            if keyboard && stack.anchor.trigger == anchor.trigger {
                stack.leave = None;
                stack.focus.focus(window, cx);
                cx.notify();
            }
            return;
        }
        let viewport = window.viewport_size();
        let base_scroll = &self.graph.scroll.0.borrow().base_handle;
        let bottom = base_scroll.bounds().bottom() + Scrollbar::width();
        let refs = &mut self.graph.history.as_mut().expect("validated stack history").rows[anchor.index].refs;
        let width = refs.stack_width(window, GraphRefStack::width_cap(viewport.width));
        let (bounds, flipped) = GraphRefStack::position(trigger, viewport, bottom, width, anchor.items.len());
        let scroll = UniformListScrollHandle::new();
        if flipped {
            scroll.scroll_to_item(anchor.items.len() - 2, ScrollStrategy::Bottom);
        }
        let focused = usize::from(matches!(anchor.items[0], CommitChip::DetachedHead));
        let focus = cx.focus_handle();
        if keyboard {
            focus.focus(window, cx);
        }
        let owner = cx.weak_entity();
        let id = window.window_handle().window_id();
        let keys = cx.intercept_keystrokes(move |event, window, cx| {
            if window.window_handle().window_id() == id {
                let _ = owner.update(cx, |desk, cx| desk.ref_stack_key(&event.keystroke, window, cx));
            }
        });
        self.graph.suppressed_ref_hover = None;
        self.graph.ref_stack = Some(GraphRefStack {
            anchor,
            trigger_bounds: trigger,
            bounds,
            viewport,
            scroll_offset: base_scroll.offset(),
            horizontal_offset: self.graph.horizontal_scroll.offset(),
            flipped,
            scroll,
            focus,
            focused,
            leave: None,
            menu: false,
            _keys: keys,
        });
        cx.notify();
    }

    fn close_ref_stack(&mut self, restore_focus: bool, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(stack) = self.graph.ref_stack.take() {
            let pointer = window.mouse_position();
            // After dismissing, even a secondary row can expose another ref trigger under the pointer.
            if restore_focus || stack.contains(pointer) {
                self.graph.suppressed_ref_hover = Some(pointer);
            }
            if restore_focus {
                stack.anchor.trigger.focus(window, cx);
            } else if stack.focus.is_focused(window) {
                self.graph.focus.focus(window, cx);
            }
            cx.notify();
        }
    }

    fn ref_stack_leave(&mut self, outside_window: bool, window: &Window, cx: &mut Context<Self>) {
        let menu_open = self.render_action_popup().is_some();
        let Some(stack) = self.graph.ref_stack.as_mut() else { return };
        if (!outside_window && stack.contains(window.mouse_position())) || (stack.menu && menu_open) || stack.focus.is_focused(window) {
            stack.leave = None;
        } else if stack.leave.is_none() {
            stack.leave = Some(cx.spawn_in(window, async move |desk, cx| {
                cx.background_executor().timer(REF_STACK_LEAVE).await;
                let _ = desk.update_in(cx, |desk, window, cx| desk.close_ref_stack(false, window, cx));
            }));
        }
    }

    fn ref_stack_menu(&mut self, target: &Target, position: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        self.open_menu(target.clone(), position, window, cx);
        if self.render_action_popup().is_some()
            && let Some(stack) = self.graph.ref_stack.as_mut()
        {
            stack.menu = true;
            stack.leave = None;
        }
    }

    fn ref_stack_key(&mut self, key: &gpui_kit::Keystroke, window: &mut Window, cx: &mut Context<Self>) {
        let Some(stack) = self.graph.ref_stack.as_ref() else { return };
        if stack.menu && self.render_action_popup().is_some() {
            // The positioned registry menu owns Escape and other keys until it dismisses.
            return;
        }
        if key.key == "escape" {
            self.close_ref_stack(true, window, cx);
        } else if key.key == "tab" && (stack.focus.is_focused(window) || stack.anchor.trigger.is_focused(window)) {
            self.close_ref_stack(true, window, cx);
            if key.modifiers.shift {
                window.focus_prev(cx);
            } else {
                window.focus_next(cx);
            }
        } else if !stack.focus.is_focused(window) {
            if !stack.anchor.trigger.is_focused(window) || !matches!(key.key.as_str(), "enter" | "space") {
                return;
            }
            stack.focus.focus(window, cx);
            cx.notify();
        } else {
            let first = usize::from(matches!(stack.anchor.items[0], CommitChip::DetachedHead));
            let last = stack.anchor.items.len() - 1;
            let current = stack.focused;
            let (top, bottom) = if stack.flipped { (last, first) } else { (first, last) };
            let next = match key.key.as_str() {
                "enter" => {
                    if let StackRef(_, _, _, _, Some(target)) = stack.anchor.items[current].stack_row() {
                        let target = target.clone();
                        self.activate_graph_ref(&target, 1, true, window, cx);
                    }
                    cx.stop_propagation();
                    return;
                }
                "up" if stack.flipped => (current + 1).min(last),
                "down" if !stack.flipped => (current + 1).min(last),
                "up" | "down" => current.saturating_sub(1).max(first),
                "home" => top,
                "end" => bottom,
                _ => return,
            };
            let stack = self.graph.ref_stack.as_mut().unwrap();
            stack.focused = next;
            if next > 0 {
                let slot = stack.visual_slot(next) - usize::from(!stack.flipped);
                stack.scroll.scroll_to_item(slot, ScrollStrategy::Nearest);
            }
            cx.notify();
        }
        cx.stop_propagation();
    }

    fn activate_graph_ref(&mut self, target: &Target, count: usize, retain_ref_focus: bool, window: &mut Window, cx: &mut Context<Self>) {
        let selection = match target {
            Target::Branch { repo, name, kind, .. } => branch_selection(repo, name, kind, || self.snapshot.item(repo, name).is_some()),
            Target::Tag { repo, name } => in_repo(repo, Kind::Tag, name),
            _ => return,
        };
        let focused = self.graph.ref_stack.as_ref().filter(|stack| retain_ref_focus && stack.focus.is_focused(window)).map(|stack| stack.focus.clone());
        self.click_graph_ref(selection, target, count, window, cx);
        if let Some(focus) = focused {
            focus.focus(window, cx);
        }
    }

    fn graph_repository_menu(&self, popup: PopupMenu, owner: &WeakEntity<Self>, cx: &App) -> PopupMenu {
        let Some(desk) = self.desk() else { return popup };
        let mut branches = HashMap::new();
        if let Some((key, _)) = self.ui.selected.as_ref().and_then(Selection::ticket_ref) {
            for item in self.snapshot.items.iter().filter(|item| item.tickets.contains(key)) {
                branches.entry(item.repo.as_str()).or_insert(item.branch.as_str());
            }
        }
        let ready = self.snapshot.envs.iter().map(|env| env.id.as_str());
        let active = self.active_repository();
        let is_dark = cx.theme().mode.is_dark();
        graph_repository_choices(&desk.repos, ready, &branches).fold(
            popup.accessibility_label("Switch repository").min_w(px(216.)).max_w(px(320.)),
            |popup, (ordinal, id, branch)| {
                let branch = branch.map(|name| SharedString::from(name.to_owned()));
                let checked = active.is_some_and(|current| current.id == id);
                let color = repo_mark_color_at(desk.repos.len(), ordinal, is_dark);
                let id: SharedString = id.to_owned().into();
                let label = branch.as_ref().map_or_else(|| id.clone(), |branch| format!("{id}: {branch}").into());
                let name = id.clone();
                let row = PopupMenuItem::element(move |_, cx| {
                    h_flex()
                        .min_w_0()
                        .gap_2()
                        .when_some(color, |row, color| row.child(repo_mark_dot(color)))
                        .child(div().min_w_0().max_w(px(108.)).truncate().text_ellipsis_middle().child(name.clone()))
                        .when_some(branch.clone(), |row, branch| {
                            row.child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_ellipsis_middle()
                                    .text_size(ROW_META_FONT)
                                    .text_color(cx.theme().muted_foreground)
                                    .child(branch),
                            )
                        })
                })
                .accessibility_label(label)
                .checked(checked);
                let desk = desk.name.clone();
                let owner = owner.clone();
                popup.item(row.on_click(move |_, _, cx| {
                    let _ = owner.update(cx, |desk_view, cx| desk_view.choose_active_repository(&desk, &id, cx));
                }))
            },
        )
    }

    fn render_graph_repository(&self, repo: &str, cx: &Context<Self>) -> AnyElement {
        let name = div().min_w_0().truncate().text_ellipsis_middle().text_size(UI_FONT).text_color(cx.theme().muted_foreground).child(repo.to_owned());
        let Some(color) = self.desk().and_then(|desk| repo_mark(desk, repo, cx)) else {
            return name.id("graph-repository").test_support().role(Role::Label).aria_label(repo.to_owned()).into_any_element();
        };
        let owner = cx.weak_entity();
        dropdown_trigger("graph-repository")
            .ghost()
            .small()
            .h(HEADER_CONTROL_H)
            .min_w_0()
            .max_w(px(144.))
            .flex_shrink_1()
            .dropdown_caret(true)
            .accessibility_label(repo.to_owned())
            .tooltip(format!("Switch repository · {repo}"))
            .child(repo_mark_dot(color))
            .child(name)
            .dropdown_menu(move |popup, _, cx| {
                let Some(desk) = owner.upgrade() else { return popup };
                desk.read(cx).graph_repository_menu(popup, &owner, cx)
            })
            .into_any_element()
    }

    pub(super) fn render_graph(&self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let history = self.graph.history.as_ref();
        let track = cx.theme().tokens.tab_bar_segmented;
        let modes = [
            ("graph-show-history", "Graph", !self.graph.refs_mode && !self.changes.active),
            ("graph-show-refs", "Refs", self.graph.refs_mode && !self.changes.active),
            ("graph-show-changes", "Changes", self.changes.active),
        ];
        let tabs = ButtonGroup::new("graph-modes").gap_0p5().children(modes.into_iter().enumerate().map(|(index, (id, label, selected))| {
            let focus = window.use_keyed_state(("graph-mode-focus", index), cx, |_, cx| cx.focus_handle()).read(cx).clone();
            let theme = cx.theme();
            Button::new(id)
                .accessibility_id(id)
                .desk_label(label)
                .xsmall()
                .h(HEADER_CONTROL_H - gpui_kit::rems(2. / super::BASE_REM))
                .px_1p5()
                .rounded_sm()
                .ghost()
                .selected(selected)
                .when(selected, |button| button.bg(theme.tokens.background))
                .track_focus(&focus)
                .focus_ring(false)
                // Reserve the stroke inside the pill; focus never changes its layout.
                .border_2()
                .border_color(if focus.is_focused(window) { theme.ring } else { theme.transparent })
                // Keyboard/AX activation calls the button directly; it does not bubble to the group callback.
                .on_click(cx.listener(move |this, _, window, cx| {
                    if index == 2 {
                        this.show_changes(window, cx);
                        return;
                    }
                    this.close_changes(window, cx);
                    this.graph.refs_mode = index == 1;
                    if this.graph.refs_mode {
                        this.graph.author_picker = None;
                    }
                    this.graph.focus.focus(window, cx);
                    cx.notify();
                }))
        }));
        let header = h_flex()
            .id("graph-header")
            .test_support()
            .h(PANE_HEADER_H)
            .flex_none()
            .gap_2()
            .px_3()
            .border_b_1()
            .border_color(cx.theme().border)
            .child(h_flex().id("graph-tabs").test_support().h(HEADER_CONTROL_H).flex_none().px_0p5().rounded_sm().bg(track).child(tabs))
            .when_some(history, |header, h| header.child(self.render_graph_repository(&h.repo, cx)))
            .child(div().flex_1())
            .when_some(history.filter(|_| !self.graph.refs_mode && !self.changes.active), |header, h| {
                let owner = cx.weak_entity();
                let scope = self.graph.scope;
                let control = dropdown_trigger("graph-scope")
                    .small()
                    .h(HEADER_CONTROL_H)
                    .ghost()
                    .dropdown_caret(true)
                    .accessibility_label(format!("Graph scope: {}", scope.label()))
                    .tooltip(scope.description())
                    .child(scope.label())
                    .dropdown_menu(move |mut menu, _, _| {
                        for choice in GraphScope::ALL {
                            let owner = owner.clone();
                            menu = menu.item(PopupMenuItem::new(choice.label()).checked(choice == scope).on_click(move |_, _, cx| {
                                let _ = owner.update(cx, |desk, cx| {
                                    if desk.graph.scope != choice {
                                        desk.graph.scope = choice;
                                        desk.graph.author_picker = None;
                                        desk.sync_graph(cx);
                                        cx.notify();
                                    }
                                });
                            }));
                        }
                        menu
                    });
                let selected = h.selection.as_ref().map_or(0, |set| set.rows.len());
                let count: Option<SharedString> = if h.error.is_some() {
                    None
                } else if h.rows.is_empty() && h.more {
                    Some("Loading…".into())
                } else {
                    Some(format!("{}{} commits", h.rows.len(), if h.more { "+" } else { "" }).into())
                };
                header
                    .child(control)
                    .when(selected >= 2, |header| {
                        header.child(
                            div()
                                .id("graph-selected-count")
                                .test_support()
                                .aria_label(format!("{selected} selected"))
                                .text_size(ROW_META_FONT)
                                .text_color(cx.theme().muted_foreground)
                                .font_features(tabular_numbers())
                                .child(format!("{selected} selected ·")),
                        )
                    })
                    .when_some(count, |header, count| {
                        header.child(
                            div()
                                .id("graph-commit-count")
                                .test_support()
                                .role(Role::Label)
                                .aria_label(count.clone())
                                .text_size(ROW_META_FONT)
                                .text_color(cx.theme().muted_foreground)
                                .font_features(tabular_numbers())
                                .child(count),
                        )
                    })
            });
        let body = if self.changes.active {
            self.render_changes(cx)
        } else {
            match history {
                None if self.loading() => div().px_3().py_2().child(Spinner::new().small()).into_any_element(),
                None => self.repositories_empty_state("graph-connect-message", "graph-connect", None, cx).into_any_element(),
                Some(history) if self.graph.refs_mode => self.render_refs(history, cx),
                Some(_) => {
                    let owner = cx.weak_entity();
                    // Pane splits can change independently of the window. Use the actual
                    // allocated viewport without feeding a measured size back into state.
                    gpui_kit::container_query(move |size, window, cx| {
                        let rem = window.rem_size();
                        owner
                            .update(cx, |desk, cx| desk.graph.history.as_ref().map(|history| desk.render_history(history, size.width, rem, cx)))
                            .ok()
                            .flatten()
                            .unwrap_or_else(|| div().into_any_element())
                    })
                    .into_any_element()
                }
            }
        };
        v_flex()
            .id("graph-pane")
            .accessibility_id("graph-pane")
            .test_support()
            .role(Role::Group)
            .aria_label("Graph pane")
            .track_focus(&self.graph.focus)
            .size_full()
            .min_w_0()
            .min_h_0()
            .relative()
            .on_action(cx.listener(|this, _: &super::ExitFilter, _, cx| {
                if this.graph.column_drag.is_some() {
                    this.graph.finish_column_drag(false);
                    cx.notify();
                } else {
                    cx.propagate();
                }
            }))
            .child(header)
            .child(div().flex_1().min_h_0().child(body))
            .child(Self::column_drag_events(cx.weak_entity(), self.graph.column_drag.is_some()))
            .children(self.render_graph_ref_stack(window, cx))
            .when(self.graph.ref_stack.is_some() || self.graph.suppressed_ref_hover.is_some(), |graph| graph.child(Self::ref_stack_events(cx.weak_entity())))
            .into_any_element()
    }

    fn render_graph_ref_stack(&self, window: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let stack = self.graph.ref_stack.as_ref()?;
        let owner = cx.weak_entity();
        if !self.ref_stack_current(stack, window) {
            window.defer(cx, move |window, cx| {
                let _ = owner.update(cx, |desk, cx| desk.close_ref_stack(false, window, cx));
            });
            return None;
        }
        if stack.menu && self.render_action_popup().is_none() {
            let owner = owner.clone();
            window.defer(cx, move |window, cx| {
                let _ = owner.update(cx, |desk, cx| {
                    if let Some(stack) = &mut desk.graph.ref_stack {
                        stack.menu = false;
                    }
                    desk.ref_stack_leave(false, window, cx);
                });
            });
        }
        let length = stack.anchor.items.len();
        let flipped = stack.flipped;
        let focus = stack.focus.clone();
        let focused = stack.focused;
        let anchor = stack.anchor.clone();
        let primary = render_stack_ref(&anchor, 0, (focused == 0).then_some(&focus), &owner, window, cx);
        let list = gpui_kit::uniform_list("graph-ref-stack-siblings", length - 1, move |range, window, cx| {
            range
                .map(|slot| {
                    let index = if flipped { length - 1 - slot } else { slot + 1 };
                    render_stack_ref(&anchor, index, (focused == index).then_some(&focus), &owner, window, cx)
                })
                .collect()
        })
        .w_full()
        .h((stack.bounds.size.height - REF_STACK_ROW - REF_STACK_BORDER * 2.).max(px(0.)))
        .flex_none()
        .track_scroll(&stack.scroll);
        let mut rows = v_flex().id("graph-ref-stack-list").accessibility_id("graph-ref-stack-list").role(Role::List).aria_label("Commit refs").test_support();
        rows = if flipped { rows.child(list).child(primary) } else { rows.child(primary).child(list) };
        let card = v_flex()
            .id("graph-ref-stack")
            .accessibility_id("graph-ref-stack")
            .role(Role::Group)
            .aria_label("Refs on this commit")
            .test_support()
            .block_mouse_except_scroll()
            .w(stack.bounds.size.width)
            .h(stack.bounds.size.height)
            .rounded(cx.theme().radius)
            .bg(cx.theme().popover)
            .border_1()
            .border_color(cx.theme().border)
            .shadow_md()
            .child(rows);
        Some(deferred(anchored().position(stack.bounds.origin).child(card)).with_priority(gpui_kit::base::POPUP_PRIORITY - 1).into_any_element())
    }

    fn ref_stack_events(owner: WeakEntity<Self>) -> impl IntoElement {
        canvas(
            |_, _, _| (),
            move |_, (), window, _| {
                let moved = owner.clone();
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                    if phase.capture() {
                        let _ = moved.update(cx, |desk, cx| {
                            if desk.graph.suppressed_ref_hover.is_some_and(|position| position != event.position) {
                                desk.graph.suppressed_ref_hover = None;
                                cx.notify();
                            }
                            desk.ref_stack_leave(false, window, cx);
                        });
                    }
                });
                let exited = owner.clone();
                window.on_mouse_event(move |_: &MouseExitEvent, phase, window, cx| {
                    if phase.capture() {
                        let _ = exited.update(cx, |desk, cx| {
                            desk.graph.suppressed_ref_hover = None;
                            desk.ref_stack_leave(true, window, cx);
                        });
                    }
                });
                let clicked = owner.clone();
                window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
                    if phase.capture() {
                        let _ = clicked.update(cx, |desk, cx| {
                            if let Some(stack) = &desk.graph.ref_stack
                                && !stack.contains(event.position)
                                && !(stack.menu && desk.render_action_popup().is_some())
                            {
                                desk.close_ref_stack(false, window, cx);
                            }
                        });
                    }
                });
                let scrolled = owner.clone();
                window.on_mouse_event(move |event: &ScrollEvent, phase, window, cx| {
                    if phase.capture() {
                        let _ = scrolled.update(cx, |desk, cx| {
                            let Some(stack) = &desk.graph.ref_stack else { return };
                            if stack.bounds.contains(&event.position) && !(stack.menu && desk.render_action_popup().is_some()) {
                                let list = &stack.scroll.0.borrow().base_handle;
                                let delta = event.delta.pixel_delta(REF_STACK_ROW);
                                let y = (list.offset().y + delta.y).clamp(-list.max_offset().y, px(0.));
                                list.set_offset(point(px(0.), y));
                                cx.stop_propagation();
                                cx.notify();
                            } else if desk.graph.scroll.0.borrow().base_handle.bounds().contains(&event.position)
                                && !(stack.menu && desk.render_action_popup().is_some())
                            {
                                desk.close_ref_stack(false, window, cx);
                            }
                        });
                    }
                });
            },
        )
        .absolute()
        .size_0()
    }

    fn column_drag_events(owner: WeakEntity<Self>, dragging: bool) -> impl IntoElement {
        // Capture outside the header too: the pointer can leave the moving handle or Graph pane.
        canvas(
            |_, _, _| (),
            move |_, (), window, _| {
                if dragging {
                    window.set_window_cursor_style(CursorStyle::ResizeLeftRight);
                }
                let moving = owner.clone();
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                    if !phase.capture() || event.pressed_button != Some(MouseButton::Left) {
                        return;
                    }
                    if let Some(desk) = moving.upgrade().filter(|desk| desk.read(cx).graph.column_drag.is_some()) {
                        desk.update(cx, |desk, cx| {
                            if desk.graph.move_column(event.position.x) {
                                cx.notify();
                            }
                            cx.stop_propagation();
                        });
                    }
                });
                let releasing = owner.clone();
                window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
                    if !phase.capture() || event.button != MouseButton::Left {
                        return;
                    }
                    if let Some(desk) = releasing.upgrade().filter(|desk| desk.read(cx).graph.column_drag.is_some()) {
                        desk.update(cx, |desk, cx| {
                            desk.graph.move_column(event.position.x);
                            desk.graph.finish_column_drag(true);
                            cx.notify();
                            cx.stop_propagation();
                        });
                    }
                });
            },
        )
        .absolute()
        .size_0()
    }

    fn column_resize_handle(&self, column: Column, width: f32, cx: &Context<Self>) -> impl IntoElement {
        let (id, label) = column.handle();
        let border = cx.theme().border;
        let accent = cx.theme().primary;
        let dragging = self.graph.column_drag.as_ref().is_some_and(|drag| drag.column == column);
        let (min, max) = column.limits();
        div()
            .id(id)
            .accessibility_id(id)
            .test_support()
            .role(Role::Splitter)
            .aria_label(label)
            .aria_orientation(gpui_kit::Orientation::Vertical)
            .aria_numeric_value(width.into())
            .aria_min_numeric_value(min.into())
            .aria_max_numeric_value(max.into())
            .w(px(COLUMN_GAP))
            .h_full()
            .flex_none()
            .flex()
            .justify_center()
            .cursor(CursorStyle::ResizeLeftRight)
            .group(id)
            .child(
                div()
                    .id("graph-resize-hairline")
                    .test_support()
                    .h_full()
                    .w(px(1.))
                    .bg(if dragging { accent } else { border })
                    .group_hover(id, |style| style.bg(accent)),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |desk, event: &MouseDownEvent, window, cx| {
                    desk.graph.focus.focus(window, cx);
                    if event.click_count == 2 {
                        if desk.graph.reset_columns(Some(column)) {
                            cx.notify();
                        }
                    } else {
                        desk.graph.column_drag =
                            Some(ColumnDrag { column, origin_x: event.position.x, origin_width: width, previous: *desk.graph.columns.slot(column) });
                        cx.notify();
                    }
                    cx.stop_propagation();
                }),
            )
    }

    fn render_history(&self, history: &History, viewport: Pixels, rem: Pixels, cx: &mut Context<Self>) -> AnyElement {
        let owner = cx.weak_entity();
        let now = self.snapshot_time();
        let scale = super::ui_scale(rem);
        let row_h = ROW * scale;
        let count = history.rows.len() + history.drafts.placed.len();
        let author_count = self.graph.authors(&history.repo).map_or(0, |authors| authors.selected.len());
        let defaults = self.graph.columns == GraphColumnWidths::default();
        let columns = self.graph.columns.layout(viewport, scale);
        let width = |column| px(columns.width(column));
        let list = gpui_kit::uniform_list("graph-list", count, move |range, window, cx| {
            let Some(entity) = owner.upgrade() else { return Vec::new() };
            entity.update(cx, |desk, cx| {
                let Some(history) = &desk.graph.history else { return Vec::new() };
                range
                    .filter_map(|ix| {
                        if let Some((draft, head)) = history.drafts.at(ix) {
                            let stat = desk.snapshot.draft(&history.repo, &draft.path)?;
                            Some(draft_row(draft, stat, &history.rows[head], history, columns, &owner, cx))
                        } else {
                            let commit = history.drafts.commit_index(ix);
                            history.rows.get(commit).map(|entry| {
                                let open =
                                    desk.graph.ref_stack.as_ref().is_some_and(|stack| stack.anchor.index == commit && desk.ref_stack_current(stack, window));
                                commit_row((commit, entry), history, columns, (now, author_count > 0), (open, &owner), window, cx)
                            })
                        }
                    })
                    .collect()
            })
        })
        .size_full()
        .track_scroll(&self.graph.scroll)
        .test_support();
        let error = history.error.as_ref().map(|error| {
            h_flex().gap_2().px_3().text_size(ROW_META_FONT).text_color(cx.theme().warning).child(div().flex_1().truncate().child(error.clone())).child(
                Button::new("graph-retry").small().desk_label("Retry").on_click(cx.listener(|this, _, _, cx| {
                    if let Some(history) = this.graph.history.as_mut() {
                        history.replace_on_next_load();
                    }
                    this.sync_graph(cx);
                    cx.notify();
                })),
            )
        });
        let handle = |column| self.column_resize_handle(column, columns.width(column), cx);
        let menu_owner = cx.weak_entity();
        let heading = h_flex()
            .id("graph-column-header")
            .accessibility_id("graph-column-header")
            .test_support()
            .role(Role::Group)
            .aria_label("Commit history columns")
            .h(px(row_h))
            .flex_none()
            .px(px(COLUMN_INSET))
            .relative()
            .text_size(ROW_META_FONT)
            .font_semibold()
            .text_color(cx.theme().muted_foreground)
            .child(div().id("graph-column-lanes").test_support().w(width(Column::Lanes)).flex_none().truncate().child(observed_graph_text("GRAPH")))
            .child(handle(Column::Lanes))
            .child(div().id("graph-column-refs").test_support().w(width(Column::Refs)).flex_none().truncate().child("BRANCH / TAG"))
            .child(handle(Column::Refs))
            .child(div().id("graph-column-description").test_support().flex_1().min_w(px(columns.description_min)).truncate().child("DESCRIPTION"))
            .child(handle(Column::Author))
            .child(self.graph_author_header(&history.repo, author_count, width(Column::Author), cx))
            .child(handle(Column::Date))
            .child(div().id("graph-column-date").test_support().w(width(Column::Date)).flex_none().truncate().child("DATE"))
            .child(handle(Column::Commit))
            .child(div().id("graph-column-commit").test_support().w(width(Column::Commit)).flex_none().truncate().child("COMMIT"))
            .child(div().absolute().bottom_0().left_0().right_0().h(px(1.)).bg(cx.theme().border))
            .context_menu(move |menu, _, _| {
                let owner = menu_owner.clone();
                let disabled = defaults;
                menu.item(
                    PopupMenuItem::element(move |_, _| {
                        div()
                            .id("graph-reset-widths-label")
                            .child("Reset column widths")
                            .when(disabled, |label| label.tooltip(|window, cx| Tooltip::new("Columns are already at default widths").build(window, cx)))
                    })
                    .accessibility_label("Reset column widths")
                    .disabled(disabled)
                    .on_click(move |_, _, cx| {
                        let _ = owner.update(cx, |desk, cx| {
                            if desk.graph.reset_columns(None) {
                                cx.notify();
                            }
                        });
                    }),
                )
            });
        let footer = (history.more && history.rows.len() >= DEFAULT_COMMIT_LIMIT && history.error.is_none()).then(|| {
            let count = format!("Showing latest {} commits", history.rows.len());
            h_flex()
                .h(PANE_HEADER_H)
                .flex_none()
                .gap_2()
                .px_3()
                .border_t_1()
                .border_color(cx.theme().border)
                .text_size(ROW_META_FONT)
                .text_color(cx.theme().muted_foreground)
                .child(div().id("graph-page-limit").test_support().aria_label(count.clone()).truncate().child(count))
                .child(
                    Button::new("graph-load-more")
                        .accessibility_id("graph-load-more")
                        .small()
                        .ghost()
                        .desk_label("Load 500 more")
                        .disabled(history.task.is_some() || history.stale)
                        .on_click(cx.listener(|desk, _, _, cx| desk.load_graph_page(cx))),
                )
        });
        let waiting = if count == 0 && !history.more && history.error.is_none() {
            Some(h_flex().px_3().py_2().gap_2().text_size(ROW_FONT).text_color(cx.theme().muted_foreground).child("No commits yet"))
        } else {
            None
        };
        let table = v_flex()
            .relative()
            .size_full()
            .min_w(px(columns.min_width()))
            .min_h_0()
            .child(heading)
            .children(error)
            .children(waiting)
            .child(
                div()
                    .id("graph-scroll")
                    .accessibility_id("graph-list")
                    .test_support()
                    .role(Role::List)
                    .aria_label("Commit history")
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .child(list)
                    .child(Scrollbar::vertical(&self.graph.scroll)),
            )
            .when_some(self.graph.column_drag.as_ref(), |table, drag| {
                let inset = columns.guide_inset(drag.column);
                table.child(
                    div()
                        .id("graph-resize-guide")
                        .test_support()
                        .absolute()
                        .top_0()
                        .bottom_0()
                        .w(px(1.))
                        .bg(cx.theme().primary)
                        .when(drag.column.expands_right(), |line| line.left(inset - px(0.5)))
                        .when(!drag.column.expands_right(), |line| line.right(inset - px(0.5))),
                )
            });
        v_flex()
            .size_full()
            .min_h_0()
            .child(
                div()
                    .relative()
                    .w_full()
                    .flex_1()
                    .min_h_0()
                    .child(
                        div()
                            .id("graph-horizontal-scroll")
                            .test_support()
                            .size_full()
                            // Keep offset tracking and clipping without GPUI's single-axis wheel
                            // remapping; the sibling mask locks trackpad gestures to their dominant axis.
                            .overflow_x_hidden()
                            .track_scroll(&self.graph.horizontal_scroll)
                            .child(table),
                    )
                    .child(ScrollableMask::new(gpui_kit::Axis::Horizontal, &self.graph.horizontal_scroll).id("graph-horizontal-wheel")),
            )
            // Give the track its own viewport so it cannot intercept the last commit row.
            .child(
                div()
                    .id("graph-horizontal-track")
                    .test_support()
                    .relative()
                    .w_full()
                    .h(Scrollbar::width())
                    .flex_none()
                    .child(Scrollbar::horizontal(&self.graph.horizontal_scroll).viewport_from_layout().mode(ScrollbarMode::Always)),
            )
            .children(footer)
            .into_any_element()
    }

    fn graph_author_header(&self, repo: &str, count: usize, width: gpui_kit::Pixels, cx: &Context<Self>) -> impl IntoElement {
        let owner = cx.weak_entity();
        let repo = repo.to_owned();
        let open_repo = repo.clone();
        let button_repo = repo.clone();
        let picker = self.graph.author_picker.as_ref().filter(|picker| picker.repo == repo);
        let label = if count == 0 { "AUTHOR".to_owned() } else { format!("AUTHOR · {count}") };
        let color = if count == 0 { cx.theme().muted_foreground } else { cx.theme().primary };
        h_flex()
            .id("graph-author-heading")
            .test_support()
            .aria_label(label.clone())
            .w(width)
            .min_w_0()
            .flex_none()
            .gap_1()
            .text_color(color)
            .child(div().id("graph-author-label").role(Role::Label).aria_label(label.clone()).min_w_0().truncate().child(label))
            .child(
                Popover::new("graph-author-filter")
                    .appearance(false)
                    .popover_style(cx)
                    .p(px(6.))
                    .open(picker.is_some())
                    .when_some(picker, |popover, picker| popover.track_focus(&picker.search.read(cx).focus_handle(cx)))
                    .on_open_change(cx.listener(move |this, open: &bool, window, cx| {
                        this.set_author_picker(open.then_some(open_repo.as_str()), window, cx);
                    }))
                    .trigger(
                        Button::new("graph-author-open")
                            .accessibility_id("graph-author-open")
                            .ghost()
                            .xsmall()
                            .w(px(12.))
                            .h(px(16.))
                            .icon(ref_icon(IconName::Funnel).xsmall().text_color(color))
                            .accessibility_label("Filter authors")
                            .tooltip("Filter authors")
                            .on_click(cx.listener(move |this, event, window, cx| {
                                // The popover handles pointer activation on mouse-down.
                                if matches!(event, gpui_kit::ClickEvent::Keyboard(_)) && this.graph.author_picker.is_none() {
                                    this.set_author_picker(Some(&button_repo), window, cx);
                                }
                            })),
                    )
                    .content(move |_, _, cx| {
                        let Some(owner) = owner.upgrade() else { return div().into_any_element() };
                        let desk = owner.read(cx);
                        desk.graph.author_picker.as_ref().map_or_else(|| div().into_any_element(), |picker| desk.render_author_picker(picker, &owner, cx))
                    }),
            )
    }

    fn render_refs(&self, history: &History, cx: &Context<Self>) -> AnyElement {
        let owner = cx.weak_entity();
        let list = gpui_kit::uniform_list("graph-refs-list", history.refs.as_ref().map_or(0, Vec::len), move |range, _, cx| {
            let Some(entity) = owner.upgrade() else { return Vec::new() };
            let desk = entity.read(cx);
            let Some(refs) = desk.graph.history.as_ref().and_then(|h| h.refs.as_ref()) else { return Vec::new() };
            range.filter_map(|ix| refs.get(ix).map(|entry| render_ref(ix, entry, desk.ui.selected.as_ref(), &owner, cx))).collect()
        })
        .size_full()
        .track_scroll(&self.graph.refs_scroll)
        .test_support();
        div()
            .id("graph-refs-scroll")
            .accessibility_id("graph-refs-list")
            .test_support()
            .role(Role::List)
            .aria_label("Repository refs")
            .relative()
            .size_full()
            .min_h_0()
            .child(list)
            .child(Scrollbar::vertical(&self.graph.refs_scroll))
            .into_any_element()
    }
}

impl HjDesk {
    fn set_author_picker(&mut self, repo: Option<&str>, window: &mut Window, cx: &mut Context<Self>) {
        self.graph.author_picker = repo.map(|repo| {
            let search = cx.new(|cx| InputState::new(window, cx).placeholder("Filter authors"));
            let edits = cx.subscribe(&search, |this, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change)
                    && let Some(picker) = &mut this.graph.author_picker
                {
                    picker.highlighted = None;
                    picker.scroll.set_offset(point(px(0.), px(0.)));
                    cx.notify();
                }
            });
            let focus = search.read(cx).focus_handle(cx);
            let input_focus = focus.clone();
            let owner = cx.weak_entity();
            let keys = cx.intercept_keystrokes(move |event, window, cx| {
                let key = event.keystroke.key.as_str();
                if event.keystroke.modifiers.modified()
                    || !event.context_stack.iter().any(|context| context.contains(AUTHOR_PICKER_CONTEXT))
                    || (key != "escape" && !input_focus.is_focused(window))
                    || !matches!(key, "up" | "down" | "space" | "enter" | "escape")
                {
                    return;
                }
                if owner.update(cx, |this, cx| this.author_picker_key(key, window, cx)).unwrap_or(false) {
                    window.prevent_default();
                    cx.stop_propagation();
                }
            });
            window.defer(cx, move |window, cx| focus.focus(window, cx));
            AuthorPicker { repo: repo.to_owned(), search, highlighted: None, scroll: ScrollHandle::new(), _edits: edits, _keys: keys }
        });
        cx.notify();
    }

    fn author_picker_key(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(picker) = &mut self.graph.author_picker else { return false };
        let query = picker.search.read(cx).value();
        match key {
            "escape" if !query.is_empty() => {
                picker.search.update(cx, |search, cx| search.set_value("", window, cx));
                picker.highlighted = None;
                picker.scroll.set_offset(point(px(0.), px(0.)));
            }
            "escape" | "enter" => self.set_author_picker(None, window, cx),
            "up" | "down" | "space" => {
                let Some(history) = self.graph.history.as_ref().filter(|history| history.repo == picker.repo) else { return false };
                let authors = &history.authors;
                let choices = authors.choices(&query);
                let Some(last) = choices.len().checked_sub(1) else { return false };
                let cursor = picker.highlighted.or_else(|| query.is_empty().then_some(0));
                match key {
                    "up" => picker.highlighted = Some(cursor.map_or(last, |ix| ix.saturating_sub(1))),
                    "down" => picker.highlighted = Some(cursor.map_or(0, |ix| (ix + 1).min(last))),
                    _ => {
                        let Some((email, _, _)) = cursor.and_then(|ix| choices.get(ix)) else { return false };
                        let (repo, email, checked) = (picker.repo.clone(), (*email).to_owned(), authors.selected.contains(*email));
                        self.change_graph_authors(&repo, Some((&email, !checked)), cx);
                        return true;
                    }
                }
                if let Some(ix) = picker.highlighted {
                    picker.scroll.scroll_to_item(ix);
                }
            }
            _ => return false,
        }
        cx.notify();
        true
    }

    fn render_author_picker(&self, picker: &AuthorPicker, desk: &Entity<HjDesk>, cx: &App) -> AnyElement {
        let query = picker.search.read(cx).value();
        let authors = self.graph.authors(&picker.repo);
        let choices = authors.map_or_else(Vec::new, |authors| authors.choices(&query));
        let me = authors.and_then(|authors| authors.me.clone());
        let has_filter = authors.is_some_and(|authors| !authors.selected.is_empty());
        let only_me_selected = authors.zip(me.as_deref()).is_some_and(|(authors, me)| authors.selected.len() == 1 && authors.selected.contains(me));
        let cursor = picker.highlighted.or_else(|| query.is_empty().then_some(0));
        let owner = desk.downgrade();
        let only_me = owner.clone();
        let clear = owner;
        let only_me_repo = picker.repo.clone();
        let clear_repo = picker.repo.clone();
        let colors = lane_colors(cx);
        let numbers = gpui_kit::FontFeatures(Arc::new(vec![("tnum".into(), 1)]));
        v_flex()
            .id("graph-author-popover")
            .accessibility_id("graph-author-popover")
            .role(Role::Group)
            .aria_label("Filter commits by author")
            .w(px(268.))
            .gap_1()
            .text_size(ROW_FONT)
            .font_weight(gpui_kit::FontWeight::NORMAL)
            .tab_group()
            .key_context(AUTHOR_PICKER_CONTEXT)
            .child(
                Input::new(&picker.search)
                    .id("graph-author-search")
                    .accessibility_id("graph-author-search")
                    .small()
                    .h(px(PICKER_ROW))
                    .text_size(ROW_FONT)
                    .prefix(ref_icon(IconName::Search).xsmall().text_color(cx.theme().muted_foreground))
                    .aria_label("Filter authors"),
            )
            .child(
                v_flex()
                    .id("graph-author-options")
                    .max_h(px(PICKER_ROW * PICKER_ROWS))
                    .overflow_y_scroll()
                    .track_scroll(&picker.scroll)
                    .when(choices.is_empty(), |list| {
                        list.child(
                            h_flex()
                                .id("graph-author-empty")
                                .role(Role::Label)
                                .aria_label("No authors found")
                                .h(px(PICKER_ROW))
                                .px_1()
                                .text_color(cx.theme().muted_foreground)
                                .child("No authors found"),
                        )
                    })
                    .children(choices.into_iter().enumerate().map(|(ix, (email, author, you))| {
                        let label = if you { format!("{} · you · {email}", author.name) } else { format!("{} · {email}", author.name) };
                        let checked = authors.is_some_and(|authors| authors.selected.contains(email));
                        let color = colors[author.lane % colors.len()];
                        let initials: String =
                            author.name.split_whitespace().take(2).filter_map(|part| part.chars().next()).flat_map(char::to_uppercase).collect();
                        let repo = picker.repo.clone();
                        let email = email.to_owned();
                        let click = desk.downgrade();
                        let name = middle_label(&author.name, if you { 11 } else { 16 });
                        let shown_email = middle_label(&email, 18);
                        let tooltip = SharedString::from(label.clone());
                        gpui_kit::base::Checkbox::new(SharedString::from(format!("graph-author-{email}")))
                            .checked(checked)
                            .tab_stop(false)
                            .accessibility_label(label)
                            .flex()
                            .items_center()
                            .h(px(PICKER_ROW))
                            .flex_none()
                            .gap_1()
                            .px_1()
                            .rounded(cx.theme().radius)
                            .cursor_pointer()
                            .text_color(cx.theme().foreground)
                            .when(cursor == Some(ix), |row| row.bg(cx.theme().accent))
                            .hover(|style| style.bg(cx.theme().accent))
                            .active(|style| style.bg(cx.theme().secondary_active))
                            .tooltip(move |window, cx| Tooltip::new(tooltip.clone()).build(window, cx))
                            .child(
                                h_flex()
                                    .w(px(14.))
                                    .flex_none()
                                    .justify_center()
                                    .when(checked, |slot| slot.child(ref_icon(IconName::Check).xsmall().text_color(cx.theme().primary))),
                            )
                            .child(
                                h_flex()
                                    .size(px(16.))
                                    .flex_none()
                                    .justify_center()
                                    .rounded_full()
                                    .bg(color.opacity(0.22))
                                    .text_size(ROW_META_FONT)
                                    .child(initials),
                            )
                            .child(
                                h_flex()
                                    .w(px(84.))
                                    .flex_none()
                                    .gap_1()
                                    .min_w_0()
                                    .child(
                                        div()
                                            .id("graph-picker-name")
                                            .test_support()
                                            .role(Role::Label)
                                            .aria_label(author.name.clone())
                                            .min_w_0()
                                            .truncate()
                                            .child(observed_graph_text(name)),
                                    )
                                    .when(you, |name| {
                                        name.child(
                                            div()
                                                .id("graph-picker-you")
                                                .test_support()
                                                .role(Role::Label)
                                                .aria_label("you")
                                                .flex_none()
                                                .text_size(ROW_META_FONT)
                                                .text_color(cx.theme().muted_foreground)
                                                .child("you"),
                                        )
                                    }),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(ROW_META_FONT)
                                    .text_color(cx.theme().muted_foreground)
                                    .child(observed_graph_text(shown_email)),
                            )
                            .child(
                                div()
                                    .w(px(26.))
                                    .flex_none()
                                    .text_right()
                                    .text_size(ROW_META_FONT)
                                    .font_features(numbers.clone())
                                    .text_color(cx.theme().muted_foreground)
                                    .child(author.count.to_string()),
                            )
                            .on_change(move |state, _, window, cx| {
                                let _ = click.update(cx, |this, cx| {
                                    if let Some(picker) = &mut this.graph.author_picker {
                                        picker.highlighted = Some(ix);
                                        let focus = picker.search.read(cx).focus_handle(cx);
                                        window.defer(cx, move |window, cx| focus.focus(window, cx));
                                    }
                                    let checked = state == gpui_kit::base::CheckboxState::Checked;
                                    this.change_graph_authors(&repo, Some((&email, checked)), cx);
                                });
                            })
                    })),
            )
            .child(
                h_flex()
                    .gap_1()
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .text_size(ROW_META_FONT)
                            .line_height(px(12.))
                            .text_color(cx.theme().muted_foreground)
                            .child("↑↓ move · Space choose · ↵ done"),
                    )
                    .child(
                        Button::new("graph-author-only-me")
                            .xsmall()
                            .ghost()
                            .flex_none()
                            .disabled(me.is_none() || only_me_selected)
                            .accessibility_label("Only me")
                            .child(div().text_size(ROW_FONT).font_weight(gpui_kit::FontWeight::NORMAL).child("Only me"))
                            .on_click(move |_, _, cx| {
                                if let Some(email) = &me {
                                    let _ = only_me.update(cx, |this, cx| {
                                        if let Some(authors) = this.graph.authors_mut(&only_me_repo) {
                                            authors.selected.clear();
                                        }
                                        this.change_graph_authors(&only_me_repo, Some((email, true)), cx);
                                    });
                                }
                            }),
                    )
                    .child(
                        Button::new("graph-author-footer-clear")
                            .xsmall()
                            .ghost()
                            .flex_none()
                            .disabled(!has_filter)
                            .accessibility_label("Clear author filter")
                            .child(div().text_size(ROW_FONT).font_weight(gpui_kit::FontWeight::NORMAL).child("Clear"))
                            .on_click(move |_, _, cx| {
                                let _ = clear.update(cx, |this, cx| this.change_graph_authors(&clear_repo, None, cx));
                            }),
                    ),
            )
            .into_any_element()
    }
}

fn observed_graph_text(text: impl Into<SharedString>) -> impl IntoElement {
    let text = text.into();
    #[cfg(test)]
    {
        use gpui_kit::base::TestTextExt as _;
        text.clone().test_text(text)
    }
    #[cfg(not(test))]
    text
}

fn middle_label(value: &str, limit: usize) -> String {
    let len = value.chars().count();
    if len <= limit {
        return value.to_owned();
    }
    let start = (limit - 1) / 2;
    let end = limit - 1 - start;
    value.chars().take(start).chain(std::iter::once('…')).chain(value.chars().skip(len - end)).collect()
}

fn short(sha: &str) -> &str {
    sha.get(..7).unwrap_or(sha)
}

fn lane_colors(cx: &App) -> [Hsla; 8] {
    let theme = cx.theme();
    // The default theme's chart colours are all blue, so use just one of them.
    [theme.chart_2, theme.green, theme.magenta, gpui_kit::component::orange_600(), theme.cyan, theme.red, theme.yellow, gpui_kit::component::violet_600()]
}

#[derive(Clone)]
struct DraftDrag {
    repo: String,
    path: PathBuf,
}

fn draft_row(draft: &DraftHead, stat: &DraftStat, head: &Entry, history: &History, columns: ColumnLayout, owner: &WeakEntity<HjDesk>, cx: &App) -> AnyElement {
    let scale = columns.scale;
    let row_h = ROW * scale;
    let lane_width = columns.width(Column::Lanes);
    let refs_width = columns.width(Column::Refs);
    let stats_width = [Column::Author, Column::Date, Column::Commit].iter().map(|column| columns.width(*column)).sum::<f32>() + 2. * COLUMN_GAP;
    let node = lane_offset_scaled(head.lanes.lane.min(visible_lanes_scaled(lane_width, scale) - 1), scale);
    let colors = lane_colors(cx);
    let color = colors[head.lanes.lane % colors.len()];
    let repo = history.repo.clone();
    let name = draft.name.clone();
    let path = draft.path.clone();
    let target = Target::Changes { dir: path.clone() };
    let drag = DraftDrag { repo: repo.clone(), path: path.clone() };
    let hover_repo = repo.clone();
    let click = owner.clone();
    let drop = owner.clone();
    let menu = owner.clone();
    let row = ListItem::new(SharedString::from(format!("graph-draft-{name}")))
        .accessibility_id(format!("graph-draft-{name}"))
        .role(Role::ListItem)
        .accessibility_label(format!("Draft · {name}"))
        .h(px(row_h))
        .py_0()
        .px(px(COLUMN_INSET))
        .w_full()
        .text_size(ROW_FONT)
        .on_drag(drag.clone(), |_, anchor, _, cx| cx.new(|_| CompareDrag::new("Draft".into(), anchor)))
        .drag_over::<DragRef>(move |style, from, _, cx| {
            if from.repo == hover_repo && matches!(from.reference, RefTarget::Commit { .. }) { style.bg(cx.theme().tokens.drop_target) } else { style }
        })
        .on_drop(move |from: &DragRef, window, cx| {
            if from.repo == drag.repo
                && let RefTarget::Commit { sha } = &from.reference
            {
                let _ = drop.update(cx, |desk, cx| desk.compare_with_draft(&drag.repo, sha, &drag.path, window, cx));
            }
        })
        .on_click(move |event, window, cx| {
            let _ = click.update(cx, |desk, cx| {
                if event.modifiers().platform
                    && let Some(Selection::InRepo { repo: selected, kind: Kind::Commit, name: sha }) = &desk.ui.selected
                    && selected == &repo
                {
                    let sha = sha.clone();
                    desk.compare_with_draft(&repo, &sha, &path, window, cx);
                    return;
                }
                let selection = if desk.snapshot.item(&repo, &name).is_some() {
                    in_repo(&repo, Kind::Item, &name)
                } else {
                    in_repo(&repo, Kind::Worktree, &path.to_string_lossy())
                };
                // A Draft is also a shortcut to its Changes. Keep that navigation
                // even if Work already has the same Work Item selected.
                desk.select_graph_revision(selection, window, cx);
                desk.open_draft_changes(&repo, &path, None, window, cx);
            });
        })
        .child(
            h_flex()
                .w_full()
                .min_w_0()
                .h_full()
                .gap(px(COLUMN_GAP))
                .child(
                    div().relative().w(px(lane_width)).h(px(row_h)).flex_none().overflow_hidden().child(
                        canvas(
                            |_, _, _| (),
                            move |bounds, _, window, _| {
                                let x = bounds.left() + node;
                                let y = bounds.center().y;
                                let r = 3. * scale;
                                let dot = gpui_kit::Bounds::new(point(x - px(r), y - px(r)), gpui_kit::size(px(r * 2.), px(r * 2.)));
                                window.paint_quad(
                                    gpui_kit::fill(dot, gpui_kit::transparent_black()).border_widths(px(1.)).border_color(color).corner_radii(px(r)),
                                );
                                let mut dy = y + px(4. * scale);
                                while dy < bounds.bottom() {
                                    let height = px(2. * scale).min(bounds.bottom() - dy);
                                    let mark = gpui_kit::Bounds::new(point(x - px(0.5), dy), gpui_kit::size(px(1.), height));
                                    window.paint_quad(gpui_kit::fill(mark, color));
                                    dy += px(4. * scale);
                                }
                            },
                        )
                        .absolute()
                        .size_full(),
                    ),
                )
                .child(
                    h_flex().w(px(refs_width)).pl_1().flex_none().overflow_hidden().child(
                        h_flex()
                            .min_w_0()
                            .max_w(px(refs_width - 4.))
                            .h(CHIP_H)
                            .px_1()
                            .rounded(cx.theme().radius)
                            .bg(color.opacity(0.14))
                            .child(div().min_w_0().truncate().text_ellipsis_middle().text_size(ROW_META_FONT).child(draft.name.clone())),
                    ),
                )
                .child(div().flex_1().truncate().text_color(cx.theme().muted_foreground).child("Draft"))
                .child(div().w(px(stats_width)).flex_none().child(super::work::draft_count(stat, cx))),
        );
    row.context_menu(move |popup, window, cx| HjDesk::build_menu(popup, target.clone(), &menu, window, cx)).into_any_element()
}

struct CompareDrag {
    source: String,
    target: Option<String>,
    anchor: Point<Pixels>,
    probe: Option<AncestorProbe>,
}

struct AncestorProbe {
    path: PathBuf,
    runner: Arc<dyn Runner>,
    source_index: usize,
    orders: HashMap<String, Option<bool>>,
    task: Option<Task<()>>,
}

impl CompareDrag {
    fn new(source: String, anchor: Point<Pixels>) -> Self {
        Self { source, target: None, anchor, probe: None }
    }

    fn for_commit(sha: &str, anchor: Point<Pixels>, history: &History, source_index: usize, runner: Arc<dyn Runner>) -> Self {
        let mut orders = HashMap::new();
        // The visible parents can prove ancestry, but a filtered-out parent
        // means absence from this map cannot disprove it.
        for row in history.rows[..source_index].iter().rev() {
            if row.commit.parents.iter().any(|parent| parent == sha || orders.contains_key(parent)) {
                orders.insert(row.commit.sha.clone(), Some(true));
            }
        }
        Self { probe: Some(AncestorProbe { path: history.path.clone(), runner, source_index, orders, task: None }), ..Self::new(sha.to_owned(), anchor) }
    }

    fn source_is_ancestor(&self, target: &str, index: usize) -> Option<bool> {
        let probe = self.probe.as_ref()?;
        // Topological order excludes ancestry when the target is below us.
        if index > probe.source_index { Some(false) } else { probe.orders.get(target).copied().flatten() }
    }

    fn hover(&mut self, target: Option<(&str, usize)>, cx: &mut Context<Self>) {
        if let Some((sha, index)) = target {
            self.target = Some(sha.to_owned());
            if let Some(probe) = &mut self.probe
                && index > probe.source_index
            {
                probe.orders.insert(sha.to_owned(), Some(false));
            }
            self.resolve_hover(cx);
        } else {
            self.target = None;
        }
        cx.notify();
    }

    fn resolve_hover(&mut self, cx: &mut Context<Self>) {
        let Some((probe, target)) = self.probe.as_mut().zip(self.target.as_ref()) else { return };
        if probe.task.is_some() || probe.orders.contains_key(target) {
            return;
        }
        let (source, target, path, runner) = (self.source.clone(), target.clone(), probe.path.clone(), probe.runner.clone());
        // Keep only one Git lookup in flight; after it completes, resolve the
        // latest hover, not the intermediate rows crossed by the cursor.
        probe.task = Some(cx.spawn(async move |preview, cx| {
            let commit = target.clone();
            let result = cx.background_spawn(async move { diff::is_ancestor(runner.as_ref(), &path, &source, &commit).ok() }).await;
            let _ = preview.update(cx, |preview, cx| {
                let probe = preview.probe.as_mut().unwrap();
                probe.task = None;
                probe.orders.insert(target, result);
                preview.resolve_hover(cx);
                cx.notify();
            });
        }));
    }

    fn label(&self) -> String {
        let source = short(&self.source);
        let order = self.target.as_deref().and_then(|target| Some((target, self.probe.as_ref()?.orders.get(target).copied().flatten()?)));
        match order {
            Some((target, true)) => format!("Compare {source} → {}", short(target)),
            Some((target, false)) => format!("Compare {} → {source}", short(target)),
            None => format!("Compare {source} with…"),
        }
    }
}

fn compare_preview(owner: &WeakEntity<HjDesk>, cx: &App) -> Option<Entity<CompareDrag>> {
    owner.upgrade()?.read(cx).graph.compare_drag.as_ref()?.upgrade()
}

impl gpui_kit::Render for CompareDrag {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        h_flex()
            .id("graph-drag-preview")
            .test_support()
            .h(px(20.))
            .px_2()
            .rounded(cx.theme().radius)
            .bg(cx.theme().popover)
            .border_1()
            .border_color(cx.theme().border)
            .shadow_md()
            .font_family(cx.theme().mono_font_family.clone())
            .text_size(ROW_META_FONT)
            .relative()
            .left(self.anchor.x + px(10.))
            .top(self.anchor.y + px(12.))
            .child(self.label())
    }
}

fn commit_row(
    (ix, entry): (usize, &Entry),
    history: &History,
    columns: ColumnLayout,
    (now, filtered): (i64, bool),
    (ref_open, owner): (bool, &WeakEntity<HjDesk>),
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let scale = columns.scale;
    let row_h = ROW * scale;
    let width = |column| columns.width(column);
    let lane_width = width(Column::Lanes);
    let refs_width = width(Column::Refs);
    let commit = &entry.commit;
    let head = entry.refs.head;
    let selection = in_repo(&history.repo, Kind::Commit, &commit.sha);
    let target = Target::Commit { repo: history.repo.clone(), sha: commit.sha.clone(), subject: commit.subject.clone(), is_head: head };
    let multi = history.selection.as_ref().filter(|set| set.rows.len() > 1);
    let selected = multi.map_or(history.tip.as_deref() == Some(&commit.sha), |set| set.rows.binary_search(&ix).is_ok());
    let accent = multi.is_some() && selected;
    let age = SharedString::from(model::ago(now, commit.authored_at));
    let hash = commit.sha.get(..6).unwrap_or(&commit.sha);
    let click = owner.clone();
    let menu = owner.clone();
    let drop = owner.clone();
    let draft_drop = owner.clone();
    let start_drag = owner.clone();
    let move_drag = owner.clone();
    let node_owner = owner.clone();
    let node_id = commit.sha.clone();
    let onto = DragRef { repo: history.repo.clone(), reference: RefTarget::Commit { sha: commit.sha.clone() } };
    let hover = onto.clone();
    let draft_onto = onto.clone();
    let draft_hover = onto.repo.clone();
    let first = entry.refs.primary();
    let colors = lane_colors(cx);
    let color = colors[entry.lanes.lane % colors.len()];
    let hint = entry.lanes.branch.as_ref().filter(|_| first.is_none());
    let label = match hint {
        Some(branch) => format!("{} · {} · {age} · {hash} · on {branch}", commit.subject, commit.author),
        None => format!("{} · {} · {age} · {hash}", commit.subject, commit.author),
    };
    let capacity = visible_lanes_scaled(lane_width, scale);
    let node_x = lane_offset_scaled(entry.lanes.lane.min(capacity - 1), scale);
    let date = commit.authored_at;
    ListItem::new(SharedString::from(format!("graph-commit-{}", commit.sha)))
        .accessibility_id(format!("graph-commit-{}", commit.sha))
        .role(Role::ListItem)
        .aria_selected(selected)
        .selected(selected)
        .secondary_selected(accent && multi.is_some_and(|set| set.anchor == ix))
        .accessibility_label(label)
        .h(px(row_h))
        .py_0()
        .px(px(COLUMN_INSET))
        .w_full()
        .text_size(ROW_FONT)
        .on_click(move |event, window, cx| {
            let _ = click.update(cx, |desk, cx| desk.click_graph_commit(ix, &selection, event, window, cx));
        })
        .on_drag(onto.clone(), move |from: &DragRef, anchor, window, cx| {
            let RefTarget::Commit { sha } = &from.reference else { unreachable!() };
            let preview = start_drag
                .upgrade()
                .and_then(|owner| {
                    let desk = owner.read(cx);
                    let history = desk.graph.history.as_ref()?;
                    if history.repo != from.repo || history.rows.get(ix)?.commit.sha != *sha {
                        return None;
                    }
                    let runner = desk.session.as_ref()?.backend.runner.clone();
                    Some(CompareDrag::for_commit(sha, anchor, history, ix, runner))
                })
                .unwrap_or_else(|| CompareDrag::new(sha.clone(), anchor));
            let preview = cx.new(|_| preview);
            let _ = start_drag.update(cx, |desk, cx| {
                desk.graph.compare_drag = Some(preview.downgrade());
                desk.graph.focus.focus(window, cx);
            });
            preview
        })
        .on_drag_move::<DragRef>({
            let target = onto.clone();
            move |event, _, cx| {
                let from = event.drag(cx);
                if from.repo != target.repo || !matches!(from.reference, RefTarget::Commit { .. }) {
                    return;
                }
                let Some(preview) = compare_preview(&move_drag, cx) else { return };
                let RefTarget::Commit { sha } = &target.reference else { return };
                let previous = preview.read(cx).target.as_deref();
                let hovered = from.reference != target.reference && event.bounds.contains(&event.event.position);
                if hovered && previous != Some(sha.as_str()) {
                    preview.update(cx, |preview, cx| preview.hover(Some((sha, ix)), cx));
                } else if !hovered && previous == Some(sha.as_str()) {
                    preview.update(cx, |preview, cx| preview.hover(None, cx));
                }
            }
        })
        .drag_over::<DragRef>(
            move |style, from, _, cx| {
                if from.repo == hover.repo && from.reference != hover.reference { style.bg(cx.theme().tokens.drop_target) } else { style }
            },
        )
        .on_drop(move |from: &DragRef, window, cx| {
            if from.repo != onto.repo || from.reference == onto.reference {
                return;
            }
            let _ = drop.update(cx, |desk, cx| match (&from.reference, &onto.reference) {
                (RefTarget::Commit { sha: from }, RefTarget::Commit { sha: to }) => {
                    let direction = desk.graph.compare_drag.as_ref().and_then(WeakEntity::upgrade).and_then(|preview| {
                        let preview = preview.read(cx);
                        (preview.source == *from).then(|| preview.source_is_ancestor(to, ix)).flatten()
                    });
                    desk.compare_revisions(&onto.repo, (from, to), direction, window, cx);
                }
                _ => desk.open_menu(
                    Target::Drop { repo: onto.repo.clone(), dragged: from.reference.clone(), onto: onto.reference.clone() },
                    window.mouse_position(),
                    window,
                    cx,
                ),
            });
        })
        .drag_over::<DraftDrag>(move |style, from, _, cx| if from.repo == draft_hover { style.bg(cx.theme().tokens.drop_target) } else { style })
        .on_drop(move |from: &DraftDrag, window, cx| {
            if from.repo == draft_onto.repo
                && let RefTarget::Commit { sha } = &draft_onto.reference
            {
                let _ = draft_drop.update(cx, |desk, cx| desk.compare_with_draft(&from.repo, sha, &from.path, window, cx));
            }
        })
        .when(head && !selected, |row| row.bg(color.opacity(0.08)))
        .when(accent, |row| {
            // The normal ListItem children are nested inside its padded row.
            row.suffix(|_, cx| div().id("graph-selected-accent").test_support().absolute().left_0().top_0().bottom_0().w(px(2.)).bg(cx.theme().primary))
        })
        .when(!accent && head, |row| {
            row.suffix(move |_, _| div().id("graph-head-accent").test_support().absolute().left_0().top_0().bottom_0().w(px(2.)).bg(color.opacity(0.7)))
        })
        .child(
            h_flex()
                .id("graph-row-cells")
                .relative()
                .group("graph-row")
                .w_full()
                .min_w_0()
                .h_full()
                .gap(px(COLUMN_GAP))
                .child(
                    // Bridge the Graph lane band across the column gap flush into the `|` ref accent bar.
                    div()
                        .id("graph-lane-band")
                        .test_support()
                        .absolute()
                        .top(px(2.))
                        .bottom(px(2.))
                        .left(node_x)
                        .w((px(lane_width + COLUMN_GAP) - node_x).max(px(0.)))
                        .bg(color.opacity(if selected { 0.5 } else { 0.12 }))
                        .when(!selected, |band| band.group_hover("graph-row", |style| style.bg(color.opacity(0.3)))),
                )
                .child(div().id("graph-lanes-cell").test_support().relative().w(px(lane_width)).h(px(row_h)).flex_none().overflow_hidden().child(lane_canvas(
                    entry,
                    (capacity, scale),
                    colors,
                    head,
                    filtered,
                    cx.theme().muted_foreground,
                    move |cx| {
                        cx.has_active_drag()
                            && compare_preview(&node_owner, cx).is_some_and(|preview| preview.read(cx).target.as_deref() == Some(node_id.as_str()))
                    },
                )))
                .child(
                    h_flex()
                        .id("graph-refs-cell")
                        .test_support()
                        .relative()
                        .w(px(refs_width))
                        .flex_none()
                        .h_full()
                        .pl(px(REF_CELL_INSET))
                        .gap(px(2.))
                        .overflow_hidden()
                        .when(first.is_some() || hint.is_some(), |cell| {
                            cell.child(
                                div()
                                    .id("graph-ref-accent")
                                    .test_support()
                                    .absolute()
                                    .top((px(row_h) - CHIP_H.to_pixels(px(super::BASE_REM * scale))) / 2.)
                                    .left_0()
                                    .w(px(1.5))
                                    .h(CHIP_H)
                                    .bg(color)
                                    .when(first.is_none() && !selected, |bar| bar.invisible().group_hover("graph-row", |style| style.visible())),
                            )
                        })
                        .when_some(first, |cell, chip| {
                            let chip = commit_chip(chip, owner, (color, refs_width, scale), (entry.refs.stack().is_some(), ref_open), cx);
                            let Some(items) = entry.refs.stack() else { return cell.child(chip) };
                            let focus_key = SharedString::from(format!("graph-ref-stack-focus-{}-{}", history.repo, commit.sha));
                            let trigger = window.use_keyed_state(focus_key, cx, |_, cx| cx.focus_handle()).read(cx).clone();
                            let anchor = RefStackAnchor { repo: history.repo.clone(), sha: commit.sha.clone(), index: ix, items: items.clone(), trigger };
                            cell.child(ref_stack_trigger(chip, anchor, ref_open, owner, cx))
                        })
                        .when_some(hint, |cell, branch| {
                            let branch = SharedString::from(branch);
                            cell.child(
                                div()
                                    .id("graph-lane-hint")
                                    .test_support()
                                    .role(Role::Label)
                                    .aria_label(branch.clone())
                                    .h(CHIP_H)
                                    .line_height(CHIP_H)
                                    .px_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_overflow(gpui_kit::TextOverflow::TruncateMiddle("…".into()))
                                    .text_size(ROW_META_FONT)
                                    .text_color(cx.theme().foreground.opacity(0.88))
                                    .rounded(cx.theme().radius)
                                    .bg(color.opacity(0.12))
                                    .when(!selected, |chip| chip.invisible().group_hover("graph-row", |style| style.visible()))
                                    .child(branch),
                            )
                        }),
                )
                .child(
                    div()
                        .id("graph-subject")
                        .test_support()
                        .flex_1()
                        .min_w(px(columns.description_min))
                        .truncate()
                        .when(head, |el| el.font_medium())
                        .when(commit.parents.len() > 1, |el| el.text_color(cx.theme().muted_foreground))
                        .child(commit.subject.clone()),
                )
                .child(
                    div()
                        .id("graph-author-cell")
                        .test_support()
                        .aria_label(commit.author.clone())
                        .w(px(width(Column::Author)))
                        .flex_none()
                        .truncate()
                        .text_size(ROW_FONT)
                        .text_color(cx.theme().muted_foreground)
                        .child(observed_graph_text(commit.author.clone())),
                )
                .child(
                    div()
                        .id("graph-date-cell")
                        .test_support()
                        .aria_label(age.clone())
                        .tooltip(move |window, cx| Tooltip::new(time::iso_utc(date)).build(window, cx))
                        .w(px(width(Column::Date)))
                        .flex_none()
                        .truncate()
                        .text_size(ROW_META_FONT)
                        .text_color(cx.theme().muted_foreground)
                        .child(age),
                )
                .child(
                    div()
                        .id("graph-commit-cell")
                        .test_support()
                        .w(px(width(Column::Commit)))
                        .flex_none()
                        .font_family(cx.theme().mono_font_family.clone())
                        .text_size(ROW_META_FONT)
                        .text_color(cx.theme().muted_foreground)
                        .child(hash.to_owned()),
                ),
        )
        .context_menu(move |popup, window, cx| {
            let multiple = menu.upgrade().and_then(|desk| desk.read(cx).graph_commit_target()).filter(|multiple| {
                matches!((&target, multiple), (Target::Commit { repo, sha, .. }, Target::Commits { repo: selected_repo, shas })
                    if selected_repo == repo && shas.contains(sha))
            });
            HjDesk::build_menu(popup, multiple.unwrap_or_else(|| target.clone()), &menu, window, cx)
        })
        .into_any_element()
}

fn visible_lanes_scaled(width: f32, scale: f32) -> usize {
    (((width - 2. * LANE_PADDING * scale) / (LANE_STEP * scale)) as usize).clamp(1, MAX_RENDERED_LANES)
}

#[cfg(test)]
fn visible_lanes(width: f32) -> usize {
    visible_lanes_scaled(width, 1.)
}

fn lane_offset_scaled(lane: usize, scale: f32) -> Pixels {
    px((LANE_PADDING + LANE_STEP * (lane as f32 + 0.5)) * scale)
}

#[cfg(test)]
fn lane_offset(lane: usize) -> Pixels {
    lane_offset_scaled(lane, 1.)
}

fn lane_canvas(
    entry: &Entry,
    (capacity, scale): (usize, f32),
    colors: [Hsla; 8],
    head: bool,
    filtered: bool,
    muted: Hsla,
    highlighted: impl Fn(&App) -> bool + 'static,
) -> impl IntoElement {
    let node_color = colors[entry.lanes.lane % colors.len()];
    let lanes = if entry.lanes.width() <= capacity {
        entry.lanes.clone()
    } else {
        let mut lanes = (*entry.lanes).clone();
        lanes.fold_to(capacity);
        Arc::new(lanes)
    };
    canvas(
        |_, _, _| (),
        move |bounds, _, window, cx| {
            let target = highlighted(cx);
            let radius = (if head && !target { 4. } else { 3. }) * scale;
            let x = |lane| bounds.left() + lane_offset_scaled(lane, scale);
            let mid = bounds.center().y;
            let color = |lane: usize| if lanes.overflow && lane == capacity - 1 { muted } else { colors[lane % colors.len()] };
            if !filtered {
                let mut line = |from, to, top, bottom| {
                    let (a, b) = (x(from), x(to));
                    let mut path = PathBuilder::stroke(px(1.5 * scale));
                    path.move_to(point(a, top));
                    if a != b {
                        let r = px(3.5 * scale).min((a - b).abs()).min(bottom - top);
                        let approach = if a < b { b - r } else { b + r };
                        path.line_to(point(approach, top));
                        path.cubic_bezier_to(point(b, top + r), point(b, top), point(b, top));
                    }
                    path.line_to(point(b, bottom));
                    if let Ok(path) = path.build() {
                        window.paint_path(path, color(to));
                    }
                };
                for &lane in &lanes.through {
                    line(lane, lane, bounds.top(), bounds.bottom());
                }
                let pass_through = lanes.through.contains(&lanes.lane);
                if lanes.incoming && !pass_through {
                    line(lanes.lane, lanes.lane, bounds.top(), mid);
                }
                for &parent in &lanes.parents {
                    if parent != lanes.lane || !pass_through {
                        line(lanes.lane, parent, mid, bounds.bottom());
                    }
                }
            }
            let dot = gpui_kit::Bounds::new(point(x(lanes.lane) - px(radius), mid - px(radius)), gpui_kit::size(px(radius * 2.), px(radius * 2.)));
            let node = if head || target {
                gpui_kit::fill(dot, gpui_kit::transparent_black()).border_widths(px(1.5)).border_color(node_color)
            } else {
                gpui_kit::fill(dot, node_color)
            };
            window.paint_quad(node.corner_radii(px(radius)));
        },
    )
    .absolute()
    .size_full()
}

fn branch_target(repo: &str, branch: &git::Branch) -> Target {
    Target::Branch { repo: repo.to_owned(), name: branch.name.clone(), kind: branch.kind.clone(), upstream: branch.upstream.clone(), sha: branch.sha.clone() }
}

fn branch_selection(repo: &str, name: &str, kind: &RefKind, has_work_item: impl FnOnce() -> bool) -> Selection {
    let kind = match kind {
        RefKind::Remote { .. } => Kind::RemoteBranch,
        RefKind::Local if has_work_item() => Kind::Item,
        RefKind::Local => Kind::Local,
    };
    in_repo(repo, kind, name)
}

fn graph_ref_name(raw: &str) -> Option<&str> {
    if raw == "HEAD" {
        return Some(raw);
    }
    raw.strip_prefix("refs/heads/")
        .or_else(|| raw.strip_prefix("tag: refs/tags/"))
        .or_else(|| raw.strip_prefix("refs/remotes/").filter(|name| name.split_once('/').is_some_and(|(_, branch)| branch != "HEAD")))
}

fn install_commit_refs(rows: &mut [Entry], branches: &[git::Branch], repo: &str) -> BTreeSet<String> {
    let mut branch_refs = BTreeSet::new();
    let by_name: HashMap<_, _> = branches.iter().map(|b| ((b.name.as_str(), b.kind == RefKind::Local), b)).collect();
    // Git's %(HEAD) branch marker describes the same checkout as the graph
    // walk. The parsed log has already lost the distinction between “->” and “,”.
    let attached =
        branches.iter().find(|branch| branch.kind == RefKind::Local && branch.is_head).map(|branch| (&branch.sha, format!("refs/heads/{}", branch.name)));
    for row in rows {
        let commit = &row.commit;
        let head = commit.refs.iter().any(|r| r == "HEAD");
        let head_branch = attached.as_ref().filter(|(sha, name)| head && *sha == &commit.sha && commit.refs.contains(name)).map(|(_, name)| name.as_str());
        let mut seen = HashSet::new();
        let mut has_remotes = false;
        let mut visible = commit
            .refs
            .iter()
            .filter_map(|raw| {
                let name = graph_ref_name(raw)?;
                has_remotes |= raw.starts_with("refs/remotes/");
                (seen.insert(raw.as_str()) && !(raw == "HEAD" && head_branch.is_some())).then_some((raw.as_str(), name))
            })
            .collect::<Vec<_>>();
        let order = |raw: &str| match raw {
            "HEAD" => 0,
            _ if head_branch == Some(raw) => 0,
            _ if raw.starts_with("refs/heads/") => 1,
            _ if raw.starts_with("refs/remotes/") => 2,
            _ => 3,
        };
        // Keep the previously preferred first ref; sort only its siblings.
        if let Some((first, _)) = visible.iter().enumerate().min_by_key(|(_, (raw, _))| order(raw)) {
            visible[..=first].rotate_right(1);
            visible[1..].sort_unstable_by(|a, b| order(a.0).cmp(&order(b.0)).then_with(|| a.1.cmp(b.1)));
        }

        let items = (!visible.is_empty()).then(|| {
            // Locals sort before remotes. Keep every raw branch in the lane
            // index even when a preceding local has absorbed its remote row.
            let mut collapsed = HashSet::new();
            visible
                .into_iter()
                .filter_map(|(raw, name)| {
                    if raw == "HEAD" {
                        return Some(CommitChip::DetachedHead);
                    }
                    let (icon, visible, target, tracking) = if raw.starts_with("tag: ") {
                        (IconName::Tag, name, Target::Tag { repo: repo.to_owned(), name: name.to_owned() }, None)
                    } else {
                        branch_refs.insert(raw.to_owned());
                        if collapsed.contains(raw) {
                            return None;
                        }
                        let (icon, visible, kind) = if raw.starts_with("refs/heads/") {
                            (IconName::Laptop, name, RefKind::Local)
                        } else {
                            let (remote, bare) = name.split_once('/').expect("graph_ref_name validated the remote name");
                            (REMOTE_ICON, bare, RefKind::Remote { remote: remote.to_owned() })
                        };
                        let upstream = by_name.get(&(name, kind == RefKind::Local)).and_then(|branch| branch.upstream.clone());
                        let tracking = if kind == RefKind::Local && has_remotes {
                            upstream
                                .as_ref()
                                .and_then(|upstream| seen.get(format!("refs/remotes/{upstream}").as_str()).copied())
                                .or_else(|| seen.get(format!("refs/remotes/origin/{name}").as_str()).copied())
                                .map(|matched| {
                                    collapsed.insert(matched);
                                    matched.strip_prefix("refs/remotes/").expect("matched a remote ref")
                                })
                        } else {
                            None
                        };
                        (icon, visible, Target::Branch { repo: repo.to_owned(), name: name.to_owned(), kind, upstream, sha: commit.sha.clone() }, tracking)
                    };
                    Some(CommitChip::Ref {
                        id: format!("graph-ref-{name}").into(),
                        label: tracking.map_or_else(|| SharedString::from(name), |remote| format!("{name} · {remote}").into()),
                        visible: visible.into(),
                        icon: if tracking.is_some() { IconName::CloudCheck } else { icon },
                        head: head_branch == Some(raw),
                        tracking: tracking.is_some(),
                        target: Arc::new(target),
                    })
                })
                .collect::<Arc<[_]>>()
        });
        row.refs = CommitRefs { head, items, ..CommitRefs::default() };
    }
    branch_refs
}

struct StackRef<'a>(&'static str, SharedString, Option<IconName>, bool, Option<&'a Arc<Target>>);

impl CommitChip {
    fn stack_row(&self) -> StackRef<'_> {
        let Self::Ref { label, visible, tracking, icon, head, target, .. } = self else {
            return StackRef("", "HEAD".into(), None, true, None);
        };
        let prefix = match target.as_ref() {
            Target::Branch { kind: RefKind::Local, .. } => "refs/heads/",
            Target::Branch { .. } => "refs/remotes/",
            Target::Tag { .. } => "refs/tags/",
            _ => unreachable!("only real refs have a Graph chip"),
        };
        // Only a synced local chip has a compound label. Its visible
        // name is the full local ref; other refs have the full name in label.
        let name = if *tracking { visible } else { label };
        StackRef(prefix, name.clone(), Some(*icon), *head, Some(target))
    }
}

fn ref_stack_trigger(chip: AnyElement, anchor: RefStackAnchor, open: bool, owner: &WeakEntity<HjDesk>, cx: &App) -> AnyElement {
    let bounds = Rc::new(Cell::new(None));
    let record = bounds.clone();
    let hover = owner.clone();
    let click = owner.clone();
    let keys = owner.clone();
    let hovered = anchor.clone();
    let clicked = anchor.clone();
    let click_bounds = bounds.clone();
    let key_bounds = bounds.clone();
    let id = anchor.trigger_id();
    let count = anchor.items.len();
    let short = anchor.sha.get(..7).unwrap_or(&anchor.sha);
    let label = format!("Show all {count} refs for {short}");
    h_flex()
        .id(("graph-ref-activator", anchor.index))
        .block_mouse_except_scroll()
        .relative()
        .min_w_0()
        .h(CHIP_H)
        .gap(px(2.))
        .on_hover(move |entered, window, cx| {
            if *entered && let Some(bounds) = bounds.get() {
                let _ = hover.update(cx, |desk, cx| desk.open_ref_stack(hovered.clone(), bounds, false, window, cx));
            }
        })
        .child(chip)
        .child(
            div()
                .id(id.clone())
                .accessibility_id(id)
                .test_support()
                .role(Role::Button)
                .aria_label(label)
                .aria_expanded(open)
                .track_focus(&anchor.trigger)
                .tab_index(0)
                .flex_none()
                .text_size(ROW_META_FONT)
                .text_color(cx.theme().muted_foreground)
                .focus_visible(|style| style.bg(cx.theme().ring.opacity(0.2)))
                .child(observed_graph_text(format!("+{}", count - 1)))
                .on_click(move |_, window, cx| {
                    cx.stop_propagation();
                    if let Some(bounds) = click_bounds.get() {
                        let _ = click.update(cx, |desk, cx| desk.open_ref_stack(clicked.clone(), bounds, true, window, cx));
                    }
                })
                .on_key_down(move |event, window, cx| {
                    if matches!(event.keystroke.key.as_str(), "enter" | "space")
                        && let Some(bounds) = key_bounds.get()
                    {
                        cx.stop_propagation();
                        let _ = keys.update(cx, |desk, cx| desk.open_ref_stack(anchor.clone(), bounds, true, window, cx));
                    }
                }),
        )
        .child(canvas(move |bounds, _, _| record.set(Some(bounds)), |_, (), _, _| {}).absolute().size_full())
        .into_any_element()
}

fn render_stack_ref(anchor: &RefStackAnchor, index: usize, focus: Option<&FocusHandle>, owner: &WeakEntity<HjDesk>, window: &Window, cx: &App) -> AnyElement {
    let chip = &anchor.items[index];
    let StackRef(prefix, name, icon, head, target) = chip.stack_row();
    let kind = match prefix {
        "refs/heads/" => "Local branch",
        "refs/remotes/" => "Remote branch",
        "refs/tags/" => "Tag",
        _ => "Detached",
    };
    let tooltip = name.clone();
    let id = anchor.item_id(prefix, &name);
    let label = match chip {
        CommitChip::Ref { label, .. } => label,
        CommitChip::DetachedHead => &name,
    };
    let head_suffix = if head && target.is_some() { " · HEAD" } else { "" };
    let label = format!("{kind}: {label}{head_suffix}");
    let background = cx.theme().list_hover;
    let outline = cx.theme().ring;
    let active = focus.is_some_and(|focus| focus.is_focused(window));
    let row = h_flex()
        .id(id.clone())
        .accessibility_id(id)
        .test_support()
        .role(if target.is_some() { Role::Button } else { Role::Label })
        .aria_label(label)
        .block_mouse_except_scroll()
        .h(REF_STACK_ROW)
        .w_full()
        .min_w_0()
        .flex_none()
        .px(REF_STACK_PAD)
        .gap(REF_STACK_GAP)
        .text_size(ROW_META_FONT)
        .text_color(cx.theme().foreground)
        .tooltip(move |window, cx| Tooltip::new(tooltip.clone()).build(window, cx))
        .when_some(focus, |row, focus| row.track_focus(focus).tab_stop(false))
        .relative()
        .when(active, |row| row.bg(background).child(div().absolute().inset_0().border_1().border_color(outline)))
        .when(head && target.is_some(), |row| row.child(ref_icon(IconName::Check).with_size(REF_STACK_ICON)))
        .when_some(icon, |row, icon| row.child(ref_icon(icon).with_size(REF_STACK_ICON)))
        .child(
            div().id("graph-ref-stack-name").test_support().min_w_0().truncate().text_overflow(gpui_kit::TextOverflow::TruncateMiddle("…".into())).child(name),
        );
    let Some(target) = target else { return row.into_any_element() };
    let clicked = owner.clone();
    let click = target.clone();
    let menu_owner = owner.clone();
    let key_menu_owner = owner.clone();
    let key_menu = target.clone();
    let menu = target.clone();
    let row = row
        .cursor_pointer()
        .hover(move |style| style.bg(background))
        .on_click(move |event, window, cx| {
            cx.stop_propagation();
            let _ = clicked.update(cx, |desk, cx| desk.activate_graph_ref(&click, event.click_count(), true, window, cx));
        })
        .on_mouse_down(MouseButton::Right, move |event, window, cx| {
            cx.stop_propagation();
            let _ = menu_owner.update(cx, |desk, cx| desk.ref_stack_menu(&menu, event.position, window, cx));
        })
        .on_action(move |_: &ShowContextMenu, window, cx| {
            let _ = key_menu_owner.update(cx, |desk, cx| {
                if let Some(position) = desk.graph.ref_stack.as_ref().map(|stack| stack.menu_position(index)) {
                    desk.ref_stack_menu(&key_menu, position, window, cx);
                }
            });
        });
    let drag = owner.clone();
    row.when_some(graph_ref_drag(target), |row, payload| {
        row.on_drag(payload, move |from: &DragRef, _, window, cx| {
            let RefTarget::Branch { name, .. } = &from.reference else { unreachable!() };
            let preview = cx.new(|_| BranchDrag(name.clone()));
            // GPUI already owns `from`; removing the source surface cannot change the payload.
            let _ = drag.update(cx, |desk, cx| desk.close_ref_stack(false, window, cx));
            preview
        })
    })
    .into_any_element()
}

fn graph_ref_drag(target: &Target) -> Option<DragRef> {
    match target {
        Target::Branch { repo, name, kind, .. } => {
            Some(DragRef { repo: repo.clone(), reference: RefTarget::Branch { name: name.clone(), kind: kind.clone() } })
        }
        _ => None,
    }
}

fn commit_chip(
    chip: &CommitChip,
    owner: &WeakEntity<HjDesk>,
    (color, refs_width, scale): (Hsla, f32, f32),
    (in_trigger, hidden): (bool, bool),
    cx: &App,
) -> AnyElement {
    let CommitChip::Ref { id, label, visible, icon, head, target, .. } = chip else {
        return h_flex()
            .id("graph-ref-HEAD")
            .when(hidden, |chip| chip.invisible())
            .role(Role::Label)
            .aria_label("HEAD")
            .test_support()
            .flex_none()
            .h(CHIP_H)
            .px_1()
            .text_size(ROW_META_FONT)
            .rounded(cx.theme().radius)
            .bg(color.opacity(0.42))
            .child("HEAD")
            .into_any_element();
    };
    let icon = *icon;
    let label = label.clone();
    let drag = graph_ref_drag(target);
    let menu = owner.clone();
    let click = owner.clone();
    let target = target.clone();
    let click_target = target.clone();
    let chip = h_flex()
        .id(id.clone())
        .when(hidden, |chip| chip.invisible())
        .test_support()
        .role(Role::Button)
        .aria_label(label.clone())
        .when(!in_trigger, |chip| chip.block_mouse_except_scroll().tooltip(move |window, cx| Tooltip::new(label.clone()).build(window, cx)))
        .min_w_0()
        .h(CHIP_H)
        .max_w(px(refs_width - REF_CELL_INSET))
        .gap(px(2.))
        .px(px(3.))
        .rounded(cx.theme().radius)
        .bg(color.opacity(if *head { 0.42 } else { 0.25 }))
        .text_size(ROW_META_FONT)
        .cursor_pointer()
        .when(*head, |chip| chip.child(ref_icon(IconName::Check).with_size(px(10. * scale))))
        .when(icon == IconName::Tag, |chip| chip.child(ref_icon(icon).with_size(px(10. * scale))))
        .child(
            div()
                .id("graph-ref-name")
                .test_support()
                .role(Role::Label)
                .aria_label(visible.clone())
                .min_w_0()
                .truncate()
                .text_overflow(gpui_kit::TextOverflow::TruncateMiddle("…".into()))
                .child(visible.clone()),
        )
        .when(icon != IconName::Tag, |chip| chip.child(ref_icon(icon).with_size(px(10. * scale))))
        .on_click(move |event, window, cx| {
            cx.stop_propagation();
            let _ = click.update(cx, |desk, cx| {
                desk.activate_graph_ref(&click_target, event.click_count(), false, window, cx);
            });
        });
    let chip =
        chip.when_some(drag, |chip, onto| {
            let hovered = onto.clone();
            let drop_owner = owner.clone();
            chip.on_drag(onto.clone(), |from: &DragRef, _, _, cx| {
                let RefTarget::Branch { name, .. } = &from.reference else { unreachable!() };
                cx.new(|_| BranchDrag(name.clone()))
            })
            .drag_over::<DragRef>(move |style, from, _, cx| {
                if from.repo == hovered.repo && from.reference != hovered.reference { style.bg(cx.theme().tokens.drop_target) } else { style }
            })
            .on_drop(move |from: &DragRef, window, cx| {
                if from.repo == onto.repo && from.reference != onto.reference {
                    let target = Target::Drop { repo: onto.repo.clone(), dragged: from.reference.clone(), onto: onto.reference.clone() };
                    let pos = window.mouse_position();
                    let _ = drop_owner.update(cx, |desk, cx| desk.open_menu(target, pos, window, cx));
                }
            })
        });
    chip.context_menu(move |popup, window, cx| HjDesk::build_menu(popup, target.as_ref().clone(), &menu, window, cx)).into_any_element()
}

struct BranchDrag(String);
impl gpui_kit::Render for BranchDrag {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div().px_2().py_1().rounded(cx.theme().radius).bg(cx.theme().popover).text_size(ROW_META_FONT).child(self.0.clone())
    }
}

fn ref_entries(snapshot: &Snapshot, repo: &str, now: i64) -> Vec<RefEntry> {
    let Some(data) = snapshot.repos.iter().find(|r| r.id == repo) else { return Vec::new() };
    // Build the lookups once: the virtual list needs every row's model, not just the visible ones.
    let work_branches: HashSet<&str> = snapshot.items.iter().filter(|item| item.repo == repo).map(|item| item.branch.as_str()).collect();
    let mut open_prs = HashMap::new();
    for pr in data.prs.iter().filter(|pr| pr.state == PrState::Open) {
        open_prs.entry(pr.source.as_str()).or_insert(pr.id);
    }
    let branch_entry = |branch: &git::Branch| {
        let mut notes = Vec::new();
        if branch.is_head {
            notes.push("HEAD".to_owned());
        }
        if let Some(id) = open_prs.get(branch.bare_name()) {
            notes.push(format!("#{id}"));
        }
        if branch.gone {
            notes.push("Upstream missing".to_owned());
        }
        if branch.ahead > 0 {
            notes.push(format!("↑{}", branch.ahead));
        }
        if branch.behind > 0 {
            notes.push(format!("↓{}", branch.behind));
        }
        notes.push(model::ago(now, branch.committed_at));
        RefEntry {
            name: branch.bare_name().to_owned(),
            note: notes.join(" · "),
            icon: if branch.kind == RefKind::Local { IconName::GitBranch } else { REMOTE_ICON },
            target: Some(branch_target(repo, branch)),
            selection: Some(branch_selection(repo, &branch.name, &branch.kind, || work_branches.contains(branch.name.as_str()))),
        }
    };
    let mut remotes: BTreeMap<&str, Vec<_>> = BTreeMap::new();
    for branch in &data.branches {
        if let RefKind::Remote { remote } = &branch.kind {
            remotes.entry(remote).or_default().push(branch);
        }
    }
    let mut rows = Vec::with_capacity(data.branches.len() + data.tags.len() + data.stashes.len() + 3 + remotes.len());
    add_refs(&mut rows, "BRANCHES", data.branches.iter().filter(|branch| branch.kind == RefKind::Local).map(branch_entry));
    for (remote, branches) in remotes {
        add_refs(&mut rows, &remote.to_uppercase(), branches.into_iter().map(branch_entry));
    }
    add_refs(
        &mut rows,
        "TAGS",
        data.tags.iter().map(|tag| RefEntry {
            name: tag.name.clone(),
            note: short(&tag.sha).to_owned(),
            icon: IconName::Tag,
            target: Some(Target::Tag { repo: repo.to_owned(), name: tag.name.clone() }),
            selection: Some(in_repo(repo, Kind::Tag, &tag.name)),
        }),
    );
    add_refs(
        &mut rows,
        "STASHES",
        data.stashes.iter().map(|stash| RefEntry {
            name: stash.message.clone(),
            note: stash.name.clone(),
            icon: IconName::Inbox,
            target: Some(Target::Stash { repo: repo.to_owned(), name: stash.name.clone() }),
            selection: Some(in_repo(repo, Kind::Stash, &stash.sha)),
        }),
    );
    rows
}

fn add_refs(rows: &mut Vec<RefEntry>, title: &str, entries: impl Iterator<Item = RefEntry>) {
    let start = rows.len();
    rows.push(RefEntry { name: title.to_owned(), note: String::new(), icon: IconName::GitBranch, target: None, selection: None });
    rows.extend(entries);
    let count = rows.len() - start - 1;
    rows[start].name = format!("{title} {count}");
}

fn render_ref(ix: usize, entry: &RefEntry, selected: Option<&Selection>, owner: &WeakEntity<HjDesk>, cx: &App) -> AnyElement {
    let Some((target, selection)) = entry.target.clone().zip(entry.selection.clone()) else {
        return h_flex()
            .id(SharedString::from(format!("graph-refs-section-{ix}")))
            .test_support()
            .role(Role::Label)
            .aria_label(entry.name.clone())
            .w_full()
            .h(px(ROW))
            .px_3()
            .bg(cx.theme().sidebar)
            .text_size(ROW_META_FONT)
            .font_semibold()
            .text_color(cx.theme().muted_foreground)
            .child(entry.name.clone())
            .into_any_element();
    };
    let active = selected == Some(&selection);
    let menu = owner.clone();
    let click = owner.clone();
    let click_target = target.clone();
    let label = if let Target::Branch { name, .. } = &target { name } else { &entry.name };
    let ax_id = match &selection {
        Selection::InRepo { repo, kind, name } => format!("graph-ref-{repo}-{}-{name}", kind.id()),
        _ => format!("graph-refs-{ix}"),
    };
    ListItem::new(SharedString::from(format!("graph-refs-{ix}")))
        .accessibility_id(ax_id)
        .role(Role::ListItem)
        .aria_selected(active)
        .selected(active)
        .accessibility_label(label.clone())
        .w_full()
        .h(px(ROW))
        .py_0()
        .px_3()
        .text_size(ROW_FONT)
        .on_click(move |event, window, cx| {
            let _ = click.update(cx, |desk, cx| desk.click_graph_ref(selection.clone(), &click_target, event.click_count(), window, cx));
        })
        .child(
            h_flex()
                .w_full()
                .gap_2()
                .child(ref_icon(entry.icon).small())
                .child(div().min_w_0().flex_1().truncate().text_ellipsis_middle().child(observed_graph_text(entry.name.clone())))
                .child(div().min_w_0().max_w(px(212.)).truncate().text_size(ROW_META_FONT).text_color(cx.theme().muted_foreground).child(entry.note.clone())),
        )
        .context_menu(move |popup, window, cx| HjDesk::build_menu(popup, target.clone(), &menu, window, cx))
        .into_any_element()
}

#[cfg(test)]
mod tests;
