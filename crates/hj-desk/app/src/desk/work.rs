use super::{
    BASE_REM, CHIP_H, DeskButtonLabel, HEADER_CONTROL_H, HjDesk, ROW_FONT, ROW_META_FONT, SECTION_HEADER_H, UI_FONT, compact_tag,
    graph::{GraphScope, REMOTE_ICON, ref_icon},
    repo_mark, repo_mark_dot, tabular_numbers,
};
use crate::model::{self, BranchGroups, DragRef, RepoData, Row, Selection, Snapshot, UiState};
use gpui_kit::assets::IconName as AssetIcon;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, FocusableExt as _, Icon, IconName, Sizable as _, StyledExt as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{Input, InputEvent, InputState},
    list::ListItem,
    menu::{ContextMenuExt as _, DropdownMenu as _, PopupMenuItem},
    scroll::Scrollbar,
    spinner::Spinner,
    tag::Tag,
    tooltip::Tooltip,
    v_flex,
};
use gpui_kit::{
    AnyElement, App, AppContext as _, AssetSource as _, Context, Entity, FocusHandle, Focusable as _, InteractiveElement as _, IntoElement, KeyBinding,
    ListAlignment, ListState, ParentElement as _, Render, Role, SharedString, StatefulInteractiveElement as _, StyleRefinement, Styled as _, Subscription,
    TestSupportExt as _, WeakEntity, Window, div, list, point, prelude::FluentBuilder as _, px,
};
use hj_desk_core::action::{RefTarget, RepoEnv, Target, ViewOp};
use hj_desk_core::diff::DraftStat;
use hj_desk_core::forge::{BuildState, PrState, PullRequest};
use hj_desk_core::git::{Branch, GraphRoots, RefKind, Worktree};
use hj_desk_core::herdr::Terminal;
use hj_desk_core::workitem::WorkItem;
use std::{
    borrow::Cow,
    collections::{BTreeSet, HashMap},
    path::{Path, PathBuf},
    sync::Arc,
};

mod branches;
use branches::WorkBranches;

const WORK_PREFERENCES: &str = "ui";
const WORK_PREFERENCES_VERSION: u32 = 1;

#[derive(Clone, Default, serde::Deserialize, serde::Serialize)]
struct WorkPreferences {
    #[serde(default)]
    all_work_branches: BTreeSet<String>,
}

impl WorkPreferences {
    fn load(dir: &Path) -> Self {
        hj_desk_core::store::load(dir, WORK_PREFERENCES, WORK_PREFERENCES_VERSION).map_or_else(Self::default, |stored| stored.data)
    }
}

gpui_kit::actions!(desk_work, [Previous, Next, First, Last, PreviousRepo, NextRepo, Fold, Unfold, Open, EscapeFilter]);
gpui_kit::assets::icon_assets!(WorkIcons, [Check, FolderGit2, MessageCircle, Server]);

const INSET: f32 = 8.;
// Keep counts and actions out of the kit's 16 px vertical scrollbar track.
const SCROLLBAR_GUTTER: f32 = 16.;
const CHEVRON: f32 = 12.;
const GAP: f32 = 4.;
const NAME_X: f32 = INSET + CHEVRON + GAP;
const REF_X: f32 = NAME_X;
const CHILD_X: f32 = NAME_X + 12.;
const STATUS_SLOT: f32 = 16.;
const REMOTE_REF_X: f32 = REF_X + 2. * (CHEVRON + GAP);
const ITEM_H: f32 = 24.;
const SUBROW_H: f32 = 21.;
const NAME_MIN: f32 = 128.;
// At the 320 px minimum pane width, leave room for the status rail and name.
const DIVERGENCE_MAX: f32 = 88.;
// Leave room for the title and right-side badges at the minimum pane width.
const PR_TARGET_MAX: f32 = 72.;

fn row_height(row: &Row) -> f32 {
    if matches!(row, Row::Repo { .. } | Row::Item { .. }) { ITEM_H } else { SUBROW_H }
}

pub(super) fn init(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("up", Previous, Some("DeskWork")),
        KeyBinding::new("down", Next, Some("DeskWork")),
        KeyBinding::new("home", First, Some("DeskWork")),
        KeyBinding::new("end", Last, Some("DeskWork")),
        KeyBinding::new("cmd-up", First, Some("DeskWork")),
        KeyBinding::new("cmd-down", Last, Some("DeskWork")),
        KeyBinding::new("alt-up", PreviousRepo, Some("DeskWork")),
        KeyBinding::new("alt-down", NextRepo, Some("DeskWork")),
        KeyBinding::new("left", Fold, Some("DeskWork")),
        KeyBinding::new("right", Unfold, Some("DeskWork")),
        KeyBinding::new("enter", Open, Some("DeskWork")),
        KeyBinding::new("escape", EscapeFilter, Some("WorkBranchFilter > Input")),
    ]);
}

pub(super) struct WorkPane {
    rows: Vec<WorkRow>,
    repos: HashMap<String, RepoRow>,
    branch_index: WorkBranches,
    preferences: WorkPreferences,
    preference_dir: Option<PathBuf>,
    preference_writes: smol::channel::Sender<(PathBuf, WorkPreferences)>,
    pub(super) focus: FocusHandle,
    visible_focus: FocusHandle,
    filter: Entity<InputState>,
    _filter_sub: Subscription,
    scroll: ListState,
    selected: Option<usize>,
    // Section headers don't own a detail selection but remain navigable.
    selected_section: Option<SharedString>,
    has_repos: bool,
    #[cfg(test)]
    pub(super) rebuilds: usize,
}

struct WorkRow {
    row: Row,
    key: Option<Selection>,
    id: SharedString,
    collapse: Option<Collapse>,
    folded: bool,
    item: Option<Box<ItemRow>>,
}

struct RepoRow {
    head: String,
    stale: Option<String>,
    count: usize,
    blocked: usize,
    hidden: Option<Arc<[String]>>,
    hidden_source: HiddenSource,
}

#[derive(Default)]
struct HiddenSource {
    explicit: BTreeSet<String>,
    solo: Option<String>,
}

struct ItemRow {
    // Index into the snapshot that built these rows; the work item need not be copied.
    index: usize,
    target: Option<Target>,
    drag: Option<DragRef>,
    blocked: bool,
}

#[derive(Clone)]
enum Collapse {
    Repo(String),
    Section(String),
    Remote(String, String),
}

fn apply_fold(ui: &mut UiState, collapse: Collapse, folded: bool) -> bool {
    let set_fold = |collapsed: &mut BTreeSet<String>, key| if folded { collapsed.insert(key) } else { collapsed.remove(&key) };
    match collapse {
        Collapse::Repo(key) => set_fold(&mut ui.collapsed_repos, key),
        Collapse::Section(key) => set_fold(&mut ui.collapsed, key),
        Collapse::Remote(repo, remote) => ui.set_remote_expanded(&repo, &remote, !folded),
    }
}

enum Move {
    Previous,
    Next,
    First,
    Last,
    PreviousRepo,
    NextRepo,
}

impl WorkPane {
    pub(super) fn new(dir: Option<PathBuf>, window: &mut Window, cx: &mut Context<HjDesk>) -> Self {
        let preferences = dir.as_deref().map(WorkPreferences::load).unwrap_or_default();
        let (writes, jobs) = smol::channel::unbounded::<(PathBuf, WorkPreferences)>();
        cx.background_spawn(async move {
            while let Ok((dir, preferences)) = jobs.recv().await {
                if let Err(error) = hj_desk_core::store::save(&dir, WORK_PREFERENCES, WORK_PREFERENCES_VERSION, &preferences) {
                    eprintln!("Could not save Work preferences: {error}");
                }
            }
        })
        .detach();
        let filter = cx.new(|cx| InputState::new(window, cx).placeholder("Filter branches…"));
        let filter_sub = cx.subscribe_in(&filter, window, |desk, filter, event: &InputEvent, _, cx| {
            if matches!(event, InputEvent::Change) {
                let value = filter.read(cx).value();
                desk.apply_work_filter(&value, cx);
            }
        });
        Self {
            rows: Vec::new(),
            repos: HashMap::new(),
            branch_index: WorkBranches::default(),
            preferences,
            preference_dir: dir,
            preference_writes: writes,
            focus: cx.focus_handle(),
            visible_focus: cx.focus_handle(),
            filter,
            _filter_sub: filter_sub,
            scroll: ListState::new(0, ListAlignment::Top, px(128.)),
            selected: None,
            selected_section: None,
            has_repos: false,
            #[cfg(test)]
            rebuilds: 0,
        }
    }

    pub(super) fn set_filter_input(&self, value: &str, window: &mut Window, cx: &mut App) {
        if self.filter.read(cx).value().as_ref() != value {
            self.filter.update(cx, |input, cx| input.set_value(value.to_owned(), window, cx));
        }
    }

    pub(super) fn replace_rows(&mut self, rows: Vec<Row>, ui: &UiState, snapshot: &Snapshot, has_repos: bool) {
        self.has_repos = has_repos;
        self.install_rows(rows, ui, snapshot);
    }

    pub(super) fn install_preference_dir(&mut self, dir: &Path) {
        if self.preference_dir.as_deref() != Some(dir) {
            self.preferences = WorkPreferences::load(dir);
            self.preference_dir = Some(dir.to_owned());
        }
    }

    pub(super) fn visible_only(&self, desk: Option<&str>) -> bool {
        desk.is_none_or(|desk| !self.preferences.all_work_branches.contains(desk))
    }

    pub(super) fn graph_roots(&self, repo: &str, scope: GraphScope) -> Option<&GraphRoots> {
        self.branch_index.roots(repo, scope)
    }

    fn install_rows(&mut self, rows: Vec<Row>, ui: &UiState, snapshot: &Snapshot) {
        #[cfg(test)]
        {
            self.rebuilds += 1;
        }
        let shown: BTreeSet<_> = rows
            .iter()
            .filter_map(|row| match row {
                Row::Repo { repo } => Some(repo.as_str()),
                _ => None,
            })
            .collect();
        let envs: HashMap<_, _> = snapshot.envs.iter().filter(|env| shown.contains(env.id.as_str())).map(|env| (env.id.as_str(), env)).collect();
        // Branch queries keep the Repository metadata (including Solo's
        // hidden ref index) from this Snapshot, even for temporarily hidden rows.
        for data in snapshot.repos.iter().filter(|data| shown.contains(data.id.as_str())) {
            let summary = self.repos.entry(data.id.clone()).or_insert_with(|| {
                let env = envs.get(data.id.as_str()).copied();
                RepoRow {
                    head: env.and_then(RepoEnv::head).unwrap_or("Detached HEAD").to_owned(),
                    stale: data.error.clone(),
                    count: 0,
                    blocked: 0,
                    hidden: None,
                    hidden_source: HiddenSource::default(),
                }
            });
            let explicit = ui.hidden.get(&data.id);
            let solo = solo_ref(ui, &data.id);
            if solo != summary.hidden_source.solo.as_deref()
                || explicit.map_or(!summary.hidden_source.explicit.is_empty(), |explicit| explicit != &summary.hidden_source.explicit)
            {
                let groups = self.branch_index.groups(&data.id, ui.work_visible_only);
                summary.hidden = hidden_refs(data, groups, envs.get(data.id.as_str()).copied(), snapshot, ui);
                summary.hidden_source = HiddenSource { explicit: explicit.cloned().unwrap_or_default(), solo: solo.map(str::to_owned) };
            }
        }
        let mut items = HashMap::new();
        for repo in shown {
            let groups = self.branch_index.groups(repo, ui.work_visible_only);
            let summary = self.repos.get_mut(repo).expect("shown repositories have metadata");
            summary.count = groups.items.len();
            summary.blocked = 0;
            for &ix in &groups.items {
                let item = &snapshot.items[ix];
                let blocked = item.agents.iter().filter(|agent| blocked(agent)).count();
                summary.blocked += blocked;
                items.insert((item.repo.as_str(), item.branch.as_str()), (ix, blocked != 0));
            }
        }
        // Keep the current viewport on refresh; only invalidate heights when the row shape changes.
        if rows.len() != self.rows.len() || rows.iter().zip(&self.rows).any(|(new, old)| row_height(new) != row_height(&old.row)) {
            let mut top = self.scroll.logical_scroll_top();
            top.item_ix = top.item_ix.min(rows.len().saturating_sub(1));
            self.scroll.reset_with_uniform_height(rows.len(), px(SUBROW_H));
            if !rows.is_empty() {
                top.offset_in_item = top.offset_in_item.min(px(row_height(&rows[top.item_ix]) - 1.));
                self.scroll.scroll_to(top);
            }
        }
        self.rows = rows
            .into_iter()
            .map(|row| {
                let key = row.selection();
                let (collapse, folded) = match &row {
                    _ if ui.work_branches_filtered() => (None, false),
                    Row::Repo { repo } => (Some(Collapse::Repo(repo.clone())), ui.collapsed_repos.contains(repo)),
                    Row::Section { repo, kind, .. } => {
                        let key = kind.key(repo);
                        let folded = ui.collapsed.contains(&key);
                        (Some(Collapse::Section(key)), folded)
                    }
                    Row::Remote { repo, name, .. } => (Some(Collapse::Remote(repo.clone(), name.clone())), !ui.remote_expanded(repo, name)),
                    _ => (None, false),
                };
                let id = match (&key, &row) {
                    (Some(Selection::InRepo { repo, kind, name }), _) => {
                        format!("work-{}-{repo}-{name}", kind.id())
                    }
                    (_, Row::Section { repo, kind, .. }) => {
                        format!("work-section-{repo}-{}", kind.label())
                    }
                    (_, Row::Problem { repo, message }) => format!("work-problem-{}-{message}", repo.as_deref().unwrap_or("herdr")),
                    _ => unreachable!("all remaining rows have a selection key"),
                }
                .into();
                let item = match &row {
                    Row::Item { repo, branch } => items.get(&(repo.as_str(), branch.as_str())).map(|&(ix, blocked)| {
                        let item = &snapshot.items[ix];
                        let branch = item.local.as_ref().or(item.remote.as_ref());
                        let target = branch
                            .map(|branch| model::branch_target(repo, branch))
                            .or_else(|| Some(Target::Worktree { repo: repo.clone(), tree: item.worktree.clone()? }));
                        Box::new(ItemRow { index: ix, target, drag: branch.map(|branch| DragRef::for_branch(repo, branch)), blocked })
                    }),
                    _ => None,
                };
                WorkRow { row, key, id, collapse, folded, item }
            })
            .collect();
        if ui.selected.is_some() {
            self.selected_section = None;
        }
        self.selected = if let Some(key) = ui.selected.as_ref() {
            self.rows.iter().position(|row| row.key.as_ref() == Some(key))
        } else {
            self.selected_section.as_ref().and_then(|id| self.rows.iter().position(|row| &row.id == id))
        };
    }

