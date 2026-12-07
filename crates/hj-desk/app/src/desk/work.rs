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
mod tests;