    /// Refresh the copies used by existing Work rows; their IDs, targets and scroll state stay put.
    pub(super) fn patch_terminal_activity(&mut self, activity: &[model::TerminalActivity], snapshot: &Snapshot) {
        let mut terminals = HashMap::new();
        let mut badges = HashMap::new();
        for change in activity {
            let Some(index) = change.item else { continue };
            let item = &snapshot.items[index];
            let Some(repo) = self.repos.get_mut(&item.repo) else { continue };
            let terminal = &snapshot.terminals[change.terminal];
            terminals.insert(terminal.address.as_str(), terminal);
            let delta = isize::from(blocked(terminal)) - isize::from(blocked(&change.previous));
            if delta != 0 {
                repo.blocked = repo.blocked.checked_add_signed(delta).expect("the changed Agent was already counted in its Repository");
                badges.insert(index, item.agents.iter().any(blocked));
            }
        }
        if terminals.is_empty() {
            return;
        }
        for row in &mut self.rows {
            if let Some(item) = &mut row.item
                && let Some(&blocked) = badges.get(&item.index)
            {
                item.blocked = blocked;
            }
            if let Row::ItemAgent { terminal, .. } | Row::ItemServer { terminal, .. } = &mut row.row
                && let Some(&updated) = terminals.get(terminal.address.as_str())
            {
                terminal.clone_from(updated);
            }
        }
    }

    fn selected_entry(&self) -> Option<&WorkRow> {
        self.selected.and_then(|ix| self.rows.get(ix))
    }

    pub(super) fn selected_row(&self) -> Option<&Row> {
        self.selected_entry().map(|entry| &entry.row)
    }

    pub(super) fn clear_selection(&mut self) {
        self.selected = None;
        self.selected_section = None;
    }

    pub(super) fn scroll_to_selected(&self) {
        if let Some(ix) = self.selected {
            self.scroll.scroll_to_reveal_item(ix);
        }
    }

    fn destination(&self, movement: Move) -> Option<usize> {
        let selectable = |ix: &usize| self.rows[*ix].key.is_some() || self.rows[*ix].collapse.is_some();
        match movement {
            Move::Previous => (0..self.selected.unwrap_or(self.rows.len())).rev().find(selectable),
            Move::Next => (self.selected.map_or(0, |ix| ix + 1)..self.rows.len()).find(selectable),
            Move::First => (0..self.rows.len()).find(selectable),
            Move::Last => (0..self.rows.len()).rev().find(selectable),
            Move::PreviousRepo => (0..self.selected.unwrap_or(self.rows.len())).rev().find(|&ix| matches!(self.rows[ix].row, Row::Repo { .. })),
            Move::NextRepo => (self.selected.map_or(0, |ix| ix + 1)..self.rows.len()).find(|&ix| matches!(self.rows[ix].row, Row::Repo { .. })),
        }
    }
}

fn work_icon(name: AssetIcon, cx: &App) -> Icon {
    let svg = WorkIcons.load(name.path().as_ref()).expect("embedded Work icon").expect("icon listed in WorkIcons");
    Icon::new(name).data(&svg).size(px(CHEVRON)).text_color(cx.theme().muted_foreground)
}

const SERVER_STATUS: &str = "Dev server running";

fn worktree_folder(tree: &Worktree) -> std::borrow::Cow<'_, str> {
    tree.path.file_name().unwrap_or(tree.path.as_os_str()).to_string_lossy()
}

fn worktree_status(tree: &Worktree) -> &'static str {
    if tree.is_main { "Main worktree" } else { "Worktree" }
}

fn status_slot(id: &'static str, icon: AssetIcon, status: Option<(&'static str, SharedString, gpui_kit::Hsla)>, cx: &App) -> AnyElement {
    let slot = h_flex().size(px(STATUS_SLOT)).flex_none().justify_center();
    if let Some((label, help, color)) = status {
        slot.id(id)
            .test_support()
            .role(Role::Image)
            .aria_label(label)
            .tooltip(move |window, cx| {
                let help = help.clone();
                Tooltip::element(move |_, _| div().id("work-status-tooltip").test_support().role(Role::Label).aria_label(help.clone()).child(help.clone()))
                    .text_size(ROW_META_FONT)
                    .build(window, cx)
            })
            .child(work_icon(icon, cx).text_color(color))
            .into_any_element()
    } else {
        slot.into_any_element()
    }
}

pub(super) fn worktree_indicator(id: &'static str, tree: Option<&Worktree>, cx: &App) -> AnyElement {
    let theme = cx.theme();
    let status = tree.map(|tree| {
        let label = worktree_status(tree);
        let color = if tree.is_main { theme.muted_foreground } else { theme.foreground };
        (label, format!("{label} · {}", worktree_folder(tree)).into(), color)
    });
    status_slot(id, AssetIcon::FolderGit2, status, cx)
}

fn status_rail(item: &WorkItem, cx: &App) -> impl IntoElement {
    let theme = cx.theme();
    let server = (!item.servers.is_empty()).then(|| {
        let url = item.servers.iter().find_map(|server| server.urls().into_iter().next());
        let help = url.map_or_else(|| SharedString::from(SERVER_STATUS), |url| format!("{SERVER_STATUS} · {url}").into());
        (SERVER_STATUS, help, theme.success)
    });
    h_flex()
        .id("work-status-rail")
        .test_support()
        .flex_none()
        .gap(px(GAP))
        .child(worktree_indicator("work-wt-indicator", item.worktree.as_ref(), cx))
        .child(status_slot("work-srv-indicator", AssetIcon::Server, server, cx))
}

fn chip(tag: Tag, label: impl Into<SharedString>) -> Tag {
    compact_tag(tag).max_w(px(128.)).flex_none().child(div().min_w_0().truncate().child(label.into()))
}

pub(super) fn stale_chip(error: &str) -> impl IntoElement {
    let error = SharedString::from(error.to_owned());
    div()
        .id("work-stale")
        .aria_label(format!("Stale: {error}"))
        .child(chip(Tag::warning().outline(), "stale"))
        .tooltip(move |window, cx| Tooltip::new(error.clone()).build(window, cx))
}

fn pr_state(pr: &PullRequest, label: impl Into<SharedString>) -> Tag {
    let tag = match pr.state {
        PrState::Open => Tag::info(),
        PrState::Draft => Tag::secondary().outline(),
        PrState::Merged => Tag::success(),
        PrState::Declined => Tag::danger().outline(),
    };
    chip(tag, label)
}

fn agent_chip(agent: &Terminal, label: impl Into<SharedString>) -> Tag {
    let tag = match agent.status.as_deref() {
        Some("blocked") => Tag::warning(),
        Some("working") => Tag::info(),
        Some("done") => Tag::success(),
        Some("idle") => Tag::secondary(),
        _ => Tag::secondary().outline(),
    };
    chip(tag, label)
}

fn agent_name(agent: &Terminal) -> &str {
    agent.name.as_deref().or(agent.agent.as_deref()).unwrap_or(&agent.address)
}

fn blocked(agent: &Terminal) -> bool {
    agent.status.as_deref() == Some("blocked")
}

fn label(text: impl Into<SharedString>) -> gpui_kit::Div {
    div().flex_1().min_w_0().truncate().child(text.into())
}

fn ref_label(text: impl Into<SharedString>) -> gpui_kit::Div {
    label(text).text_ellipsis_middle()
}

fn meta(text: impl Into<SharedString>, cx: &App) -> gpui_kit::Div {
    div().text_size(ROW_META_FONT).text_color(cx.theme().muted_foreground).child(text.into())
}

fn divergence(branch: &Branch, cx: &App) -> Option<AnyElement> {
    let text = if branch.gone {
        "gone".to_owned()
    } else if branch.ahead > 0 || branch.behind > 0 {
        match (branch.ahead, branch.behind) {
            (0, behind) => format!("↓{behind}"),
            (ahead, 0) => format!("↑{ahead}"),
            (ahead, behind) => format!("↑{ahead} ↓{behind}"),
        }
    } else {
        return None;
    };
    let text = SharedString::from(text);
    Some(
        div()
            .child(text.clone())
            .id("work-divergence")
            .flex_none()
            .font_features(tabular_numbers())
            .max_w(px(DIVERGENCE_MAX))
            .truncate()
            .text_size(ROW_META_FONT)
            .text_color(cx.theme().muted_foreground)
            .tooltip(move |window, cx| Tooltip::new(text.clone()).build(window, cx))
            .into_any_element(),
    )
}

fn action_button(id: &'static str, text: &'static str, target: Target, action: String, desk: &WeakEntity<HjDesk>) -> Button {
    let desk = desk.clone();
    Button::new(id).desk_label(text).ghost().xsmall().on_click(move |_, window, cx| {
        cx.stop_propagation();
        let _ = desk.update(cx, |this, cx| this.invoke(target.clone(), &action, window, cx));
    })
}

fn draft_files(stat: &DraftStat) -> String {
    format!("{} {}", stat.files, if stat.files == 1 { "file" } else { "files" })
}

pub(super) fn draft_count(stat: &DraftStat, cx: &App) -> gpui_kit::Div {
    let files = draft_files(stat);
    let lines = stat.added.zip(stat.deleted);
    h_flex()
        .gap_1()
        .font_family(cx.theme().mono_font_family.clone())
        .font_features(tabular_numbers())
        .text_size(ROW_META_FONT)
        .text_color(cx.theme().muted_foreground)
        .child(files)
        .when_some(lines, |count, (added, deleted)| {
            count.child(div().text_color(cx.theme().success).child(format!("+{added}"))).child(div().text_color(cx.theme().danger).child(format!("−{deleted}")))
        })
}

fn work_draft(item: &WorkItem, snapshot: &Snapshot, desk: &WeakEntity<HjDesk>, ix: usize, cx: &App) -> Option<gpui_kit::Div> {
    let tree = item.worktree.as_ref().filter(|tree| tree.branch.as_deref().unwrap_or(&tree.sha) == item.branch)?;
    // Reserve the same trailing space for clean and dirty Worktrees. A status
    // event must not reflow a branch name, Ticket key, or status icon.
    let slot = h_flex().w(px(94.)).flex_none().justify_end();
    let Some(stat) = snapshot.draft(&item.repo, &tree.path) else { return Some(slot) };
    let id = SharedString::from(format!("work-draft-{}-{}", item.repo, item.branch));
    let repo = item.repo.clone();
    let dir = tree.path.clone();
    let target = Target::Changes { dir: dir.clone() };
    let click = desk.clone();
    let menu = desk.clone();
    Some(
        slot.child(
            draft_count(stat, cx)
                .id(id.clone())
                .accessibility_id(id)
                .test_support()
                .role(Role::Button)
                .aria_label({
                    let files = draft_files(stat);
                    stat.added.zip(stat.deleted).map_or_else(|| files.clone(), |(a, d)| format!("{files} +{a} −{d}"))
                })
                .h(CHIP_H)
                .max_w_full()
                .overflow_hidden()
                .px_1()
                .rounded(cx.theme().radius)
                .border_1()
                .border_color(cx.theme().border)
                .cursor_pointer()
                .tooltip(|window, cx| Tooltip::new("Draft: uncommitted work in this worktree").build(window, cx))
                .on_click(move |_, window, cx| {
                    cx.stop_propagation();
                    let _ = click.update(cx, |desk, cx| {
                        desk.select_work(ix, true, window, cx);
                        desk.open_draft_changes(&repo, &dir, None, window, cx);
                    });
                })
                .context_menu(move |popup, window, cx| HjDesk::build_menu(popup, target.clone(), &menu, window, cx)),
        ),
    )
}

fn work_item(item: &WorkItem, draft: Option<gpui_kit::Div>, review: Option<AnyElement>, cx: &App) -> gpui_kit::Div {
    let title = SharedString::from(item.title());
    let keys = item.tickets.iter().map(|key| key.as_str()).collect::<Vec<_>>();
    let mut unshown = keys.iter().copied().filter(|key| !item.branch.contains(key));
    let badge = unshown.next().map(|key| (key, unshown.count()));
    // Keep the Draft, review and status rail visible before the middle-truncated name.
    let name_min = if review.is_some() {
        56.
    } else if draft.is_some() && badge.is_some() {
        80.
    } else {
        NAME_MIN
    };
    let title_help = SharedString::from(if keys.is_empty() { title.to_string() } else { format!("{title}\n{}", keys.join(", ")) });

    h_flex()
        .w_full()
        .h(px(ITEM_H))
        .gap(px(GAP))
        .child(
            h_flex()
                .h_full()
                .flex_1()
                .min_w(px(name_min))
                // The badge wraps as a unit and is clipped on the next line if
                // even the minimum name width would not leave room for it.
                .flex_wrap()
                .content_start()
                .gap(px(GAP))
                .overflow_hidden()
                .child(
                    ref_label(title.clone())
                        .id("work-item-name")
                        .test_support()
                        .role(Role::Label)
                        .aria_label(title)
                        .h(px(ITEM_H))
                        .line_height(px(ITEM_H))
                        .flex_1()
                        .min_w(px(name_min))
                        .tooltip(move |window, cx| Tooltip::new(title_help.clone()).build(window, cx)),
                )
                .when_some(badge, |name, (key, count)| {
                    let key = SharedString::from(key.to_owned());
                    let help = SharedString::from(keys.join(", "));
                    name.child(
                        h_flex()
                            .id("work-ticket-links")
                            .h(px(ITEM_H))
                            .flex_none()
                            .gap_1()
                            .tooltip(move |window, cx| Tooltip::new(help.clone()).build(window, cx))
                            .child(
                                div()
                                    .id(SharedString::from(format!("work-key-{key}")))
                                    .test_support()
                                    .aria_label(key.clone())
                                    .child(chip(Tag::secondary().outline(), key)),
                            )
                            .when(count > 0, |badge| badge.child(meta(format!("+{count}"), cx).id("work-more-keys").test_support())),
                    )
                }),
        )
        .children(item.local.as_ref().or(item.remote.as_ref()).and_then(|branch| divergence(branch, cx)))
        .children(review)
        .children(draft)
        .child(status_rail(item, cx))
}

fn pr_row(pr: &PullRequest, cx: &App) -> gpui_kit::Div {
    let state = match pr.state {
        PrState::Open => "Open",
        PrState::Draft => "Draft",
        PrState::Merged => "Merged",
        PrState::Declined => "Declined",
    };
    let counts = SharedString::from(format!(
        "{} approval{}, {} comment{}",
        pr.approvals,
        if pr.approvals == 1 { "" } else { "s" },
        pr.comments,
        if pr.comments == 1 { "" } else { "s" },
    ));
    let stat = |icon, count: u32| h_flex().gap(px(2.)).child(work_icon(icon, cx)).child(meta(count.to_string(), cx));
    let number = SharedString::from(format!("#{}", pr.id));
    let target = SharedString::from(format!("→ {}", pr.target));
    h_flex()
        .w_full()
        .gap(px(GAP))
        .child(
            h_flex()
                .id("work-row-text")
                .test_support()
                .flex_1()
                .min_w_0()
                .gap(px(GAP))
                .text_color(cx.theme().muted_foreground)
                .child(div().id("work-pr-number").test_support().aria_label(number.clone()).flex_none().child(number))
                .child(label(pr.title.clone()).id("work-pr-title").test_support()),
        )
        .child(
            meta(target.clone(), cx)
                .id("work-pr-target")
                .test_support()
                .role(Role::Label)
                .aria_label(target.clone())
                .flex_none()
                .max_w(px(PR_TARGET_MAX))
                .truncate()
                .text_ellipsis_middle()
                .tooltip(move |window, cx| Tooltip::new(target.clone()).text_size(ROW_META_FONT).build(window, cx)),
        )
        .child(pr_state(pr, state))
        .child(
            h_flex()
                .id("work-pr-counts")
                .test_support()
                .role(Role::Image)
                .aria_label(counts.clone())
                .flex_none()
                .gap(px(GAP))
                .child(stat(AssetIcon::Check, pr.approvals))
                .child(stat(AssetIcon::MessageCircle, pr.comments))
                .tooltip(move |window, cx| Tooltip::new(counts.clone()).text_size(ROW_META_FONT).build(window, cx)),
        )
        .children(pr.build.map(|build| match build {
            BuildState::Running => chip(Tag::info().outline(), "Running"),
            BuildState::Passed => chip(Tag::success().outline(), "Passed"),
            BuildState::Failed => chip(Tag::danger().outline(), "Failed"),
        }))
}

fn solo_ref<'a>(ui: &'a UiState, repo: &str) -> Option<&'a str> {
    ui.solo.as_ref().filter(|(id, _)| id == repo).map(|(_, rev)| rev.as_str())
}

fn hidden_refs(data: &RepoData, branches: &BranchGroups, env: Option<&RepoEnv>, snapshot: &Snapshot, ui: &UiState) -> Option<Arc<[String]>> {
    let repo = &data.id;
    let mut refs: BTreeSet<_> = ui.hidden.get(repo).into_iter().flatten().map(String::as_str).collect();
    let solo = solo_ref(ui, repo);
    if let Some(solo) = solo {
        #[cfg(test)]
        tests::SOLO_REF_PASSES.with(|passes| passes.set(passes.get() + 1));
        refs.extend(branches.indices().map(|ix| data.branches[ix].name.as_str()).filter(|name| *name != solo));
        refs.extend(data.tags.iter().map(|t| t.name.as_str()).filter(|name| *name != solo));
        refs.extend(data.stashes.iter().map(|s| s.name.as_str()).filter(|name| *name != solo));
        refs.extend(branches.items.iter().map(|&ix| &snapshot.items[ix]).filter(|item| item.branch != solo).map(|item| item.branch.as_str()));
        if let Some(env) = env {
            refs.extend(env.worktrees.iter().map(|tree| tree.branch.as_deref().unwrap_or(&tree.sha)).filter(|name| *name != solo));
        }
    }
    (solo.is_some() || !refs.is_empty()).then(|| refs.into_iter().map(str::to_owned).collect())
}

fn hidden_menu(repo: &str, refs: Arc<[String]>, desk: &WeakEntity<HjDesk>) -> impl IntoElement {
    let repo = repo.to_owned();
    let desk = desk.clone();
    Button::new(SharedString::from(format!("work-hidden-{repo}")))
        .outline()
        .xsmall()
        .desk_label(format!("{} hidden", refs.len()))
        .on_click(|_, _, cx| cx.stop_propagation())
        .dropdown_menu(move |mut popup, _, _| {
            for rev in refs.iter() {
                let (desk, repo, rev) = (desk.clone(), repo.clone(), rev.clone());
                popup = popup.item(PopupMenuItem::new(format!("Reveal {rev}")).on_click(move |_, window, cx| {
                    let _ = desk.update(cx, |this, cx| this.apply_view(&repo, ViewOp::Reveal(rev.clone()), window, cx));
                }));
            }
            if !refs.is_empty() {
                popup = popup.separator();
            }
            let (desk, repo) = (desk.clone(), repo.clone());
            popup.item(PopupMenuItem::new("Show all").on_click(move |_, window, cx| {
                let _ = desk.update(cx, |this, cx| {
                    this.ui.hidden.remove(&repo);
                    if solo_ref(&this.ui, &repo).is_some() {
                        this.ui.solo = None;
                    }
                    this.rebuild(window, cx);
                    this.reload_detail(window, cx);
                });
            }))
        })
}

fn valid_drop(from: &DragRef, onto: &DragRef) -> bool {
    from.repo == onto.repo && from.reference != onto.reference
}

fn drop_highlight(style: StyleRefinement, from: &DragRef, onto: &DragRef, cx: &App) -> StyleRefinement {
    if valid_drop(from, onto) { style.bg(cx.theme().tokens.drop_target) } else { style }
}

struct RefPreview(String);

impl Render for RefPreview {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .child(self.0.clone())
            .text_size(ROW_FONT)
            .bg(cx.theme().background)
            .border_1()
            .border_color(cx.theme().border)
            .rounded(cx.theme().radius_lg)
            .px_2()
            .py_1()
    }
}

impl WorkRow {
    fn drag(&self, snapshot: &Snapshot) -> Option<DragRef> {
        match self.row {
            Row::Item { .. } => self.item.as_ref().and_then(|item| item.drag.clone()),
            Row::Branch { .. } => model::drag(&self.row, snapshot),
            _ => None,
        }
    }

    fn target(&self, snapshot: &Snapshot) -> Option<Target> {
        match self.row {
            Row::Item { .. } => self.item.as_ref().and_then(|item| item.target.clone()),
            _ => model::target(&self.row, snapshot),
        }
    }

    fn render(&self, ix: usize, owner: &HjDesk, desk: &WeakEntity<HjDesk>, cx: &App) -> AnyElement {
        let snapshot = &owner.snapshot;
        let target = self.target(snapshot);
        let selected = owner.work.selected == Some(ix);
        let chevron = |id: &'static str| {
            let desk = desk.clone();
            h_flex()
                .id(id)
                .test_support()
                .flex_none()
                .w(px(CHEVRON))
                .when(self.collapse.is_some(), |rail| {
                    rail.child(Icon::new(if self.folded { IconName::ChevronRight } else { IconName::ChevronDown }).size(px(CHEVRON)))
                })
                .on_click(move |event, window, cx| {
                    if event.modifiers().alt {
                        cx.stop_propagation();
                        let _ = desk.update(cx, |this, cx| this.fold_work_siblings(ix, window, cx));
                    }
                })
        };
        let mut item = ListItem::new(self.id.clone())
            .accessibility_id(self.id.clone())
            .role(Role::ListItem)
            .aria_selected(selected)
            .when(self.collapse.is_some(), |item| item.aria_expanded(!self.folded))
            .selected(selected)
            .h(gpui_kit::rems(row_height(&self.row) / super::BASE_REM))
            .py_0()
            .px(px(INSET))
            .pr(px(SCROLLBAR_GUTTER))
            .w_full()
            .text_size(ROW_FONT)
            .text_color(cx.theme().foreground);

        let (body, accessible_name) = match &self.row {
            Row::Repo { repo } => {
                item = item.bg(cx.theme().sidebar);
                let RepoRow { head, stale, count, blocked, hidden, .. } = &owner.work.repos[repo];
                let body = h_flex()
                    .w_full()
                    .gap(px(GAP))
                    .child(chevron("work-repo-chevron"))
                    .children(owner.desk().and_then(|desk| repo_mark(desk, repo, cx)).map(repo_mark_dot))
                    .child(div().id("work-repo-name").test_support().font_semibold().child(repo.clone()))
                    .child(ref_label(head.clone()).text_size(ROW_META_FONT).text_color(cx.theme().muted_foreground))
                    .when(*blocked > 0, |body| body.child(chip(Tag::warning(), format!("{blocked} blocked"))))
                    .when_some(stale.as_deref(), |body, error| body.child(stale_chip(error)))
                    .when_some(hidden.as_ref(), |body, refs| body.child(hidden_menu(repo, refs.clone(), desk)))
                    .child(meta(count.to_string(), cx).font_features(tabular_numbers()));
                (body, format!("{repo}, {head}, {count} work items, {blocked} blocked"))
            }
            Row::Section { kind, count, .. } => {
                let body = h_flex()
                    .w_full()
                    .gap(px(GAP))
                    .text_color(cx.theme().muted_foreground)
                    .child(chevron("work-section-chevron"))
                    .child(meta(kind.label(), cx).id("work-row-text").test_support().font_semibold().flex_1().min_w_0().truncate())
                    .child(meta(count.to_string(), cx).font_features(tabular_numbers()).id("work-section-count").test_support());
                (body, format!("{} ({count})", kind.label()))
            }
            Row::Item { branch, .. } => {
                if let Some(row) = &self.item {
                    if row.blocked {
                        item = item.suffix(|_, cx| {
                            div()
                                .id("work-blocked")
                                .test_support()
                                .aria_label("Blocked agent")
                                .absolute()
                                .top_0()
                                .bottom_0()
                                .left_0()
                                .w(px(2.))
                                .bg(cx.theme().warning)
                        });
                    }
                    let work = &snapshot.items[row.index];
                    let mut title = work.title();
                    if row.blocked {
                        title.push_str(", blocked agent");
                    }
                    if let Some(tree) = &work.worktree {
                        title.push_str(", ");
                        title.push_str(worktree_status(tree));
                    }
                    if !work.servers.is_empty() {
                        title.push_str(", ");
                        title.push_str(SERVER_STATUS);
                    }
                    item = item.pl(px(NAME_X));
                    let draft = work_draft(work, snapshot, desk, ix, cx);
                    (work_item(work, draft, owner.work_review_chip(work), cx), title)
                } else {
                    item = item.pl(px(NAME_X));
                    (h_flex().child(label(branch.clone())), branch.clone())
                }
            }
            Row::ItemPr { repo, pr, .. } => {
                item = item.pl(px(CHILD_X));
                (pr_row(pr, cx).children(owner.pr_review_chip(repo, pr.id)), format!("#{} {} → {}", pr.id, pr.title, pr.target))
            }
            Row::ItemAgent { terminal, .. } => {
                item = item.pl(px(CHILD_X));
                let status = terminal.status.as_deref().unwrap_or("live");
                let name = agent_name(terminal);
                let body = h_flex()
                    .w_full()
                    .gap(px(GAP))
                    .child(label(name.to_owned()).id("work-row-text").test_support().text_color(cx.theme().muted_foreground).tooltip({
                        let help = SharedString::from(format!("{name} · {}", terminal.address));
                        move |window, cx| Tooltip::new(help.clone()).build(window, cx)
                    }))
                    .child(agent_chip(terminal, status.to_owned()))
                    .child(action_button(
                        "work-agent-focus",
                        "Go to agent",
                        Target::Agent { terminal: terminal.clone() },
                        format!("agent.focus:{}", terminal.address),
                        desk,
                    ));
                (body, format!("{name} · {status}"))
            }
            Row::ItemServer { terminal, .. } => {
                item = item.pl(px(CHILD_X));
                let url = terminal.urls().into_iter().next();
                let text = url.unwrap_or(&terminal.address);
                let full = SharedString::from(text.to_owned());
                let body = h_flex()
                    .w_full()
                    .gap(px(GAP))
                    .child(
                        label(full.clone())
                            .id("work-row-text")
                            .test_support()
                            .text_color(cx.theme().muted_foreground)
                            .tooltip(move |window, cx| Tooltip::new(full.clone()).build(window, cx)),
                    )
                    .when_some(url, |body, url| {
                        body.child(action_button("work-server-open", "Open", Target::Server { terminal: terminal.clone() }, format!("open.url:{url}"), desk))
                    });
                (body, text.to_owned())
            }
            Row::Branch { branch, .. } => {
                let name = branch.bare_name();
                item = item.pl(px(if branch.kind == RefKind::Local { REF_X } else { REMOTE_REF_X }));
                let body = h_flex()
                    .w_full()
                    .gap(px(GAP))
                    .child(ref_label(name.to_owned()).id("work-row-text").test_support().role(Role::Label).aria_label(name.to_owned()))
                    .when(branch.is_head, |body| body.child(chip(Tag::primary(), "HEAD")))
                    .children(divergence(branch, cx));
                (body, branch.name.clone())
            }
            Row::Worktree { tree, .. } => {
                item = item.pl(px(REF_X));
                let folder = worktree_folder(tree).into_owned();
                let body = h_flex()
                    .w_full()
                    .gap(px(GAP))
                    .child(div().child(folder.clone()).min_w_0().truncate().text_ellipsis_middle())
                    .child(ref_label(tree.branch.as_deref().unwrap_or("Detached HEAD").to_owned()).text_color(cx.theme().muted_foreground))
                    .when(tree.locked, |body| body.child(chip(Tag::warning().outline(), "locked")))
                    .when(tree.prunable, |body| body.child(chip(Tag::warning().outline(), "prunable")));
                (body, folder)
            }
            Row::Stash { stash, .. } => {
                item = item.pl(px(REF_X));
                let body = h_flex()
                    .w_full()
                    .gap(px(GAP))
                    .child(div().child(stash.name.clone()).text_color(cx.theme().muted_foreground))
                    .child(label(stash.message.clone()));
                (body, format!("{} · {}", stash.name, stash.message))
            }
            Row::Tag { tag, .. } => {
                item = item.pl(px(REF_X));
                (h_flex().w_full().child(ref_label(tag.name.clone())), tag.name.clone())
            }
            Row::Remote { name, url, count, .. } => {
                item = item.pl(px(REF_X));
                let body = h_flex()
                    .w_full()
                    .gap(px(GAP))
                    .child(chevron("work-remote-chevron"))
                    .child(ref_icon(REMOTE_ICON).size(px(CHEVRON)).text_color(cx.theme().muted_foreground))
                    .child(ref_label(name.clone()).id("work-row-text").test_support().when_some(url.clone(), |name, url| {
                        name.tooltip(move |window, cx| Tooltip::new(url.clone()).text_size(ROW_META_FONT).build(window, cx))
                    }))
                    .child(meta(count.to_string(), cx).font_features(tabular_numbers()).id("work-remote-count").test_support());
                (body, format!("{name} ({count})"))
            }
            Row::Problem { message, .. } => {
                item = item.pl(px(NAME_X)).text_size(ROW_META_FONT).text_color(cx.theme().warning);
                (h_flex().w_full().child(label(message.clone())), message.clone())
            }
        };

        let owner = desk.clone();
        let item = item.accessibility_label(accessible_name).child(body).on_click(move |_, window, cx| {
            let _ = owner.update(cx, |this, cx| this.select_work(ix, true, window, cx));
        });
        let item = item.when_some(self.drag(snapshot), |item, onto| {
            let hovered_ref = onto.clone();
            let owner = desk.clone();
            item.on_drag(onto.clone(), |from: &DragRef, _, _, cx| {
                let RefTarget::Branch { name, .. } = &from.reference else { unreachable!("only branch rows source work drags") };
                cx.new(|_| RefPreview(name.clone()))
            })
            .drag_over::<DragRef>(move |style, from, _, cx| drop_highlight(style, from, &hovered_ref, cx))
            .on_drop(move |from: &DragRef, window, cx| {
                if valid_drop(from, &onto) {
                    let target = Target::Drop { repo: onto.repo.clone(), dragged: from.reference.clone(), onto: onto.reference.clone() };
                    let position = window.mouse_position();
                    let _ = owner.update(cx, |this, cx| this.open_menu(target, position, window, cx));
                }
            })
        });
        match target {
            Some(target) => {
                let desk = desk.clone();
                item.context_menu(move |popup, window, cx| HjDesk::build_menu(popup, target.clone(), &desk, window, cx)).into_any_element()
            }
            None => item.into_any_element(),
        }
    }
}

impl HjDesk {
    fn sync_work_branch_index(&mut self) -> (bool, bool) {
        let config = self.session.as_ref().map(|session| &session.config).or(self.cached_config.as_ref());
        let Some(desk) = config.and_then(|config| super::chosen_desk(config, self.desk.as_deref())) else { return (false, false) };
        let (new_snapshot, changed) = self.work.branch_index.sync(&self.snapshot, desk, &self.graph);
        if new_snapshot {
            self.work.repos.clear();
        } else if changed && self.ui.work_visible_only {
            self.invalidate_work_hidden_scope();
        }
        (new_snapshot, changed)
    }

    pub(super) fn desk_work_rows(&mut self) -> Vec<Row> {
        self.sync_work_branch_index();
        self.indexed_work_rows()
    }

    fn indexed_work_rows(&self) -> Vec<Row> {
        let Some((desk, config)) = self.desk().zip(self.presentation_config()) else { return Vec::new() };
        model::rows_with_branches(
            &self.snapshot,
            &self.ui,
            |id| config.repo(id).is_some_and(|repo| repo.in_desk(desk)),
            |repo| Cow::Borrowed(self.work.branch_index.groups(&repo.id, self.ui.work_visible_only)),
        )
    }

    pub(super) fn refresh_work_for_graph(&mut self, cx: &mut Context<Self>) {
        let (new_snapshot, visible_changed) = self.sync_work_branch_index();
        // A new Snapshot invalidates metadata for installed rows in either mode.
        if new_snapshot || (self.ui.work_visible_only && visible_changed) {
            let rows = self.indexed_work_rows();
            self.work.install_rows(rows, &self.ui, &self.snapshot);
            cx.notify();
        }
    }

    fn invalidate_work_hidden_scope(&mut self) {
        for summary in self.work.repos.values_mut() {
            summary.hidden_source.solo = None;
        }
    }

    fn set_work_visible_only(&mut self, enabled: bool, cx: &mut Context<Self>) {
        let Some(desk) = self.desk().map(|desk| desk.name.clone()) else { return };
        self.ui.work_visible_only = enabled;
        self.invalidate_work_hidden_scope();
        if enabled {
            self.work.preferences.all_work_branches.remove(&desk);
        } else {
            self.work.preferences.all_work_branches.insert(desk);
        }
        if let Some(dir) = &self.work.preference_dir {
            let _ = self.work.preference_writes.try_send((dir.clone(), self.work.preferences.clone()));
        }
        let rows = self.desk_work_rows();
        self.work.install_rows(rows, &self.ui, &self.snapshot);
        cx.notify();
    }

    fn work_visible_toggle(&self, disabled: bool, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let enabled = self.ui.work_visible_only;
        let focused = !disabled && self.work.visible_focus.is_focused(window) && window.last_input_was_keyboard();
        let theme = cx.theme();
        let tooltip = if enabled {
            "Showing branches in Graph and checked-out branches. Turn off to include all local and remote branches."
        } else {
            "Showing all local and remote branches. Turn on to limit this list to Graph and checked-out branches."
        };
        Button::new("work-visible-only")
            .accessibility_id("work-visible-only")
            .accessibility_label("Limit Work branches to Graph")
            .role(Role::Button)
            .toggled(enabled)
            .disabled(disabled)
            .track_focus(&self.work.visible_focus)
            .focus_ring(false)
            .small()
            .ghost()
            .p_0()
            .w(gpui_kit::rems(72. / BASE_REM))
            .h(gpui_kit::rems(24. / BASE_REM))
            .flex_none()
            .tooltip(tooltip)
            .on_click(cx.listener(move |desk, _, _, cx| desk.set_work_visible_only(!enabled, cx)))
            .child(
                h_flex()
                    .w_full()
                    .h(HEADER_CONTROL_H)
                    .rounded(theme.radius)
                    .justify_center()
                    .gap_1()
                    .border_1()
                    .border_color(if enabled { theme.secondary } else { theme.border })
                    .when(focused, |body| body.border_2().border_color(theme.ring))
                    .when(enabled, |body| body.bg(theme.secondary))
                    .when(disabled, |body| body.opacity(0.5))
                    .text_size(UI_FONT)
                    .text_color(theme.foreground)
                    .child(
                        h_flex()
                            .w(gpui_kit::rems(12. / BASE_REM))
                            .when(enabled, |slot| slot.child(Icon::new(IconName::Check).size(gpui_kit::rems(12. / BASE_REM)))),
                    )
                    .child("In Graph"),
            )
    }

    fn apply_work_filter(&mut self, value: &str, cx: &mut Context<Self>) {
        if self.ui.work_filter == value {
            return;
        }
        self.ui.work_filter = value.to_owned();
        let rows = self.desk_work_rows();
        self.work.install_rows(rows, &self.ui, &self.snapshot);
        if !self.work.rows.is_empty() {
            self.work.scroll.scroll_to_reveal_item(0);
        }
        cx.notify();
    }

    fn clear_work_filter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.apply_work_filter("", cx);
        self.work.set_filter_input("", window, cx);
        self.work.focus.focus(window, cx);
    }

    pub(super) fn reset_work_query_for_reveal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.ui.work_filter.is_empty() {
            self.ui.work_filter.clear();
            self.work.set_filter_input("", window, cx);
        }
    }

    pub(super) fn render_work(&self, has_body: bool, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let filter_disabled = !self.work.has_repos || self.loading();
        let content = if self.loading() {
            h_flex().size_full().justify_center().gap_2().child(Spinner::new().small()).child("Loading…").into_any_element()
        } else if !self.work.has_repos {
            self.repositories_empty_state("work-connect", "work-connect-repositories", Some(&self.work.focus), cx).into_any_element()
        } else {
            let results = if self.work.rows.is_empty() && self.ui.work_branches_filtered() {
                v_flex()
                    .p_3()
                    .gap_2()
                    .items_start()
                    .child(
                        div().id("work-empty").test_support().role(Role::Label).aria_label("No branches match").text_size(UI_FONT).child("No branches match"),
                    )
                    .child(
                        Button::new("work-clear-filter")
                            .accessibility_id("work-clear-filter")
                            .small()
                            .outline()
                            .desk_label("Clear filter")
                            .on_click(cx.listener(|desk, _, window, cx| desk.clear_work_filter(window, cx))),
                    )
                    .into_any_element()
            } else if !self.ui.filter.trim().is_empty() && self.work.rows.is_empty() {
                self.filter_empty_state("work-empty", "work-clear-filter", "No work matches", cx).into_any_element()
            } else {
                let desk = cx.entity().downgrade();
                let list = list(self.work.scroll.clone(), move |ix, _, cx| {
                    let Some(entity) = desk.upgrade() else {
                        return div().into_any_element();
                    };
                    let owner = entity.read(cx);
                    owner.work.rows[ix].render(ix, owner, &desk, cx)
                })
                .size_full();
                div().relative().size_full().child(list).child(Scrollbar::vertical(&self.work.scroll)).into_any_element()
            };
            div()
                .id("work-list")
                .accessibility_id("work-list")
                .test_support()
                .role(Role::List)
                .aria_label("Work items and refs")
                .key_context("DeskWork")
                .track_focus(&self.work.focus)
                .on_action(cx.listener(|this, _: &Previous, window, cx| this.move_work(Move::Previous, window, cx)))
                .on_action(cx.listener(|this, _: &Next, window, cx| this.move_work(Move::Next, window, cx)))
                .on_action(cx.listener(|this, _: &First, window, cx| this.move_work(Move::First, window, cx)))
                .on_action(cx.listener(|this, _: &Last, window, cx| this.move_work(Move::Last, window, cx)))
                .on_action(cx.listener(|this, _: &PreviousRepo, window, cx| this.move_work(Move::PreviousRepo, window, cx)))
                .on_action(cx.listener(|this, _: &NextRepo, window, cx| this.move_work(Move::NextRepo, window, cx)))
                .on_action(cx.listener(|this, _: &Fold, window, cx| this.fold_selected_work(true, window, cx)))
                .on_action(cx.listener(|this, _: &Unfold, window, cx| this.fold_selected_work(false, window, cx)))
                .on_action(cx.listener(|this, _: &Open, window, cx| this.open_selected_work_menu(window, cx)))
                .size_full()
                .min_h_0()
                .child(results)
                .into_any_element()
        };
        v_flex()
            .id("work-pane")
            .accessibility_id("work-pane")
            .test_support()
            .role(Role::Group)
            .aria_label("Work pane")
            .size_full()
            .min_w_0()
            .min_h_0()
            .child(
                div()
                    .id("work-header")
                    .test_support()
                    .h(SECTION_HEADER_H)
                    .flex_none()
                    .px_3()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .when(has_body, |header| header.border_b_1().border_color(cx.theme().border))
                    .child(div().flex_1().font_semibold().text_size(UI_FONT).child("Work"))
                    .child(self.work_visible_toggle(filter_disabled, window, cx))
                    .child(
                        div()
                            .key_context("WorkBranchFilter")
                            .on_action(cx.listener(|desk, _: &EscapeFilter, window, cx| desk.clear_work_filter(window, cx)))
                            .relative()
                            .min_w_0()
                            .w(gpui_kit::rems(152. / BASE_REM))
                            .child(
                                Input::new(&self.work.filter)
                                    .id("work-filter")
                                    .accessibility_id("work-filter")
                                    .aria_label("Filter Work branches")
                                    .xsmall()
                                    .h(HEADER_CONTROL_H)
                                    .text_size(UI_FONT)
                                    .cleanable(true)
                                    .disabled(filter_disabled)
                                    .prefix(Icon::new(IconName::Search).size(window.rem_size() * (12. / BASE_REM)).text_color(cx.theme().muted_foreground))
                                    .focus_bordered(false)
                                    .w_full(),
                            )
                            .when(!filter_disabled && self.work.filter.read(cx).focus_handle(cx).is_focused(window), |frame| {
                                // The input owns editing and the clear button; this stroke takes no space or hits.
                                frame.child(div().absolute().inset_0().rounded(cx.theme().radius).border_2().border_color(cx.theme().ring))
                            }),
                    ),
            )
            .child(div().flex_1().min_h_0().text_color(cx.theme().muted_foreground).child(content))
            .into_any_element()
    }

    fn select_work(&mut self, ix: usize, clicked: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(row) = self.work.rows.get(ix) else {
            return;
        };
        let key = row.key.clone();
        if key.is_none() && row.collapse.is_none() {
            return;
        }
        let collapse = row.collapse.clone().filter(|_| clicked);
        let folded = row.folded;
        self.work.focus.focus(window, cx);
        if clicked && key.is_none() {
            if let Some(collapse) = collapse {
                self.set_work_fold(collapse, !folded, window, cx);
            }
            return;
        }
        self.work.selected = Some(ix);
        self.work.selected_section = key.is_none().then(|| row.id.clone());
        if key != self.ui.selected {
            self.ui.selected = key;
            self.rebuild_toolbar();
            self.reload_detail(window, cx);
        }
        if let Some(collapse) = collapse {
            self.set_work_fold(collapse, !folded, window, cx);
        }
        cx.notify();
    }

    fn move_work(&mut self, movement: Move, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(movement, Move::PreviousRepo | Move::NextRepo) && !self.desk().is_some_and(|desk| desk.repos.len() >= 2) {
            return;
        }
        if let Some(ix) = self.work.destination(movement) {
            self.select_work(ix, false, window, cx);
            self.work.scroll_to_selected();
        }
    }

    fn set_work_fold(&mut self, collapse: Collapse, folded: bool, window: &mut Window, cx: &mut Context<Self>) {
        if apply_fold(&mut self.ui, collapse, folded) {
            self.rebuild(window, cx);
        }
    }

    fn fold_work_siblings(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(clicked) = self.work.rows.get(ix).filter(|row| row.collapse.is_some()) else { return };
        let folded = !clicked.folded;
        let siblings = match &clicked.row {
            Row::Repo { .. } => self.desk().into_iter().flat_map(|desk| &desk.repos).cloned().map(Collapse::Repo).collect::<Vec<_>>(),
            row => self
                .work
                .rows
                .iter()
                .filter_map(|entry| match (row, &entry.row) {
                    (Row::Section { repo, .. }, Row::Section { repo: other, .. }) | (Row::Remote { repo, .. }, Row::Remote { repo: other, .. })
                        if repo == other =>
                    {
                        entry.collapse.clone()
                    }
                    _ => None,
                })
                .collect(),
        };
        self.work.focus.focus(window, cx);
        for sibling in siblings {
            apply_fold(&mut self.ui, sibling, folded);
        }
        self.rebuild(window, cx);
    }

    fn fold_selected_work(&mut self, folded: bool, window: &mut Window, cx: &mut Context<Self>) {
        let collapse = self.work.selected.and_then(|ix| self.work.rows.get(ix)).and_then(|row| row.collapse.clone());
        if let Some(collapse) = collapse {
            self.set_work_fold(collapse, folded, window, cx);
        }
    }

    fn open_selected_work_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((ix, target)) = self.work.selected.zip(self.work.selected_entry().and_then(|row| row.target(&self.snapshot))) else {
            return;
        };
        let position = {
            let bounds = self.work.scroll.viewport_bounds();
            let y = self.work.scroll.bounds_for_item(ix).map_or(bounds.top(), |item| item.top());
            point(bounds.left(), y.clamp(bounds.top(), bounds.bottom()))
        };
        self.open_menu(target, position, window, cx);
    }
}

#[cfg(test)]
mod visibility_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::demo::{MAIL, PAGING, PAY, SHOP};
    use crate::model::SectionKind;
    use gpui_kit::{TestAppContext, test::TestWindowExt as _};
    use hj_desk_core::git::RefKind;
    use hj_desk_core::{
        config::{Config, Desk},
        forge::MergeStrategy,
    };
    use std::{cell::Cell, time::Duration};

    thread_local! {
        pub(super) static SOLO_REF_PASSES: Cell<usize> = const { Cell::new(0) };
    }

    fn work_frame<R>(cx: &mut TestAppContext, handle: gpui_kit::AnyWindowHandle, f: impl FnOnce(&mut Window, &mut App) -> R) -> R {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            f(window, cx)
        })
        .unwrap()
    }

    #[gpui_kit::test]
    fn work_branch_filter_composes_without_filtering_tickets_or_pull_requests(cx: &mut TestAppContext) {
        let (handle, desk) = crate::tests::open_demo(cx);
        crate::tests::wait_for_first_snapshot(cx, &desk);
        let mail = SharedString::from(format!("work-item-shop-{MAIL}"));
        let paging = SharedString::from(format!("work-item-shop-{PAGING}"));
        work_frame(cx, handle, |window, cx| {
            assert_eq!(window.find("work-header").bounds().size.height, px(32.));
            assert_eq!(window.find("work-filter").bounds().size.height, px(20.));
            window.find(mail.clone());
            window.find("tickets-row-ABC-134");
            window.find("pr-shop-7");
            window.click("work-filter", cx);
            window.input("ABC-140 PAGING", cx);
        });
        work_frame(cx, handle, |window, cx| {
            window.find(paging.clone());
            assert!(window.try_find(mail.clone()).is_none());
            window.find("tickets-row-ABC-134");
            window.find("pr-shop-7");
            assert_eq!(window.find("desk-filter").value(), Some(""));

            window.click("desk-filter", cx);
            window.input("ABC-136", cx);
        });
        work_frame(cx, handle, |window, cx| {
            assert_eq!(window.find("work-empty").label(), Some("No branches match"));
            window.click("work-clear-filter", cx);
        });
        work_frame(cx, handle, |window, cx| {
            assert_eq!(window.find("work-filter").value(), Some(""));
            assert_eq!(window.find("desk-filter").value(), Some("ABC-136"));
            window.find(mail.clone());
            assert!(window.try_find(paging.clone()).is_none());

            window.click("work-filter", cx);
            window.input("demo-agent", cx);
        });
        work_frame(cx, handle, |window, cx| {
            assert_eq!(window.find("work-empty").label(), Some("No branches match"), "a terminal address is not a branch name");
            window.press("escape", cx);
        });
        work_frame(cx, handle, |window, _| {
            assert_eq!(window.find("work-filter").value(), Some(""));
            assert_eq!(window.find("work-list").focused(), Some(true));
            window.find(mail);
            assert_eq!(window.find("desk-filter").value(), Some("ABC-136"));
        });
    }

    #[gpui_kit::test]
    fn work_branch_filter_clear_keeps_ticket_only_global_search(cx: &mut TestAppContext) {
        let (handle, desk) = crate::tests::open_demo(cx);
        crate::tests::wait_for_first_snapshot(cx, &desk);
        let global_query = "Product list paging skips a row";
        work_frame(cx, handle, |window, cx| {
            window.click("desk-filter", cx);
            window.input(global_query, cx);
            window.click("work-filter", cx);
            window.input("paging", cx);
        });
        work_frame(cx, handle, |window, cx| {
            assert_eq!(window.find("work-empty").label(), Some("No branches match"));
            window.find("tickets-row-ABC-140");
            assert!(window.try_find("tickets-row-ABC-134").is_none());
            assert!(window.try_find("pr-shop-7").is_none());
            window.click("work-clear-filter", cx);
        });
        work_frame(cx, handle, |window, _| {
            assert_eq!(window.find("work-filter").value(), Some(""));
            assert_eq!(window.find("desk-filter").value(), Some(global_query));
            assert_eq!(window.find("work-empty").label(), Some(format!("No work matches “{global_query}”").as_str()));
            window.find("tickets-row-ABC-140");
            assert!(window.try_find("tickets-row-ABC-134").is_none());
            assert!(window.try_find("pr-shop-7").is_none());
        });
    }

    #[gpui_kit::test]
    fn work_branch_filter_restores_each_desks_input_and_rows(cx: &mut TestAppContext) {
        let (handle, desk) = crate::tests::open_demo_with_refs_visible(cx);
        crate::tests::wait_for_first_snapshot(cx, &desk);
        let paging = SharedString::from(format!("work-item-shop-{PAGING}"));
        let mail = SharedString::from(format!("work-item-shop-{MAIL}"));
        let card_brand = "work-item-pay-feature/PAY-22-card-brand";
        let pay_main = "work-local-pay-main";
        let switch = |window: &mut Window, cx: &mut App, name| {
            let mut tabs = window.within("desk-tabs");
            let id = crate::tests::find_desk_tab(&tabs, name).path().last().unwrap().clone();
            tabs.click(id, cx);
        };
        work_frame(cx, handle, |window, cx| {
            window.click("work-filter", cx);
            window.input("paging", cx);
        });
        work_frame(cx, handle, |window, cx| {
            assert_eq!(window.find("work-filter").value(), Some("paging"));
            window.find(paging.clone());
            assert!(window.try_find(mail.clone()).is_none());
            switch(window, cx, PAY);
        });
        work_frame(cx, handle, |window, cx| {
            assert_eq!(window.find("work-filter").value(), Some(""));
            window.find(card_brand);
            window.find(pay_main);
            window.click("work-filter", cx);
            window.input("card-brand", cx);
        });
        work_frame(cx, handle, |window, cx| {
            assert_eq!(window.find("work-filter").value(), Some("card-brand"));
            window.find(card_brand);
            assert!(window.try_find(pay_main).is_none());
            switch(window, cx, SHOP);
        });
        work_frame(cx, handle, |window, cx| {
            assert_eq!(window.find("work-filter").value(), Some("paging"));
            window.find(paging);
            assert!(window.try_find(mail).is_none());
            switch(window, cx, PAY);
        });
        work_frame(cx, handle, |window, _| {
            assert_eq!(window.find("work-filter").value(), Some("card-brand"));
            window.find(card_brand);
            assert!(window.try_find(pay_main).is_none());
        });
    }

    #[gpui_kit::test]
    fn work_branch_filter_temporarily_opens_matching_refs_and_hides_other_repositories(cx: &mut TestAppContext) {
        let (handle, desk) = crate::tests::open_demo(cx);
        crate::tests::wait_for_first_snapshot(cx, &desk);
        work_frame(cx, handle, |window, cx| {
            desk.update(cx, |desk, cx| {
                Arc::make_mut(&mut desk.session.as_mut().unwrap().config).desk_mut(SHOP).unwrap().repos.push("pay".into());
                let env = Arc::make_mut(&mut desk.snapshot).envs.iter_mut().find(|env| env.id == "shop").unwrap();
                env.worktrees.push(Worktree {
                    path: "/tmp/s144-quiet-checkout".into(),
                    sha: "1".repeat(40),
                    branch: Some("archive/quiet".into()),
                    is_main: false,
                    locked: false,
                    prunable: false,
                });
                desk.ui.collapsed_repos.insert("shop".into());
                desk.ui.collapsed.insert(SectionKind::Remote.key("shop"));
                desk.ui.collapsed.insert(SectionKind::Worktrees.key("shop"));
                desk.set_work_visible_only(false, cx);
                desk.rebuild(window, cx);
            });
            window.render_frame(cx);
            window.find("work-repo-pay-pay");
            assert!(window.try_find("work-remote-branch-shop-origin/dev").is_none());
            window.click("work-filter", cx);
            window.input("ORIGIN/DEV", cx);
        });
        work_frame(cx, handle, |window, cx| {
            window.find("work-repo-shop-shop");
            window.find("work-remote-branch-shop-origin/dev");
            assert!(window.try_find("work-repo-pay-pay").is_none());
            window.press("cmd-a", cx);
            window.input("quiet-CHECKOUT", cx);
        });
        work_frame(cx, handle, |window, cx| {
            window.find("work-worktree-shop-/tmp/s144-quiet-checkout");
            window.press("escape", cx);
        });
        work_frame(cx, handle, |window, cx| {
            window.find("work-repo-pay-pay");
            assert!(window.try_find("work-worktree-shop-/tmp/s144-quiet-checkout").is_none());
            let ui = &desk.read(cx).ui;
            assert!(ui.collapsed_repos.contains("shop"));
            assert!(ui.collapsed.contains(&SectionKind::Remote.key("shop")));
            assert!(ui.collapsed.contains(&SectionKind::Worktrees.key("shop")));
            assert!(!ui.remote_expanded("shop", "origin"));
        });
    }

    #[gpui_kit::test]
    fn work_branch_filter_reads_10k_local_refs_without_git_or_rebuilding_the_solo_index(cx: &mut TestAppContext) {
        let (handle, desk) = crate::tests::open_demo_with_refs_visible(cx);
        crate::tests::wait_for_first_snapshot(cx, &desk);
        work_frame(cx, handle, |_, _| {});
        cx.run_until_parked();
        let (runner, before, ticket_storage) = work_frame(cx, handle, |window, cx| {
            desk.update(cx, |desk, cx| {
                let repo = Arc::make_mut(&mut desk.snapshot).repos.iter_mut().find(|repo| repo.id == "shop").unwrap();
                let template = repo.branches.iter().find(|branch| branch.kind == RefKind::Local).unwrap().clone();
                repo.branches.extend((0..10_000).map(|i| Branch { name: format!("s144-load-{i:04}"), ..template.clone() }));
                // Exercise searching all local refs, including ones not in Graph.
                desk.set_work_visible_only(false, cx);
                desk.rebuild(window, cx);
            });
            let runner = desk.read(cx).session.as_ref().unwrap().backend.demo_runner.as_ref().unwrap().clone();
            let before = runner.commands().len();
            let ticket_storage = desk.read(cx).tickets.row_storage();
            window.render_frame(cx);
            window.click("work-filter", cx);
            window.input("S144 9999", cx);
            (runner, before, ticket_storage)
        });
        let (hidden, count) = work_frame(cx, handle, |window, cx| {
            window.find("work-local-shop-s144-load-9999");
            assert!(window.try_find("work-local-shop-s144-load-0000").is_none());
            assert_eq!(desk.read(cx).tickets.row_storage(), ticket_storage);
            window.press("escape", cx);
            desk.update(cx, |desk, cx| {
                desk.ui.apply("shop", ViewOp::Solo(MAIL.to_owned()));
                desk.rebuild(window, cx);
            });
            let count = SOLO_REF_PASSES.get();
            let hidden = desk.read(cx).work.repos["shop"].hidden.clone().unwrap();
            assert!(hidden.iter().any(|rev| rev == "s144-load-9999"));
            window.render_frame(cx);
            window.click("work-filter", cx);
            window.input("s144-load-9999", cx);
            (hidden, count)
        });
        work_frame(cx, handle, |window, cx| {
            assert_eq!(window.find("work-empty").label(), Some("No branches match"));
            window.press("escape", cx);
        });
        work_frame(cx, handle, |_, cx| {
            assert!(Arc::ptr_eq(&hidden, desk.read(cx).work.repos["shop"].hidden.as_ref().unwrap()));
            assert_eq!(SOLO_REF_PASSES.get(), count, "typing and clearing retain the same Solo ref index");
        });
        cx.run_until_parked();
        assert!(runner.commands()[before..].iter().all(|command| command.program != "git"));
    }

    #[gpui_kit::test]
    fn desk_work_rows_restore_the_selection_and_toolbar(cx: &mut TestAppContext) {
        let (handle, desk) = crate::tests::open_demo(cx);
        crate::tests::wait_for_first_snapshot(cx, &desk);
        let shop = SharedString::from(format!("work-item-shop-{PAGING}"));
        let pay = "work-item-pay-feature/PAY-22-card-brand";
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            window.find("work-repo-shop-shop");
            assert!(window.try_find("work-repo-pay-pay").is_none());
            window.click(shop.clone(), cx);
            desk.update(cx, |desk, cx| desk.switch_desk(PAY, window, cx));
            window.render_frame(cx);
            window.find("work-repo-pay-pay");
            assert!(window.try_find("work-repo-shop-shop").is_none());
            assert_eq!(desk.read(cx).toolbar.as_ref().unwrap().0, "pay");
            window.click(pay, cx);
            window.render_frame(cx);
            assert_eq!(window.find(pay).selected(), Some(true));
            desk.update(cx, |desk, cx| desk.switch_desk(SHOP, window, cx));
            window.render_frame(cx);
            assert_eq!(window.find(shop).selected(), Some(true));
            assert_eq!(desk.read(cx).toolbar.as_ref().unwrap().0, "shop");
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn desk_without_repositories_offers_to_connect_them(cx: &mut TestAppContext) {
        let (handle, desk) = crate::tests::open_demo(cx);
        crate::tests::wait_for_first_snapshot(cx, &desk);
        let path = cx.read(|cx| desk.read(cx).config_path.clone().unwrap());
        let mut config = Config::load(&path).unwrap();
        config.desks.push(Desk { name: "Empty desk".into(), trackers: config.desk(SHOP).unwrap().trackers.clone(), ..Desk::default() });
        config.save(&path).unwrap();
        cx.update_window(handle, |_, window, cx| desk.update(cx, |desk, cx| desk.refresh(crate::model::RefreshKind::Reload, window, cx))).unwrap();
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| {
            desk.update(cx, |desk, cx| desk.switch_desk("Empty desk", window, cx));
            window.render_frame(cx);
            assert_eq!(window.find("work-connect").label(), Some("No repository in Empty desk"));
            assert_eq!(window.find("graph-connect-message").label(), Some("No repository in Empty desk"));
            for (message, button) in [("work-connect", "work-connect-repositories"), ("graph-connect-message", "graph-connect")] {
                let top = window.find(message).bounds();
                let action = window.find(button).bounds();
                assert_eq!(top.left(), action.left());
                assert!(top.bottom() < action.top());
            }
            assert_eq!(window.find("work-connect-repositories").label(), Some("Connect repositories"));
            assert!(window.try_find("work-list").is_none());
            assert!(desk.read(cx).toolbar.is_none());
            window.click("work-connect-repositories", cx);
            window.render_frame(cx);
            assert_eq!(window.find("settings-desk").value(), Some("Empty desk"));
            assert_eq!(window.find("settings-nav-connections").selected(), Some(true));
            assert_eq!(window.find("settings-connections-repos").focused(), Some(true));
            window.press("escape", cx);
            window.render_frame(cx);
            window.click("graph-connect", cx);
            window.render_frame(cx);
            assert_eq!(window.find("settings-connections-repos").focused(), Some(true));
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn inbox_go_to_agent_switches_to_the_first_tab_that_shows_its_repo(cx: &mut TestAppContext) {
        let (handle, desk) = crate::tests::open_demo(cx);
        crate::tests::wait_for_first_snapshot(cx, &desk);
        cx.update_window(handle, |_, window, cx| {
            desk.update(cx, |desk, cx| desk.switch_desk(PAY, window, cx));
            window.render_frame(cx);
            assert_eq!(desk.read(cx).desk().unwrap().name, PAY);
            window.press("cmd-j", cx);
            window.render_frame(cx);
            assert_eq!(desk.read(cx).desk().unwrap().name, PAY);
            window.click(format!("inbox-card-shop-{MAIL}-go"), cx);
            window.render_frame(cx);
            assert_eq!(desk.read(cx).desk().unwrap().name, SHOP);
            assert_eq!(desk.read(cx).menus.last_request.as_ref().unwrap().id, "agent.focus:demo-agent");
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn repaint_and_ticket_navigation_reuse_rows_with_10k_solo_refs(cx: &mut TestAppContext) {
        let (handle, desk) = crate::tests::open_demo(cx);
        crate::tests::wait_for_first_snapshot(cx, &desk);
        cx.update_window(handle, |_, window, cx| {
            let before = SOLO_REF_PASSES.get();
            desk.update(cx, |desk, cx| {
                let snapshot = Arc::make_mut(&mut desk.snapshot);
                let data = snapshot.repos.iter_mut().find(|repo| repo.id == "shop").unwrap();
                let template = data.tags[0].clone();
                data.tags.extend((0..10_000).map(|ix| hj_desk_core::git::Tag { name: format!("solo-test-{ix:04}"), ..template.clone() }));
                desk.ui.apply("shop", ViewOp::Solo(MAIL.to_owned()));
                desk.rebuild(window, cx);
            });
            let refs = desk.read(cx).work.repos["shop"].hidden.clone().unwrap();
            assert!(refs.iter().any(|rev| rev == "solo-test-9999"));
            let label = format!("{} hidden", refs.len());
            assert_eq!(SOLO_REF_PASSES.get(), before + 1);
            for _ in 0..5 {
                desk.update(cx, |_, cx| cx.notify());
                window.render_frame(cx);
                assert_eq!(window.find("work-hidden-shop").label(), Some(label.as_str()));
                let mail = SharedString::from(format!("work-item-shop-{MAIL}"));
                assert_eq!(window.within(mail).find("work-srv-indicator").label(), Some(SERVER_STATUS));
                assert!(Arc::ptr_eq(desk.read(cx).work.repos["shop"].hidden.as_ref().unwrap(), &refs));
            }
            assert_eq!(SOLO_REF_PASSES.get(), before + 1, "painting must not enumerate the solo refs again");

            window.click(SharedString::from(format!("work-item-shop-{MAIL}")), cx);
            assert!(desk.read(cx).work.selected_row().is_some());
            let work_rows = desk.read(cx).work.rows.as_ptr();
            let ticket_rows = desk.read(cx).tickets.row_storage();
            let assert_selection = |key, cx: &App| {
                let state = desk.read(cx);
                assert!(matches!(&state.ui.selected, Some(Selection::TicketRow { key: selected, .. }) if selected.as_str() == key));
                assert!(state.work.selected_row().is_none(), "ticket selection clears the work highlight");
                assert_eq!(state.work.rows.as_ptr(), work_rows, "work rows must not be replaced");
                assert_eq!(state.tickets.row_storage(), ticket_rows, "ticket rows must not be regrouped");
                assert_eq!(SOLO_REF_PASSES.get(), before + 1, "selecting a ticket must not enumerate the solo refs again");
            };
            window.click("tickets-row-ABC-134", cx);
            assert_selection("ABC-134", cx);
            for _ in 0..5 {
                window.press("down", cx);
                assert_selection("ABC-135", cx);
                window.press("up", cx);
                assert_selection("ABC-134", cx);
            }
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn shell_filters_collapses_and_keeps_selection_across_refresh(cx: &mut TestAppContext) {
        let (handle, desk) = crate::tests::open_demo(cx);
        crate::tests::wait_for_first_snapshot(cx, &desk);
        let mail = SharedString::from(format!("work-item-shop-{MAIL}"));
        let paging = SharedString::from(format!("work-item-shop-{PAGING}"));
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            for id in ["desk-root", "tickets-pane", "work-pane", "detail-pane", "desk-filter", "desk-refresh", "desk-status"] {
                window.find(id);
            }
            window.find(mail.clone());
            window.press("cmd-f", cx);
            window.input("ABC-140 paging", cx);
        })
        .unwrap();
        cx.update_window(handle, |_, window, cx| {
            assert_eq!(desk.read(cx).ui.filter, "ABC-140 paging");
            window.render_frame(cx);
            assert!(window.try_find(mail).is_none());
            window.click(paging, cx);
            window.find(SharedString::from(format!("work-local-shop-{PAGING}")));
            window.click("work-section-shop-Local", cx);
        })
        .unwrap();
        let before = cx
            .update_window(handle, |_, window, cx| {
                window.render_frame(cx);
                assert!(desk.read(cx).ui.collapsed.contains(&SectionKind::Local.key("shop")));
                assert!(window.try_find(SharedString::from(format!("work-local-shop-{PAGING}"))).is_none());
                let desk = desk.read(cx);
                let before = desk.snapshot.clone();
                assert!(before.item("shop", PAGING).unwrap().prs.iter().any(|pr| pr.id == 7 && pr.state == PrState::Open));
                desk.session.as_ref().unwrap().backend.forges["shop"].merge(7, MergeStrategy::Squash).unwrap();
                window.press("cmd-r", cx);
                before
            })
            .unwrap();
        cx.run_until_parked();
        cx.read(|cx| {
            let desk = desk.read(cx);
            assert!(!Arc::ptr_eq(&before, &desk.snapshot));
            assert!(matches!(desk.work.selected_row(), Some(Row::Item { repo, branch }) if repo == "shop" && branch == PAGING));
            assert!(desk.snapshot.item("shop", PAGING).unwrap().prs.iter().any(|pr| pr.id == 7 && pr.state == PrState::Merged));
        });
    }

    #[gpui_kit::test]
    fn settings_cli_view_edit_updates_tabs_without_reloading_work(cx: &mut TestAppContext) {
        let (_, desk) = crate::tests::open_demo(cx);
        crate::tests::wait_for_first_snapshot(cx, &desk);
        let (path, backend) = cx.read(|cx| {
            let desk = desk.read(cx);
            (desk.config_path.clone().unwrap(), desk.session.as_ref().unwrap().backend.clone())
        });
        let args = ["view", "add", "--desk", SHOP, "--name", "New view", "--query", ""].map(str::to_owned);
        hj_desk_core::cli::run(&args, &path).unwrap();
        cx.executor().advance_clock(Duration::from_secs(1));
        cx.run_until_parked();
        cx.read(|cx| {
            let desk = desk.read(cx);
            assert_eq!(desk.config_revision, 1);
            let session = desk.session.as_ref().unwrap();
            assert!(Arc::ptr_eq(&session.backend, &backend));
            assert!(session.config.desk(SHOP).unwrap().views.iter().any(|view| view.id == "new-view"));
            assert_eq!(session.backend.config_path, path);
            assert!(desk.snapshot.item("shop", PAGING).unwrap().prs.iter().any(|pr| pr.id == 7));
        });
    }

    #[gpui_kit::test]
    fn mail_work_item_shows_a_draft_chip_with_its_count(cx: &mut TestAppContext) {
        let (handle, desk) = crate::tests::open_demo(cx);
        crate::tests::wait_for_first_snapshot(cx, &desk);
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            // The demo has the staged mail.ts plus the two unstaged README lines.
            assert_eq!(window.find(format!("work-draft-shop-{MAIL}")).label(), Some("2 files +3 −0"));
            assert!(window.try_find(format!("work-draft-shop-{PAGING}")).is_none());
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn draft_chip_does_not_move_the_other_chips(cx: &mut TestAppContext) {
        let (handle, desk) = crate::tests::open_demo(cx);
        crate::tests::wait_for_first_snapshot(cx, &desk);
        cx.update_window(handle, |_, window, cx| {
            desk.update(cx, |desk, cx| {
                let snapshot = Arc::make_mut(&mut desk.snapshot);
                let item = snapshot.items.iter_mut().find(|item| item.repo == "shop" && item.branch == MAIL).unwrap();
                item.tickets.push(hj_desk_core::ticket::TicketKey::parse("ABC-499").unwrap());
                desk.rebuild(window, cx);
            });
            window.render_frame(cx);
            let before = window.find("work-key-ABC-499").bounds();
            assert!(window.try_find(format!("work-draft-shop-{MAIL}")).is_some());
            desk.update(cx, |desk, cx| {
                let snapshot = Arc::make_mut(&mut desk.snapshot);
                snapshot.repos.iter_mut().find(|repo| repo.id == "shop").unwrap().drafts.clear();
                cx.notify();
            });
            window.render_frame(cx);
            assert!(window.try_find(format!("work-draft-shop-{MAIL}")).is_none());
            assert_eq!(window.find("work-key-ABC-499").bounds(), before);
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn spacing_work_item_reserves_128_at_352_and_does_not_repeat_links(cx: &mut TestAppContext) {
        use hj_desk_core::ticket::TicketKey;
        const MULTI: &str = "feature/ABC-136,ABC-140-password-reset-mail";
        let (handle, desk) = crate::tests::open_demo(cx);
        crate::tests::wait_for_first_snapshot(cx, &desk);
        cx.update_window(handle, |_, window, cx| {
            desk.update(cx, |desk, cx| {
                // Put the demo PR and agent/server on one branch so the
                // parent-row check exercises all three kinds of sub-row.
                let pr = desk.snapshot.item("shop", PAGING).unwrap().prs[0].clone();
                let snapshot = Arc::make_mut(&mut desk.snapshot);
                let item = snapshot.items.iter_mut().find(|item| item.repo == "shop" && item.branch == MAIL).unwrap();
                item.branch = MULTI.into();
                item.local.as_mut().unwrap().name = MULTI.into();
                item.tickets = TicketKey::find_all("ABC-136,ABC-140,ABC-499,ABC-500");
                item.prs.push(PullRequest { id: 17, source: MULTI.into(), ..pr });
                desk.rebuild(window, cx);
            });
            window.render_frame(cx);
            let pane = window.find("work-pane").bounds();
            assert!((pane.size.width - px(352.)).abs() <= px(1.), "Work pane: {pane:?}");
            let row_id = format!("work-item-shop-{MULTI}");
            let parent = window.find(row_id.clone()).bounds();
            assert_eq!(parent.size.height, px(24.));
            let row = window.within(row_id);
            let name = row.find("work-item-name");
            assert_eq!(name.label(), Some(MULTI));
            assert_eq!(name.bounds().left() - pane.left(), px(NAME_X));
            assert!(name.bounds().size.width >= px(128.), "branch name: {:?}", name.bounds());
            for id in ["work-key-ABC-136", "work-key-ABC-140", "work-key-ABC-500", "work-pr-chip", "work-agent-chip-demo-agent", "work-server-url"] {
                assert!(row.try_find(id).is_none(), "{id} should not appear on the item row");
            }
            let key = row.find("work-key-ABC-499");
            assert_eq!(key.label(), Some("ABC-499"));
            assert!(key.bounds().bottom() <= parent.bottom(), "the external key should fit");
            assert!(row.find("work-more-keys").bounds().bottom() <= parent.bottom());
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn spacing_work_agent_server_and_pr_use_the_twelve_pixel_child_indent(cx: &mut TestAppContext) {
        let (handle, desk) = crate::tests::open_demo(cx);
        crate::tests::wait_for_first_snapshot(cx, &desk);
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            let pane = window.find("work-pane").bounds();
            for id in ["work-agent-shop-demo-agent", "work-server-shop-demo-server", "work-item-pr-shop-7"] {
                assert_eq!(window.find(id).bounds().size.height, px(21.));
                let text = window.within(id).find("work-row-text").bounds();
                assert!((text.left() - pane.left() - px(36.)).abs() <= px(1.), "{id}: {text:?}");
            }
            let counts = window.within("work-item-pr-shop-7").find("work-pr-counts");
            assert_eq!(counts.label(), Some("1 approval, 0 comments"));
            assert!(counts.bounds().size.width < px(64.));
            assert!(counts.bounds().right() <= pane.right() - px(SCROLLBAR_GUTTER));
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn s135_work_pr_keeps_its_target_and_counts_at_default_width(cx: &mut TestAppContext) {
        let (handle, desk) = crate::tests::open_demo(cx);
        crate::tests::wait_for_first_snapshot(cx, &desk);
        cx.simulate_window_resize(handle, gpui_kit::size(px(1440.), px(900.)));
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            let pane = window.find("work-pane").bounds();
            assert_eq!(pane.size.width, px(352.));
            let row = window.within("work-item-pr-shop-7");
            let id = row.find("work-pr-number");
            let title = row.find("work-pr-title").bounds();
            let target = row.find("work-pr-target");
            let counts = row.find("work-pr-counts");
            assert_eq!(id.label(), Some("#7"));
            assert_eq!(target.label(), Some("→ dev"));
            assert_eq!(counts.label(), Some("1 approval, 0 comments"));
            assert!(id.bounds().right() < title.left() && title.size.width > px(100.));
            assert!(title.right() < target.bounds().left() && target.bounds().right() <= counts.bounds().left());
            assert!(counts.bounds().right() <= pane.right() - px(SCROLLBAR_GUTTER));
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn s135_work_pr_long_target_keeps_its_title_and_count_rail_inside_the_gutter(cx: &mut TestAppContext) {
        let (handle, desk) = crate::tests::open_demo(cx);
        crate::tests::wait_for_first_snapshot(cx, &desk);
        cx.simulate_window_resize(handle, gpui_kit::size(px(1440.), px(900.)));
        let target = format!("release/{}-2027.04", "candidate".repeat(14));
        cx.update_window(handle, |_, window, cx| {
            desk.update(cx, |desk, cx| {
                let snapshot = Arc::make_mut(&mut desk.snapshot);
                let item = snapshot.items.iter_mut().find(|item| item.repo == "shop" && item.branch == PAGING).unwrap();
                let pr = item.prs.iter_mut().find(|pr| pr.id == 7).unwrap();
                pr.target = target.clone();
                pr.comments = 12;
                pr.build = Some(BuildState::Passed);
                desk.rebuild(window, cx);
            });
            window.render_frame(cx);
            let pane = window.find("work-pane").bounds();
            assert_eq!(pane.size.width, px(352.));
            let row = window.within("work-item-pr-shop-7");
            let number = row.find("work-pr-number").bounds();
            let title = row.find("work-pr-title").bounds();
            let target_cell = row.find("work-pr-target");
            let counts = row.find("work-pr-counts");
            assert_eq!(target_cell.label(), Some(format!("→ {target}").as_str()));
            assert_eq!(counts.label(), Some("1 approval, 12 comments"));
            assert!(counts.bounds().right() <= pane.right() - px(SCROLLBAR_GUTTER), "PR counts escaped the scroll gutter");
            assert_eq!(target_cell.bounds().size.width, px(72.));
            assert!(number.right() < title.left() && title.size.width >= px(56.), "PR number and title need separate readable cells: {number:?} {title:?}");
            assert!(title.right() < target_cell.bounds().left() && target_cell.bounds().right() < counts.bounds().left());
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn spacing_work_ref_sections_use_the_pane_inset_and_align_the_ref_text(cx: &mut TestAppContext) {
        let (handle, desk) = crate::tests::open_demo_with_refs_visible(cx);
        crate::tests::wait_for_first_snapshot(cx, &desk);
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            let pane = window.find("work-pane").bounds();
            let section = window.within("work-section-shop-Local");
            let chevron = section.find("work-section-chevron").bounds();
            let label = section.find("work-row-text").bounds();
            let count = section.find("work-section-count").bounds();
            assert!(count.right() <= pane.right() - px(SCROLLBAR_GUTTER));
            assert_eq!(chevron.left() - pane.left(), px(8.));
            assert_eq!(chevron.size.width, px(12.));
            assert_eq!(label.left() - pane.left(), px(24.));
            assert_eq!(window.find("work-section-shop-Local").bounds().size.height, px(21.));
            let first_ref = window.within("work-local-shop-dev").find("work-row-text").bounds();
            assert_eq!(first_ref.left(), label.left());
            assert_eq!(window.find("work-local-shop-dev").bounds().size.height, px(21.));
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn work_remote_groups_fold_independently_and_keep_full_ref_identity(cx: &mut TestAppContext) {
        use hj_desk_core::git::Remote;

        let (handle, desk) = crate::tests::open_demo_with_refs_visible(cx);
        crate::tests::wait_for_first_snapshot(cx, &desk);
        const BARE: &str = "feature/ABC-1";
        const ORIGIN: &str = "origin/feature/ABC-1";
        const BACKUP: &str = "backup/feature/ABC-1";
        let origin_row = format!("work-remote-branch-shop-{ORIGIN}");
        let backup_row = format!("work-remote-branch-shop-{BACKUP}");
        cx.update_window(handle, |_, window, cx| {
            desk.update(cx, |desk, cx| {
                let data = Arc::make_mut(&mut desk.snapshot).repos.iter_mut().find(|data| data.id == "shop").unwrap();
                data.remotes = vec![Remote { name: "origin".into(), url: "https://example.test/shop.git".into() }];
                data.branches.retain(|branch| branch.kind == RefKind::Local);
                let branch = data.branches.iter().find(|branch| branch.kind == RefKind::Local).unwrap().clone();
                for (remote, name) in [("origin", ORIGIN), ("backup", BACKUP)] {
                    data.branches.push(Branch { name: name.into(), kind: RefKind::Remote { remote: remote.into() }, is_head: false, ..branch.clone() });
                }
                desk.ui.filter = BARE.into();
                desk.set_work_visible_only(false, cx);
                desk.rebuild(window, cx);
                let target = |name| {
                    desk.work.rows.iter().find(|row| matches!(&row.row, Row::Remote { name: remote, .. } if remote == name)).unwrap().target(&desk.snapshot)
                };
                assert!(matches!(target("origin"), Some(Target::Remote { name, .. }) if name == "origin"));
                assert!(target("backup").is_none(), "a tracking ref alone cannot configure a remote");
            });
            window.render_frame(cx);
            assert_eq!(window.find("work-section-shop-Remote").label(), Some("Remote (2)"));
            assert!(window.try_find("work-section-shop-Remotes").is_none());
            assert_eq!(window.find("work-remote-shop-origin").expanded(), Some(false));
            assert_eq!(window.find("work-remote-shop-backup").expanded(), Some(false));
            assert!(window.try_find(origin_row.clone()).is_none());

            window.click("work-remote-shop-origin", cx);
            assert_eq!(window.find("work-remote-shop-origin").expanded(), Some(true));
            assert_eq!(window.find("work-remote-shop-backup").expanded(), Some(false));
            assert!(window.try_find(backup_row.clone()).is_none());
            assert_eq!(window.find(origin_row.clone()).label(), Some(ORIGIN));
            let remote_name_x = window.within("work-remote-shop-origin").find("work-row-text").bounds().left();
            let branch_label = window.within(origin_row).find("work-row-text");
            assert_eq!(branch_label.label(), Some(BARE));
            assert_eq!(branch_label.bounds().left(), remote_name_x);

            desk.update(cx, |desk, cx| {
                desk.ui.collapsed.insert(SectionKind::Remote.key("shop"));
                desk.apply_view("shop", ViewOp::Reveal(BACKUP.into()), window, cx);
                assert!(!desk.ui.collapsed.contains(&SectionKind::Remote.key("shop")));
                assert!(desk.ui.remote_expanded("shop", "backup"));
                assert!(matches!(&desk.ui.selected, Some(Selection::InRepo { name, .. }) if name == BACKUP));
            });
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn spacing_work_ticket_chip_is_15_pixels_high(cx: &mut TestAppContext) {
        use hj_desk_core::ticket::TicketKey;
        let (handle, desk) = crate::tests::open_demo(cx);
        crate::tests::wait_for_first_snapshot(cx, &desk);
        cx.update_window(handle, |_, window, cx| {
            desk.update(cx, |desk, cx| {
                let snapshot = Arc::make_mut(&mut desk.snapshot);
                let item = snapshot.items.iter_mut().find(|item| item.repo == "shop" && item.branch == MAIL).unwrap();
                item.tickets.push(TicketKey::parse("ABC-499").unwrap());
                desk.rebuild(window, cx);
            });
            window.render_frame(cx);
            let chip = window.within(format!("work-item-shop-{MAIL}")).find("work-key-ABC-499").bounds();
            assert_eq!(chip.size.height, px(15.));
            let scale = window.scale_factor();
            assert!(window.painted_quads().iter().any(|quad| quad.bounds == chip.scale(scale) && quad.border_color == cx.theme().border));
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn spacing_work_status_rail_clears_the_scrollbar(cx: &mut TestAppContext) {
        let (handle, desk) = crate::tests::open_demo(cx);
        crate::tests::wait_for_first_snapshot(cx, &desk);
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            let pane = window.find("work-pane").bounds();
            let row = window.within(format!("work-item-shop-{MAIL}"));
            let name = row.find("work-item-name");
            assert_eq!(name.bounds().left() - pane.left(), px(24.));
            assert!(row.try_find("work-wt").is_none());
            assert!(row.try_find("work-srv").is_none());
            let tree = row.find("work-wt-indicator");
            let server = row.find("work-srv-indicator");
            assert_eq!(tree.label(), Some("Worktree"));
            assert_eq!(server.label(), Some(SERVER_STATUS));
            assert_eq!(tree.bounds().size, gpui_kit::size(px(16.), px(16.)));
            assert_eq!(server.bounds().size, tree.bounds().size);
            assert!(name.bounds().right() <= tree.bounds().left());
            assert_eq!(server.bounds().left() - tree.bounds().right(), px(4.));
            assert_eq!(pane.right() - server.bounds().right(), px(16.));
            let label = window.find(format!("work-item-shop-{MAIL}"));
            assert!(label.label().unwrap().ends_with("Worktree, Dev server running"));
            let plain = window.within(format!("work-item-shop-{PAGING}"));
            assert!(plain.try_find("work-wt-indicator").is_none());
            assert!(plain.try_find("work-srv-indicator").is_none());
            let reserved = plain.find("work-status-rail").bounds();
            assert_eq!(reserved.size.width, px(36.));
            assert_eq!(reserved.left(), tree.bounds().left());
            let repo = window.within("work-repo-shop-shop");
            assert_eq!(repo.find("work-repo-name").bounds().left(), name.bounds().left());
            assert!(repo.try_find("work-wt-header").is_none());
            assert!(repo.try_find("work-srv-header").is_none());

            let row_id = format!("work-item-shop-{MAIL}");
            window.within(row_id.clone()).click("work-srv-indicator", cx);
            assert_eq!(window.find(row_id).selected(), Some(true));
            assert!(desk.read(cx).menus.last_request.is_none());
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn work_status_icons_show_the_folder_and_url_on_hover(cx: &mut TestAppContext) {
        let (handle, desk) = crate::tests::open_demo(cx);
        crate::tests::wait_for_first_snapshot(cx, &desk);
        for (id, expected) in [
            ("work-wt-indicator", "Worktree · feature-abc-136-password-reset-mail"),
            ("work-srv-indicator", "Dev server running · https://shop-local.test:3394/"),
        ] {
            cx.update_window(handle, |_, window, cx| {
                window.render_frame(cx);
                let center = window.within(format!("work-item-shop-{MAIL}")).find(id).bounds().center();
                window.simulate_mouse_move(center, cx);
                window.render_frame(cx);
            })
            .unwrap();
            cx.executor().advance_clock(Duration::from_secs(1));
            cx.run_until_parked();
            cx.update_window(handle, |_, window, cx| {
                window.render_frame(cx);
                assert_eq!(window.find("work-status-tooltip").label(), Some(expected));
            })
            .unwrap();
        }
    }

    #[gpui_kit::test]
    fn right_click_dispatches_worktree_and_server_actions_for_the_clicked_branch(cx: &mut TestAppContext) {
        let (handle, desk) = crate::tests::open_demo(cx);
        crate::tests::wait_for_first_snapshot(cx, &desk);
        for (branch, label, id) in [
            (PAGING, "Create worktree", "worktree.create"),
            (PAGING, "Start dev server", "server.start"),
            (MAIL, "Stop dev server", "server.stop-here"),
            (MAIL, "Remove worktree", "worktree.remove"),
        ] {
            cx.update_window(handle, |_, window, cx| {
                window.render_frame(cx);
                window.right_click(format!("work-item-shop-{branch}"), cx);
            })
            .unwrap();
            cx.run_until_parked();
            cx.update_window(handle, |_, window, cx| {
                window.render_frame(cx);
                if id == "worktree.remove" {
                    // The destructive section is below the first viewport in this menu.
                    window.scroll("popup-menu", gpui_kit::ScrollDelta::Pixels(point(px(0.), px(-900.))), cx);
                    window.render_frame(cx);
                }
                let mut menu = window.within("popup-menu");
                if id == "worktree.create" {
                    let start = menu.find_by_label("Start dev server: create a worktree first");
                    assert_eq!(start.disabled(), Some(true));
                }
                if id == "server.stop-here" {
                    menu.find_by_label("Open dev server");
                }
                let action = menu.find_by_label(label);
                assert_ne!(action.disabled(), Some(true));
                menu.click(action.path().last().unwrap().clone(), cx);
            })
            .unwrap();
            cx.run_until_parked();
            cx.update_window(handle, |_, window, cx| {
                let request = desk.read(cx).menus.last_request.as_ref().unwrap_or_else(|| panic!("{id} was not dispatched"));
                assert_eq!(request.id, id);
                assert!(matches!(&request.target, Target::Branch { repo, name, kind: RefKind::Local, .. } if repo == "shop" && name == branch));
                if id == "worktree.remove" {
                    window.render_frame(cx);
                    window.find("cancel");
                }
            })
            .unwrap();
            cx.run_until_parked();
        }
    }

    #[gpui_kit::test]
    fn return_opens_detached_worktree_actions_and_explains_when_a_server_cannot_start(cx: &mut TestAppContext) {
        let (handle, desk) = crate::tests::open_demo(cx);
        crate::tests::wait_for_first_snapshot(cx, &desk);
        cx.update_window(handle, |_, window, cx| {
            desk.update(cx, |desk, cx| desk.switch_desk(PAY, window, cx));
            let detached = desk
                .read(cx)
                .snapshot
                .items
                .iter()
                .find(|item| item.repo == "pay" && item.worktree.as_ref().is_some_and(|tree| tree.path.ends_with("try-refund")))
                .unwrap();
            let row = format!("work-item-pay-{}", detached.branch);
            window.render_frame(cx);
            window.click(row, cx);
            window.press("enter", cx);
        })
        .unwrap();
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            let menu = window.within("popup-menu");
            assert_eq!(menu.find_by_label("Start dev server: no dev server command configured").disabled(), Some(true));
            assert_ne!(menu.find_by_label("Remove worktree").disabled(), Some(true));
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn right_click_dispatches_for_the_ref_and_the_hidden_chip_can_reveal_it(cx: &mut TestAppContext) {
        let (handle, desk) = crate::tests::open_demo_with_refs_visible(cx);
        crate::tests::wait_for_first_snapshot(cx, &desk);
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            window.right_click("work-local-shop-dev", cx);
        })
        .unwrap();
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            let mut popup = window.within("popup-menu");
            let item = popup.find_by_label("Hide in graph");
            popup.click(item.path().last().unwrap().clone(), cx);
        })
        .unwrap();
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| {
            let request = desk.read(cx).menus.last_request.as_ref().unwrap();
            assert_eq!(request.id, "view.hide");
            assert!(matches!(&request.target, Target::Branch { repo, name, .. } if repo == "shop" && name == "dev"));
            window.render_frame(cx);
            assert_eq!(window.find("work-hidden-shop").label(), Some("1 hidden"));
            assert!(window.try_find("work-local-shop-dev").is_none());
            window.click("work-hidden-shop", cx);
        })
        .unwrap();
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            let mut popup = window.within("popup-menu");
            let item = popup.find_by_label("Reveal dev");
            popup.click(item.path().last().unwrap().clone(), cx);
        })
        .unwrap();
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find("work-hidden-shop").is_none());
            window.find("work-local-shop-dev");
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn clearing_work_selection_removes_the_painted_selection(cx: &mut TestAppContext) {
        let (handle, desk) = crate::tests::open_demo(cx);
        crate::tests::wait_for_first_snapshot(cx, &desk);
        cx.update_window(handle, |_, window, cx| {
            let row = "work-section-pay-Local";
            desk.update(cx, |desk, cx| {
                desk.switch_desk(PAY, window, cx);
                let ix = desk.work.rows.iter().position(|entry| entry.id == row).unwrap();
                desk.select_work(ix, false, window, cx);
                desk.work.scroll_to_selected();
            });
            window.render_frame(cx);
            assert_eq!(window.find(row).selected(), Some(true));
            desk.update(cx, |desk, cx| {
                assert!(desk.work.selected_section.is_some());
                desk.work.clear_selection();
                assert!(desk.work.selected_section.is_none());
                cx.notify();
            });
            window.render_frame(cx);
            assert_eq!(window.find(row).selected(), Some(false));
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn work_keys_navigate_fold_scroll_and_keep_selection_after_refresh(cx: &mut TestAppContext) {
        let (handle, desk) = crate::tests::open_demo(cx);
        crate::tests::wait_for_first_snapshot(cx, &desk);
        let selection = cx
            .update_window(handle, |_, window, cx| {
                window.render_frame(cx);
                window.press("cmd-2", cx);
                window.press("home", cx);
                assert!(matches!(desk.read(cx).work.selected_row(), Some(Row::Repo { repo }) if repo == "shop"));
                window.press("left", cx);
                assert!(desk.read(cx).ui.collapsed_repos.contains("shop"));
                window.press("right", cx);
                assert!(!desk.read(cx).ui.collapsed_repos.contains("shop"));
                window.press("down", cx);
                assert!(matches!(desk.read(cx).work.selected_row(), Some(Row::Item { repo, .. }) if repo == "shop"));
                window.press("up", cx);
                assert!(matches!(desk.read(cx).work.selected_row(), Some(Row::Repo { repo }) if repo == "shop"));
                let last_id = desk.read(cx).work.rows.iter().rfind(|row| row.key.is_some() || row.collapse.is_some()).unwrap().id.clone();
                window.press("end", cx);
                window.render_frame(cx);
                let last = window.find(last_id.clone());
                assert_eq!(last.selected(), Some(true), "End must select the last selectable row: {last_id}");
                assert!(last.visible());
                window.press("home", cx);
                window.press("down", cx);
                let selected = desk.read(cx).ui.selected.clone().unwrap();
                window.press("cmd-r", cx);
                selected
            })
            .unwrap();
        cx.run_until_parked();
        cx.read(|cx| {
            assert_eq!(desk.read(cx).work.selected_row().and_then(Row::selection), Some(selection));
        });
    }

    #[gpui_kit::test]
    fn dropping_a_branch_opens_the_core_menu_and_merges_on_selection(cx: &mut TestAppContext) {
        let (handle, desk) = crate::tests::open_demo_with_refs_visible(cx);
        crate::tests::wait_for_first_snapshot(cx, &desk);
        let source = SharedString::from(format!("work-local-shop-{PAGING}"));
        let (tip, choices) = cx
            .update_window(handle, |_, window, cx| {
                let owner = desk.read(cx);
                let tip = owner.snapshot.item("shop", PAGING).unwrap().local.as_ref().unwrap().sha.clone();
                assert_ne!(owner.snapshot.item("shop", "dev").unwrap().local.as_ref().unwrap().sha, tip);
                let target = Target::Drop {
                    repo: "shop".into(),
                    dragged: RefTarget::Branch { name: PAGING.into(), kind: RefKind::Local },
                    onto: RefTarget::Branch { name: "dev".into(), kind: RefKind::Local },
                };
                let choices = hj_desk_core::action::menu(&target, &owner.snapshot.env(&owner.session.as_ref().unwrap().config));
                window.drag_to(source, "work-local-shop-dev", cx);
                (tip, choices)
            })
            .unwrap();
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            let mut popup = window.within("popup-menu");
            for choice in &choices {
                assert!(choice.disabled.is_none());
                popup.find_by_label(&choice.label);
            }
            let merge = choices.iter().find(|choice| choice.id == "drop.merge").unwrap();
            let item = popup.find_by_label(&merge.label);
            popup.click(item.path().last().unwrap().clone(), cx);
        })
        .unwrap();
        cx.run_until_parked();
        cx.read(|cx| {
            let desk = desk.read(cx);
            let request = desk.menus.last_request.as_ref().unwrap();
            assert_eq!(request.id, "drop.merge");
            assert!(matches!(&request.target, Target::Drop {
                repo, dragged: RefTarget::Branch { name: from, .. }, onto: RefTarget::Branch { name: to, .. },
            } if repo == "shop" && from == PAGING && to == "dev"));
            assert_eq!(desk.snapshot.item("shop", "dev").unwrap().local.as_ref().unwrap().sha, tip);
        });
    }

    #[gpui_kit::test]
    fn work_drop_rejects_the_same_ref_and_cross_repo_targets(cx: &mut TestAppContext) {
        let (handle, desk) = crate::tests::open_demo_with_refs_visible(cx);
        crate::tests::wait_for_first_snapshot(cx, &desk);
        cx.update_window(handle, |_, window, cx| {
            desk.update(cx, |desk, cx| {
                // Show the pay repository in the active desk too.
                let config = Arc::make_mut(&mut desk.session.as_mut().unwrap().config);
                config.desk_mut(SHOP).unwrap().repos.push("pay".into());
                desk.ui.filter = "main".into();
                desk.ui.set_remote_expanded("shop", "origin", true);
                desk.rebuild(window, cx);
            });
            window.render_frame(cx);
            let owner = desk.read(cx);
            let drag_of = |id: &str| owner.work.rows.iter().find(|row| row.id == id).and_then(|row| row.drag(&owner.snapshot)).unwrap();
            let source = drag_of("work-item-shop-main");
            let valid = drag_of("work-remote-branch-shop-origin/main");
            assert!(drop_highlight(StyleRefinement::default(), &source, &valid, cx).background.is_some());
            for id in ["work-local-shop-main", "work-local-pay-main"] {
                let onto = drag_of(id);
                assert!(drop_highlight(StyleRefinement::default(), &source, &onto, cx).background.is_none());
            }
        })
        .unwrap();
        for id in ["work-local-shop-main", "work-local-pay-main"] {
            cx.update_window(handle, |_, window, cx| {
                window.drag_to("work-item-shop-main", id, cx);
            })
            .unwrap();
            cx.run_until_parked();
            cx.update_window(handle, |_, window, cx| {
                window.render_frame(cx);
                assert!(window.try_find("popup-menu").is_none());
            })
            .unwrap();
        }
    }

    #[gpui_kit::test]
    fn dropping_a_work_item_onto_a_remote_offers_create_pr(cx: &mut TestAppContext) {
        let (handle, desk) = crate::tests::open_demo_with_refs_visible(cx);
        crate::tests::wait_for_first_snapshot(cx, &desk);
        cx.update_window(handle, |_, window, cx| {
            desk.update(cx, |desk, cx| desk.set_work_visible_only(false, cx));
            window.render_frame(cx);
            window.click("work-remote-shop-origin", cx);
            window.drag_to(SharedString::from(format!("work-item-shop-{PAGING}")), "work-remote-branch-shop-origin/dev", cx);
        })
        .unwrap();
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            let popup = window.within("popup-menu");
            let start = popup.find_by_label(&format!("Start a pull request from {PAGING} to origin/dev…"));
            assert_ne!(start.disabled(), Some(true));
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn detail_commit_drop_offers_cherry_pick_onto_a_local_branch(cx: &mut TestAppContext) {
        let (handle, desk) = crate::tests::open_demo_with_refs_visible(cx);
        crate::tests::wait_for_first_snapshot(cx, &desk);
        let sha = cx
            .update_window(handle, |_, window, cx| {
                window.click(SharedString::from(format!("work-local-shop-{PAGING}")), cx);
                desk.read(cx).snapshot.item("shop", PAGING).unwrap().local.as_ref().unwrap().sha.clone()
            })
            .unwrap();
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| {
            window.drag_to(SharedString::from(format!("detail-commit-{sha}")), "work-local-shop-dev", cx);
        })
        .unwrap();
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            window.within("popup-menu").find_by_label(&format!("Cherry-pick {} onto dev", &sha[..7]));
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn only_the_work_item_with_a_blocked_agent_is_marked(cx: &mut TestAppContext) {
        let (handle, desk) = crate::tests::open_demo(cx);
        crate::tests::wait_for_first_snapshot(cx, &desk);
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            let mail = SharedString::from(format!("work-item-shop-{MAIL}"));
            let paging = SharedString::from(format!("work-item-shop-{PAGING}"));
            assert!(window.find(mail.clone()).label().unwrap().contains("blocked agent"));
            let bar = window.within(mail).find("work-blocked").bounds();
            assert_eq!(bar.size.width, px(2.));
            assert_eq!(bar.left(), window.find("work-pane").bounds().left());
            assert!(window.within(paging).try_find("work-blocked").is_none());
        })
        .unwrap();
    }
}
