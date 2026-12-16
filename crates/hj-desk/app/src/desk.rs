//! The window owns one snapshot and one refresh queue. Panes read the installed state.

#[cfg(test)]
mod active_repository_tests;
#[cfg(test)]
mod ax_contract_tests;
mod body;
mod branch_picker;
#[cfg(test)]
mod cache_tests;
mod changes;
mod comment_herdr;
#[cfg(test)]
mod deploy_tests;
#[cfg(test)]
mod desk_tabs_tests;
mod detail;
mod git_logs;
mod graph;
mod herdr_link;
#[cfg(test)]
mod hotpath_tests;
mod inbox;
mod menus;
#[cfg(test)]
mod multi_repo_panes_tests;
mod operation;
mod palette;
#[cfg(test)]
mod palette_binding_tests;
mod pull_requests;
#[cfg(test)]
mod refresh_status_tests;
mod reviews;
mod running_agents;
mod settings;
mod start_auto;
mod summary;
mod tickets;
mod work;
mod worktrees;

use crate::model::{self, Backend, CacheBatch, CacheWrites, Prs, RefreshKind, RefreshQueue, RefreshRequest, Row, SectionKind, Snapshot, UiState};
use crate::{demo, deploy};
use branch_picker::BranchPicker;
use detail::DetailPane;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, IconName, Sizable as _, StyledExt as _, Theme, TitleBar, WindowExt as _,
    button::{Button, ButtonVariants as _},
    dialog::DialogFooter,
    h_flex,
    input::{Input, InputEvent, InputState},
    menu::{DropdownMenu as _, PopupMenu, PopupMenuItem},
    notification::Notification,
    resizable::{ResizableState, h_resizable, resizable_panel},
    status_bar::StatusBar,
    tab::{Tab, TabBar},
    tooltip::Tooltip,
    v_flex,
};
use gpui_kit::{
    Anchor, AnyElement, App, AppContext as _, AssetSource as _, Context, Entity, FocusHandle, Focusable as _, InteractiveElement as _, IntoElement, KeyBinding,
    ParentElement as _, Render, Role, SharedString, StatefulInteractiveElement as _, Styled as _, Subscription, Task, TestSupportExt as _, WeakEntity, Window,
    WindowBounds, WindowOptions, div, prelude::FluentBuilder as _, px, size,
};
use hj_desk_core::action::{self, MenuItem, RepoEnv, Target, ViewOp};
use hj_desk_core::automation::{self, State as DeployState};
use hj_desk_core::config::{Config, Desk};
use hj_desk_core::forge::PrState;
use hj_desk_core::git::{Branch, RefKind};
use hj_desk_core::run::System;
use hj_desk_core::ticket::{Ticket, TicketKey, TrackerSource};
#[cfg(not(test))]
use hj_desk_core::watch::ConfigWatch;
use hj_desk_core::watch::{GitWatch, RepoChanged};
use hj_desk_core::workitem::WorkItem;
use hj_desk_providers::time;
use menus::Menus;
use pull_requests::PullRequestsPane;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;
use summary::SummaryPane;
use tickets::TicketsPane;
use work::WorkPane;
use worktrees::WorktreesPane;

gpui_kit::assets::icon_assets!(ToolbarIcons, [Archive, ArchiveRestore, ArrowDownToLine, GitBranch, GitBranchPlus, Redo2, Undo2]);

const FILTER_PLACEHOLDER: &str = "Filter Desk";
const FILTER_LABEL: &str = "Filter Tickets, Work, Worktrees and Pull requests";
const PRIMARY_PULL: &str = action::PRIMARY_PULL.id;
const TOOLBAR_HISTORY: [ToolbarCommand; 2] = [
    ToolbarCommand::new("toolbar-undo", "repo.undo", AssetIcon::Undo2, "Undo", Some("⌘Z")),
    ToolbarCommand::new("toolbar-redo", "repo.redo", AssetIcon::Redo2, "Redo", Some("⇧⌘Z")),
];
const TOOLBAR_BRANCH: [ToolbarCommand; 3] = [
    ToolbarCommand::new("toolbar-branch-create", "repo.branch", AssetIcon::GitBranchPlus, "Create branch…", None),
    ToolbarCommand::new("toolbar-stash", "repo.stash", AssetIcon::Archive, "Stash changes…", None),
    ToolbarCommand::new("toolbar-pop", "repo.stash-pop", AssetIcon::ArchiveRestore, "Pop stash", None),
];
use gpui_kit::assets::IconName as AssetIcon;

#[derive(Clone, Copy)]
struct ToolbarCommand {
    trigger: &'static str,
    action: &'static str,
    icon: AssetIcon,
    label: &'static str,
    shortcut: Option<&'static str>,
}

impl ToolbarCommand {
    const fn new(trigger: &'static str, action: &'static str, icon: AssetIcon, label: &'static str, shortcut: Option<&'static str>) -> Self {
        Self { trigger, action, icon, label, shortcut }
    }

    fn label(&self, item: Option<&MenuItem>) -> SharedString {
        // Undo and Redo name the operation covered by the reflog entry.
        item.filter(|_| self.shortcut.is_some()).map_or_else(|| self.label.into(), |item| item.label.clone().into())
    }
}

fn tabular_numbers() -> gpui_kit::FontFeatures {
    static FEATURES: OnceLock<gpui_kit::FontFeatures> = OnceLock::new();
    FEATURES.get_or_init(|| gpui_kit::FontFeatures(Arc::new(vec![("tnum".into(), 1)]))).clone()
}

fn first_ticket_item_in_repo<'a>(items: impl IntoIterator<Item = &'a WorkItem>, repo: &str, key: &TicketKey) -> Option<&'a WorkItem> {
    items.into_iter().find(|item| item.repo == repo && item.tickets.contains(key))
}

fn dropdown_trigger(id: &'static str) -> Button {
    // The popover opens on mouse-down, but only an interactive button advertises Click.
    // AccessKit's Click replays down/up at the button, reaching the same popover.
    Button::new(id).accessibility_id(id).on_click(|_, _, _| {})
}

fn toolbar_icon(name: gpui_kit::assets::IconName) -> Icon {
    let svg = ToolbarIcons.load(name.path().as_ref()).expect("embedded toolbar icon").expect("icon listed in ToolbarIcons");
    Icon::new(name).data(&svg)
}

fn toolbar_glyph(button: Button, id: &'static str, icon: Icon, width: f32, cx: &App) -> Button {
    let (muted, foreground) = (cx.theme().muted_foreground, cx.theme().foreground);
    let size = if width == 16. { px(12.) } else { px(14.) };
    button.group(id).w(px(width)).px_0().child(
        h_flex()
            .id("toolbar-glyph")
            .flex_none()
            .justify_center()
            .when(width <= 24., |glyph| glyph.w(px(width)))
            .text_color(muted)
            .group_hover(id, |style| style.text_color(foreground))
            .child(icon.size(size)),
    )
}

fn toolbar_action_button(
    button: Button,
    action: Option<(&Target, &MenuItem)>,
    label: SharedString,
    help: &str,
    repo: Option<&str>,
    unavailable: &'static str,
    cx: &Context<HjDesk>,
) -> Button {
    let reason = action.map_or(Some(unavailable), |(_, item)| item.disabled.as_deref());
    let mut tip = help.to_owned();
    if let Some(reason) = reason {
        tip.push_str(" · ");
        tip.push_str(reason);
    }
    if let Some(repo) = repo {
        tip.push_str(" · ");
        tip.push_str(repo);
    }
    let button = button.accessibility_label(label).map(|button| match action.map(|(_, item)| item.id.as_str()) {
        Some("repo.undo") => button.tooltip_with_action(tip, &UndoRepository, Some("Desk")),
        Some("repo.redo") => button.tooltip_with_action(tip, &RedoRepository, Some("Desk")),
        _ => button.tooltip(tip),
    });
    let Some((target, item)) = action.filter(|_| reason.is_none()) else { return button.disabled(true) };
    let (target, id) = (target.clone(), item.id.clone());
    button.on_click(cx.listener(move |desk, _, window, cx| desk.invoke(target.clone(), &id, window, cx)))
}

/// Every pane uses the Desk's declared Repository order for colour identity.
fn repo_mark_color_at(desk_repo_count: usize, desk_ordinal: usize, is_dark: bool) -> Option<gpui_kit::Hsla> {
    const LIGHT: [u32; 6] = [0x4F46E5, 0x9333EA, 0x0D9488, 0xC2410C, 0xBE185D, 0x4D7C0F];
    const DARK: [u32; 6] = [0x818CF8, 0xC084FC, 0x2DD4BF, 0xFB923C, 0xF472B6, 0xA3E635];
    let palette = if is_dark { DARK } else { LIGHT };
    (desk_repo_count > 1).then(|| gpui_kit::rgb(palette[desk_ordinal % palette.len()]).into())
}

fn repo_mark_color(desk: &Desk, repo_id: &str, is_dark: bool) -> Option<gpui_kit::Hsla> {
    repo_mark_color_at(desk.repos.len(), desk.repos.iter().position(|id| id == repo_id)?, is_dark)
}

fn repo_mark(desk: &Desk, repo_id: &str, cx: &App) -> Option<gpui_kit::Hsla> {
    repo_mark_color(desk, repo_id, cx.theme().mode.is_dark())
}

fn repo_mark_dot(color: gpui_kit::Hsla) -> gpui_kit::base::ObservedElement<gpui_kit::Stateful<gpui_kit::Div>> {
    div().id("repo-mark").test_support().size_2().flex_none().rounded_full().bg(color)
}

fn toolbar_menu_item(id: &str, label: &str, disabled: Option<&str>, target: Target, desk: &WeakEntity<HjDesk>) -> PopupMenuItem {
    if let Some(reason) = disabled {
        let (label, reason): (SharedString, SharedString) = (label.to_owned().into(), reason.to_owned().into());
        return PopupMenuItem::element({
            let (label, reason) = (label.clone(), reason.clone());
            move |_, _| {
                div().id("toolbar-menu-label").flex_1().min_w_0().truncate().child(label.clone()).tooltip({
                    let reason = reason.clone();
                    move |window, cx| Tooltip::new(reason.clone()).build(window, cx)
                })
            }
        })
        .accessibility_label(format!("{label}: {reason}"))
        .disabled(true);
    }
    let menu_item = PopupMenuItem::new(label.to_owned());
    let (id, desk) = (id.to_owned(), desk.clone());
    menu_item.on_click(move |_, window, cx| {
        let (target, id, desk) = (target.clone(), id.clone(), desk.clone());
        window.defer(cx, move |window, cx| {
            let _ = desk.update(cx, |desk, cx| desk.invoke(target, &id, window, cx));
        });
    })
}

/// The picker only needs refs and checkout occupancy, not an action environment or its work items.
fn branch_checkout_options<'a>(repo: &'a RepoEnv, branches: &'a [Branch]) -> impl Iterator<Item = (&'a Branch, Option<&'static str>)> {
    let blockers = repo.local_checkout_blockers();
    branches.iter().filter(|branch| branch.kind == RefKind::Local).map(move |branch| (branch, blockers.get(branch.name.as_str()).copied()))
}

/// Only the inputs that affect the toolbar branch control. Keep the allocation
/// when the toolbar is rebuilt without a checkout-relevant change.
struct ToolbarCheckout {
    path: PathBuf,
    head: Option<String>,
    branches: Vec<(String, Option<&'static str>)>,
}

impl ToolbarCheckout {
    fn for_repo(repo: &RepoEnv, branches: &[Branch], previous: Option<&Arc<Self>>) -> Arc<Self> {
        let head = repo.head();
        let current = || branch_checkout_options(repo, branches).map(|(branch, reason)| (branch.name.as_str(), reason));
        if let Some(previous) = previous
            && previous.path == repo.path
            && previous.head.as_deref() == head
        {
            let cached = previous.branches.iter().map(|(name, reason)| (name.as_str(), *reason));
            if cached.eq(current()) {
                return previous.clone();
            }
        }
        Arc::new(Self { path: repo.path.clone(), head: head.map(str::to_owned), branches: current().map(|(name, reason)| (name.to_owned(), reason)).collect() })
    }
}

struct ToolbarBranchPicker {
    repo: String,
    checkout: Arc<ToolbarCheckout>,
    picker: BranchPicker,
    _selection: Subscription,
}

struct RepoToolbar {
    checkout: Option<Arc<ToolbarCheckout>>,
    current_unavailable: Option<&'static str>,
    ahead: u32,
    behind: u32,
    items: Vec<MenuItem>,
    pr: Option<(u64, Target, Option<MenuItem>)>,
}

gpui_kit::actions!(
    desk,
    [
        Refresh,
        FocusFilter,
        FocusTickets,
        FocusWork,
        FocusDetail,
        FocusGraph,
        OpenNeedsYou,
        PreviousInboxCard,
        NextInboxCard,
        ActivateInboxCard,
        ToggleActivity,
        ExitFilter,
        OpenPalette,
        UndoRepository,
        RedoRepository,
        CopyBranchName,
        NextDesk,
        PreviousDesk,
        ZoomIn,
        ZoomOut,
        ZoomReset,
    ]
);

pub(super) const BASE_REM: f32 = 16.;
const ZOOM_STEP: f32 = 1.08;
const ZOOM_MIN_LEVEL: i8 = -6;
const ZOOM_MAX_LEVEL: i8 = 6;
const ZOOM_STATE: &str = "ui-zoom";
const ZOOM_STATE_VERSION: u32 = 1;

pub(super) fn ui_scale(rem: gpui_kit::Pixels) -> f32 {
    f32::from(rem) / BASE_REM
}

fn zoom_scale(level: i8) -> f32 {
    ZOOM_STEP.powi(i32::from(level.clamp(ZOOM_MIN_LEVEL, ZOOM_MAX_LEVEL)))
}

fn zoom_rem(level: i8) -> gpui_kit::Pixels {
    px(BASE_REM * zoom_scale(level))
}

fn saved_zoom(dir: &Path) -> Option<i8> {
    hj_desk_core::store::load::<i8>(dir, ZOOM_STATE, ZOOM_STATE_VERSION).map(|stored| stored.data.clamp(ZOOM_MIN_LEVEL, ZOOM_MAX_LEVEL))
}

fn set_zoom_metrics(level: i8, window: &mut Window, theme: &mut Theme) {
    let rem = zoom_rem(level);
    window.set_rem_size(rem);
    theme.font_size = rem;
    // Diff/File viewer derives code size from rem; mono_font_size stays at its 100% base.
    theme.notification.margins.bottom = FOOTER_H.to_pixels(rem) + px(8.);
}

// Desk typography and chrome heights are expressed relative to the 16 px base rem so
// Cmd+Shift+-/+ zooms the entire UI uniformly while preserving exact pixel geometry at 100%.
const UI_FONT: gpui_kit::Rems = gpui_kit::rems(11. / BASE_REM);
const ROW_FONT: gpui_kit::Rems = UI_FONT;
const ROW_META_FONT: gpui_kit::Rems = gpui_kit::rems(10. / BASE_REM);

const TITLEBAR_H: gpui_kit::Rems = gpui_kit::rems(32. / BASE_REM);
const TOOLBAR_H: gpui_kit::Rems = gpui_kit::rems(28. / BASE_REM);
const PANE_HEADER_H: gpui_kit::Rems = gpui_kit::rems(32. / BASE_REM);
const SECTION_HEADER_H: gpui_kit::Rems = gpui_kit::rems(32. / BASE_REM);
const HEADER_CONTROL_H: gpui_kit::Rems = gpui_kit::rems(20. / BASE_REM);
const PANE_SUBBAR_H: gpui_kit::Rems = gpui_kit::rems(24. / BASE_REM);
const BULK_BAR_H: gpui_kit::Rems = gpui_kit::rems(28. / BASE_REM);
const FOOTER_H: gpui_kit::Rems = gpui_kit::rems(22. / BASE_REM);
const CHIP_H: gpui_kit::Rems = gpui_kit::rems(15. / BASE_REM);
const FOOTER_ICON_BUTTON_H: gpui_kit::Rems = gpui_kit::rems(18. / BASE_REM);

fn desk_tab(label: impl Into<SharedString>) -> Tab {
    let label = label.into();
    Tab::new().aria_label(label.clone()).child(desk_control_text(label))
}

// The kit derives inner label typography from the control height. Style the
// label element explicitly so the Desk can shrink text without shrinking hits.
fn desk_control_text(label: SharedString) -> gpui_kit::Div {
    div().min_w_0().truncate().text_size(UI_FONT).child(label)
}

fn compact_tag(tag: gpui_kit::component::tag::Tag) -> gpui_kit::component::tag::Tag {
    tag.small().h(CHIP_H).px_1().py_0().text_size(ROW_META_FONT).line_height(gpui_kit::rems(12. / BASE_REM)).font_features(tabular_numbers())
}

fn desk_tab_control(label: SharedString) -> Tab {
    Tab::new().accessibility_id(format!("desk-tab-{label}")).aria_label(label.clone()).child(desk_control_text(label).text_ellipsis_middle())
}

trait DeskButtonLabel {
    fn desk_label(self, label: impl Into<SharedString>) -> Self;
}

impl DeskButtonLabel for Button {
    fn desk_label(self, label: impl Into<SharedString>) -> Self {
        let label = label.into();
        self.accessibility_label(label.clone()).child(desk_control_text(label))
    }
}

pub fn init(cx: &mut App) {
    work::init(cx);
    pull_requests::init(cx);
    worktrees::init(cx);
    body::init(cx);
    changes::init(cx);
    detail::init(cx);
    tickets::init(cx);
    settings::init(cx);
    summary::init(cx);
    cx.bind_keys([
        KeyBinding::new("cmd-r", Refresh, Some("Desk")),
        KeyBinding::new("cmd-f", FocusFilter, Some("Desk")),
        KeyBinding::new("cmd-1", FocusTickets, Some("Desk")),
        KeyBinding::new("cmd-2", FocusWork, Some("Desk")),
        KeyBinding::new("cmd-3", FocusDetail, Some("Desk")),
        KeyBinding::new("cmd-4", FocusGraph, Some("Desk")),
        KeyBinding::new("cmd-j", OpenNeedsYou, Some("Desk")),
        KeyBinding::new("up", PreviousInboxCard, Some("DeskNeedsYou && !Input")),
        KeyBinding::new("down", NextInboxCard, Some("DeskNeedsYou && !Input")),
        KeyBinding::new("enter", ActivateInboxCard, Some("DeskNeedsYou && !Input")),
        KeyBinding::new("cmd-l", ToggleActivity, Some("Desk")),
        KeyBinding::new("cmd-k", OpenPalette, Some("Desk")),
        KeyBinding::new("cmd-z", UndoRepository, Some("Desk && !Input")),
        KeyBinding::new("cmd-shift-z", RedoRepository, Some("Desk && !Input")),
        // macOS GPUI reports Shift+. as the shifted character, with Shift cleared.
        KeyBinding::new("cmd->", CopyBranchName, Some("Desk")),
        KeyBinding::new("ctrl-tab", NextDesk, Some("Desk")),
        KeyBinding::new("ctrl-shift-tab", PreviousDesk, Some("Desk")),
        KeyBinding::new("cmd-}", NextDesk, Some("Desk")),
        KeyBinding::new("cmd-{", PreviousDesk, Some("Desk")),
        // macOS GPUI reports Shift+- / Shift+= as the shifted character (`_`, `+`), with Shift cleared.
        KeyBinding::new("cmd-+", ZoomIn, Some("Desk")),
        KeyBinding::new("cmd-=", ZoomIn, Some("Desk")),
        KeyBinding::new("cmd-shift-+", ZoomIn, Some("Desk")),
        KeyBinding::new("cmd-shift-=", ZoomIn, Some("Desk")),
        KeyBinding::new("cmd-_", ZoomOut, Some("Desk")),
        KeyBinding::new("cmd--", ZoomOut, Some("Desk")),
        KeyBinding::new("cmd-shift--", ZoomOut, Some("Desk")),
        KeyBinding::new("cmd-shift-_", ZoomOut, Some("Desk")),
        KeyBinding::new("cmd-0", ZoomReset, Some("Desk")),
        KeyBinding::new("cmd-)", ZoomReset, Some("Desk")),
        KeyBinding::new("cmd-shift-0", ZoomReset, Some("Desk")),
        KeyBinding::new("escape", ExitFilter, Some("Desk")),
    ]);
}

pub fn window_options(cx: &mut App) -> WindowOptions {
    // AppKit's traffic lights occupy a 14 px frame.
    let titlebar = gpui_kit::TitlebarOptions {
        traffic_light_position: Some(gpui_kit::point(px(8.), (TITLEBAR_H.to_pixels(px(BASE_REM)) - px(14.)) / 2.)),
        ..TitleBar::title_bar_options()
    };
    WindowOptions {
        titlebar: Some(titlebar),
        window_bounds: Some(WindowBounds::centered(None, size(px(1440.), px(900.)), cx)),
        window_min_size: Some(size(px(1100.), px(640.))),
        app_id: Some("hj-desk".into()),
        ..TitleBar::window_options()
    }
}

struct DeskTab {
    title: SharedString,
    label: SharedString,
    tooltip: SharedString,
    mark: Option<(SharedString, bool)>,
    needs_setup: bool,
}

#[derive(Clone)]
struct Session {
    config: Arc<Config>,
    backend: Arc<Backend>,
    desk_tabs: Arc<BTreeMap<String, DeskTab>>,
}

impl Session {
    fn new(config: impl Into<Arc<Config>>, backend: Arc<Backend>) -> Self {
        let config = config.into();
        let desk_tabs = config.desks.iter().map(|desk| (desk.name.clone(), build_desk_tab(&config, &backend, desk))).collect();
        Self { config, backend, desk_tabs: Arc::new(desk_tabs) }
    }
}

struct Loaded {
    session: Option<(Session, DeployState, Option<graph::GraphColumnWidths>)>,
    snapshot: anyhow::Result<Snapshot>,
}

#[derive(Default)]
struct DetailRefresh {
    force: bool,
    git: BTreeSet<String>,
}

type SettingsRead = anyhow::Result<Arc<Config>>;
type CachedDesks = BTreeMap<String, hj_desk_core::store::Stored<Arc<Snapshot>>>;

fn read_settings(path: &Path) -> SettingsRead {
    Config::load(path).map(Arc::new)
}

fn read_desks(config: &Config, dir: &Path) -> (CachedDesks, Vec<model::feed::FeedRefresh>) {
    let mut staged = Vec::new();
    let desks = config
        .desks
        .iter()
        .filter_map(|desk| {
            let (cache, feed) = model::load_startup_cache(dir, config, desk)?;
            staged.push(feed);
            Some((desk.name.clone(), hj_desk_core::store::Stored { version: cache.version, written_at: cache.written_at, data: Arc::new(cache.data) }))
        })
        .collect();
    (desks, staged)
}

// Tests supply the same on-disk startup inputs and can hold the connection task.
struct InitialSession {
    config_path: PathBuf,
    state_dir: PathBuf,
    connect: Task<Session>,
}

fn connect_session(path: Option<PathBuf>, demo: bool, session: Option<Session>, settings: Option<SettingsRead>) -> anyhow::Result<Session> {
    if let Some(path) = path {
        let config = settings.unwrap_or_else(|| read_settings(&path))?;
        let backend = match session {
            // Rebuilt the way it was first built, so the demo stays on its fakes and follows a renamed desk.
            Some(session) => (session.backend.reconnect)(&config),
            None if demo => panic!("the demo owns its settings file"),
            None => Backend::connect(&config, Arc::new(System), path),
        };
        Ok(Session::new(config, Arc::new(backend)))
    } else {
        demo::build().map(|(config, backend)| Session::new(config, Arc::new(backend)))
    }
}

fn read_snapshot(request: &RefreshRequest, session: &Session, previous: &Snapshot, staged: Option<Vec<model::feed::FeedRefresh>>) -> Snapshot {
    if let RefreshRequest::Git(changed) = request {
        return model::load_git_changes(&session.config, &session.backend, changed, previous);
    }
    let kind = request.kind();
    let prs = if kind == RefreshKind::Fetch { Prs::Fetch } else { Prs::Keep(previous) };
    let mut snapshot = model::load(&session.config, &session.backend, prs);
    snapshot.keep_stale_from(previous);
    if kind == RefreshKind::Reload {
        let history = staged.unwrap_or_else(|| vec![model::feed::FeedRefresh::cached_snapshot(previous)]);
        model::feed::FeedRefresh::restore_after_connect(&session.config, &session.backend, history, time::now()).apply(&mut snapshot);
    } else {
        snapshot.preserve_feed(previous);
    }
    snapshot
}

pub struct HjDesk {
    tickets: TicketsPane,
    work: WorkPane,
    pull_requests: PullRequestsPane,
    worktrees: WorktreesPane,
    graph: graph::GraphPane,
    changes: changes::ChangesPane,
    detail: DetailPane,
    summary: SummaryPane,
    menus: Menus,
    pane_split: Entity<ResizableState>,
    pane_seen: [bool; 4],
    pane_widths: [Option<gpui_kit::Pixels>; 4],
    git_log_view: git_logs::LogView,
    git_log_watch: Option<Task<()>>,
    palette: Option<palette::PaletteHandle>,
    snapshot: Arc<Snapshot>,
    ui: UiState,
    session: Option<Session>,
    toolbar: Option<(String, RepoToolbar)>,
    toolbar_branch: Option<ToolbarBranchPicker>,
    active_repos: BTreeMap<String, String>,
    // Rebuilding after a refresh is not a new user selection and must not undo a picker choice.
    last_repo_selection: Option<model::Selection>,
    filter: Entity<InputState>,
    config_path: Option<PathBuf>,
    demo: bool,
    pending_config: Option<Arc<Config>>,
    config_revision: u64,
    // The most recent settings revision that invalidates connected backend work.
    backend_revision: u64,
    session_revision: u64,
    refresh_queue: RefreshQueue,
    detail_refresh: DetailRefresh,
    _refresh_task: Task<()>,
    git_watch: Option<Task<()>>,
    draft_reads: BTreeMap<PathBuf, Task<()>>,
    #[cfg(test)]
    watch_in_test: bool,
    cache_writes: Arc<Mutex<CacheWrites>>,
    cache_write: Option<Task<()>>,
    /// Herdr events update the live Snapshot before a refresh can compare it.
    herdr_cache_dirty: BTreeSet<String>,
    /// Read-only settings for the cached panes; actions still require `session`.
    cached_config: Option<Arc<Config>>,
    cached_at: Option<i64>,
    cached_desks: CachedDesks,
    config_watch: Option<Task<()>>,
    #[cfg(test)]
    config_watch_input: Option<smol::channel::Receiver<()>>,
    herdr: Option<herdr_link::HerdrLink>,
    inbox: inbox::NeedsYou,
    reviews: reviews::Reviews,
    #[cfg(test)]
    herdr_relinks: usize,
    deploy_task: Option<Task<()>>,
    deploy_timer: Option<Task<()>>,
    deploy_tries: u32,
    deploy_problem: Option<SharedString>,
    deploy_state: Arc<DeployState>,
    /// The chosen desk tab. Unset, or naming a closed tab, means the first.
    desk: Option<String>,
    desk_ui: BTreeMap<String, UiState>,
    desk_write: Option<Task<()>>,
    _subscriptions: [Subscription; 2],
    last_update: Option<i64>,
    updated_text: SharedString,
    updated_warning: bool,
    config_problem: Option<String>,
    blocked: Option<BTreeSet<String>>,
    zoom_level: i8,
    zoom_touched: bool,
    zoom_state_dir: Option<PathBuf>,
    zoom_task: Option<Task<()>>,
}

#[derive(Clone, Copy)]
pub(super) enum ConnectionFocus {
    Tracker,
    Repositories,
    Slack,
}

enum DeskFormKind {
    Add(Entity<InputState>),
    Close(String),
}

struct DeskForm {
    desk: WeakEntity<HjDesk>,
    base: Arc<Config>,
    kind: DeskFormKind,
    problem: Option<String>,
    saving: bool,
    _input: Option<Subscription>,
}

impl DeskForm {
    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.saving {
            return;
        }
        let mut next = (*self.base).clone();
        let selection = match &self.kind {
            DeskFormKind::Add(input) => {
                let key = input.read(cx).value().trim().to_owned();
                self.problem = if key.is_empty() {
                    Some("Enter a desk name".into())
                } else if !Desk::is_name(&key) {
                    Some("Use 1–40 letters, digits, spaces, -, . or _".into())
                } else if next.desk(&key).is_some() {
                    Some(format!("A tab named {key} already exists"))
                } else {
                    None
                };
                if self.problem.is_some() {
                    input.read(cx).focus_handle(cx).focus(window, cx);
                    cx.notify();
                    return;
                }
                next.desks.push(Desk { name: key.clone(), ..Desk::default() });
                Some(key)
            }
            DeskFormKind::Close(key) => {
                let ix = next.desks.iter().position(|desk| &desk.name == key).expect("the confirmed desk is in the base config");
                next.desks.remove(ix);
                next.desks.get(ix.saturating_sub(1)).map(|desk| desk.name.clone())
            }
        };
        let base = self.base.clone();
        let form = cx.entity().downgrade();
        self.saving = self.desk.update(cx, |desk, cx| desk.save_desk_tabs(base, next, selection, Some(form), window, cx)).unwrap_or(false);
        cx.notify();
    }
}

fn chosen_desk<'a>(config: &'a Config, chosen: Option<&str>) -> Option<&'a Desk> {
    chosen.and_then(|key| config.desk(key)).or_else(|| config.desks.first())
}

fn build_desk_tab(config: &Config, backend: &Backend, desk: &Desk) -> DeskTab {
    #[cfg(test)]
    desk_tabs_tests::DERIVATIONS.with(|count| count.set(count.get() + 1));
    let mut problem = false;
    let no_tracker = desk.trackers.is_empty();
    let trackers = if no_tracker {
        "Trackers: not connected".into()
    } else {
        desk.trackers
            .iter()
            .map(|entry| {
                let status = backend.trackers.problem_for(&desk.name, &entry.id).map_or_else(
                    || entry.tracker.site(),
                    |reason| {
                        problem = true;
                        reason
                    },
                );
                format!("{}: {status}", entry.tracker.name())
            })
            .collect::<Vec<_>>()
            .join("\n")
    };
    let repos = config
        .repos
        .iter()
        .filter(|repo| repo.in_desk(desk))
        .map(|repo| {
            if let Some(reason) = backend.forge_problems.get(&repo.id) {
                problem = true;
                format!("{} ({reason})", repo.id)
            } else {
                repo.id.clone()
            }
        })
        .collect::<Vec<_>>();
    let repo_line = if repos.is_empty() { "none".into() } else { repos.join(", ") };
    let count = desk.projects.iter().flat_map(|project| &project.deploys).filter(|rule| rule.enabled).count();
    let slack = if count == 0 {
        "no deploy rule".into()
    } else if !backend.slack.contains_key(&desk.name) {
        problem = true;
        backend.slack_problems.get(&desk.name).cloned().unwrap_or_else(|| "not connected".into())
    } else if count == 1 {
        "1 deploy rule on".into()
    } else {
        format!("{count} deploy rules on")
    };
    let mark = if problem {
        Some(true)
    } else if no_tracker {
        Some(false)
    } else {
        None
    };
    let key = &desk.name;
    let title = SharedString::from(key.clone());
    let label = match mark {
        Some(true) => format!("{key}, connection problem").into(),
        Some(false) => format!("{key}, no tracker connected").into(),
        None => title.clone(),
    };
    DeskTab {
        title,
        label,
        tooltip: format!("{trackers}\nRepositories: {repo_line}\nSlack: {slack}").into(),
        mark: mark.map(|problem| (format!("desk-{key}-health").into(), problem)),
        needs_setup: no_tracker && repos.is_empty() && desk.projects.iter().all(|project| project.deploys.is_empty()),
    }
}

fn join_with_and(parts: &[String]) -> String {
    match parts {
        [only] => only.clone(),
        [before @ .., last] => format!("{} and {last}", before.join(", ")),
        [] => String::new(),
    }
}

fn close_desk_summary(config: &Config, desk: &Desk) -> Vec<String> {
    let key = &desk.name;
    let mut removed = Vec::new();
    match desk.trackers.len() {
        0 => {}
        1 => removed.push("the tracker connection".into()),
        count => removed.push(format!("{count} tracker connections")),
    }
    let views = desk.views.len();
    if views > 0 {
        removed.push(format!("{views} view{}", if views == 1 { "" } else { "s" }));
    }
    if desk.projects.iter().any(|project| project.on_start.is_some() || project.on_pr_opened.is_some()) {
        removed.push("the automation steps".into());
    }
    let rules = desk.projects.iter().map(|project| project.deploys.len()).sum::<usize>();
    if rules > 0 {
        removed.push(format!("{rules} deploy rule{}", if rules == 1 { "" } else { "s" }));
    }
    let mut paragraphs = vec![
        if removed.is_empty() {
            format!("{key} has nothing set up yet.")
        } else {
            format!("This removes from settings: {} of {key}.", join_with_and(&removed))
        },
        "Kept: repositories and their folders, branches and worktrees, tickets in the tracker, tokens in the Keychain, the automation log.".into(),
    ];
    let exclusive: Vec<_> = config
        .repos
        .iter()
        .filter(|repo| repo.in_desk(desk) && !config.desks.iter().any(|other| other.name != *key && repo.in_desk(other)))
        .map(|repo| repo.id.clone())
        .collect();
    match exclusive.as_slice() {
        [repo] => {
            paragraphs.push(format!("{repo} is shown only in this tab. It stays in Settings › Repositories and is hidden until you add it to another tab."))
        }
        [] => {}
        _ => paragraphs.push(format!(
            "{} are shown only in this tab. They stay in Settings › Repositories and are hidden until you add them to another tab.",
            join_with_and(&exclusive)
        )),
    }
    paragraphs
}

impl HjDesk {
    pub fn new(demo: bool, window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::open(demo, None, window, cx)
    }

    fn open(demo: bool, initial: Option<InitialSession>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.on_app_quit(Self::cancel_queued_reviews_on_quit).detach();
        let zoom_state_dir = initial
            .as_ref()
            .map(|initial| initial.state_dir.clone())
            .or_else(|| if demo { demo::cached_settings().map(|(_, dir)| dir) } else { Some(model::state_dir()) });
        let zoom_level = zoom_state_dir.as_deref().and_then(saved_zoom).unwrap_or_default();
        let theme = Theme::global_mut(cx);
        theme.mono_font_size = px(10.);
        theme.notification.placement = Anchor::BottomCenter;
        theme.notification.max_items = 2;
        set_zoom_metrics(zoom_level, window, theme);

        let filter = cx.new(|cx| InputState::new(window, cx).placeholder(FILTER_PLACEHOLDER));
        let filter_sub = cx.subscribe_in(&filter, window, |this, input, ev: &InputEvent, window, cx| {
            if matches!(ev, InputEvent::Change) {
                let value = input.read(cx).value();
                if this.ui.filter != value.as_ref() {
                    this.ui.filter = value.to_string();
                    this.rebuild(window, cx);
                }
            }
        });
        let activation = cx.observe_window_activation(window, |this, window, cx| {
            if window.is_window_active() {
                this.window_activated(window, cx);
            }
        });
        let work = WorkPane::new(zoom_state_dir.clone(), window, cx);
        work.focus.focus(window, cx);
        let mut desk = Self {
            tickets: TicketsPane::new(cx),
            work,
            pull_requests: PullRequestsPane::new(cx),
            worktrees: WorktreesPane::new(cx),
            graph: graph::GraphPane::new(cx),
            changes: changes::ChangesPane::new(cx),
            detail: DetailPane::new(cx),
            summary: SummaryPane::new(cx),
            menus: Menus::new(),
            pane_split: cx.new(|_| ResizableState::default()),
            pane_seen: [false; 4],
            pane_widths: [None; 4],
            git_log_view: git_logs::LogView::default(),
            git_log_watch: None,
            palette: None,
            snapshot: Arc::new(Snapshot::default()),
            ui: UiState::default(),
            session: None,
            toolbar: None,
            toolbar_branch: None,
            active_repos: BTreeMap::new(),
            last_repo_selection: None,
            filter,
            config_path: (!demo).then(Config::default_path),
            demo,
            pending_config: None,
            config_revision: 0,
            backend_revision: 0,
            session_revision: 0,
            refresh_queue: RefreshQueue::default(),
            detail_refresh: DetailRefresh::default(),
            _refresh_task: Task::ready(()),
            git_watch: None,
            draft_reads: BTreeMap::new(),
            #[cfg(test)]
            watch_in_test: initial.is_some(),
            cache_writes: Arc::default(),
            cache_write: None,
            herdr_cache_dirty: BTreeSet::new(),
            cached_config: None,
            cached_at: None,
            cached_desks: BTreeMap::new(),
            config_watch: None,
            #[cfg(test)]
            config_watch_input: None,
            herdr: None,
            inbox: inbox::NeedsYou::default(),
            reviews: reviews::Reviews::default(),
            #[cfg(test)]
            herdr_relinks: 0,
            deploy_task: None,
            deploy_timer: None,
            deploy_tries: 0,
            deploy_problem: None,
            deploy_state: Arc::default(),
            desk: None,
            desk_ui: BTreeMap::new(),
            desk_write: None,
            _subscriptions: [filter_sub, activation],
            last_update: None,
            updated_text: SharedString::default(),
            updated_warning: false,
            config_problem: None,
            blocked: None,
            zoom_level,
            zoom_touched: false,
            zoom_state_dir,
            zoom_task: None,
        };
        desk.refresh_queue.request(RefreshKind::Reload, cx.background_executor().now());
        desk.start_refresh(RefreshKind::Reload.into(), initial, window, cx);
        desk
    }

    fn loading(&self) -> bool {
        self.last_update.is_none() && self.cached_at.is_none() && self.config_problem.is_none()
    }

    #[cfg(test)]
    pub(crate) fn assert_first_snapshot(&self) {
        assert!(self.last_update.is_some(), "demo failed to load: {:?}", self.config_problem);
    }

    fn refresh(&mut self, kind: RefreshKind, window: &Window, cx: &mut Context<Self>) {
        let kind = if self.session.is_none() { RefreshKind::Reload } else { kind };
        self.queue_refresh(kind.into(), window, cx);
    }

    fn window_activated(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.session.is_none() {
            return;
        }
        self.refresh_activated_detail(window, cx);
        if let Some(link) = &self.herdr {
            link.refresh_spaces();
        }
        if self.last_update.or(self.cached_at).is_some_and(|last| time::now().saturating_sub(last) > 30) {
            self.refresh(RefreshKind::Keep, window, cx);
        } else {
            self.refresh_selected_draft(window, cx);
        }
    }

    fn refresh_with_detail(&mut self, kind: RefreshKind, window: &Window, cx: &mut Context<Self>) {
        self.detail_refresh.force = true;
        self.refresh(kind, window, cx);
    }

    fn queue_refresh(&mut self, request: RefreshRequest, window: &Window, cx: &mut Context<Self>) {
        // Keep dirtied repository IDs even when a queued full refresh subsumes a Git batch.
        if let RefreshRequest::Git(changed) = &request {
            self.detail_refresh.git.extend(changed.iter().cloned());
        }
        if let Some(request) = self.refresh_queue.request(request, cx.background_executor().now()) {
            self.start_refresh(request, None, window, cx);
            cx.notify();
        }
    }

    fn start_refresh(&mut self, request: RefreshRequest, initial: Option<InitialSession>, window: &Window, cx: &mut Context<Self>) {
        let kind = request.kind();
        let detail_refresh = std::mem::take(&mut self.detail_refresh);
        let path = self.config_path.clone();
        let session = self.session.clone();
        let previous = self.snapshot.clone();
        let revision = self.refresh_revision(kind);
        let demo = self.demo;
        let cold = session.is_none();
        let previous_state_dir = session.as_ref().map(|session| session.backend.state_dir.clone());
        let column_store = self.graph.column_store.clone();
        let pending = self.pending_config.clone();
        self._refresh_task = cx.spawn_in(window, async move |this, cx| {
            let loaded = if kind == RefreshKind::Reload {
                let mut previous = previous;
                let mut staged = None;
                let mut settings = pending.map(Ok);
                if cold {
                    let path = path.clone();
                    let fixture = initial.as_ref().map(|initial| (initial.config_path.clone(), initial.state_dir.clone()));
                    let (read, cached) = cx
                        .background_spawn(async move {
                            let settings = path.as_deref().map(read_settings);
                            let cached = if let Some(Ok(config)) = &settings {
                                Some((config.clone(), read_desks(config, &model::state_dir())))
                            } else {
                                fixture.or_else(demo::cached_settings).and_then(|(path, state_dir)| {
                                    let config = read_settings(&path).ok()?;
                                    let caches = read_desks(&config, &state_dir);
                                    Some((config, caches))
                                })
                            };
                            (settings, cached)
                        })
                        .await;
                    settings = read;
                    if let Some((config, (caches, feed))) = cached {
                        staged = Some(feed);
                        let current = this.update_in(cx, |this, window, cx| {
                            if this.config_revision == revision {
                                this.show_cached(config, caches, window, cx);
                            }
                            this.snapshot.clone()
                        });
                        let Ok(current) = current else { return };
                        previous = current;
                    }
                }
                // Provider setup may block on the keychain or a subprocess. Cached panes are already populated.
                let connected = if let Some(initial) = initial {
                    Ok(initial.connect.await)
                } else {
                    cx.background_spawn(async move { connect_session(path, demo, session, settings) }).await
                };
                match connected {
                    Ok(session) => {
                        let live = session.clone();
                        let (snapshot, deploy_state) = cx
                            .background_spawn(async move {
                                (read_snapshot(&RefreshKind::Reload.into(), &live, &previous, staged), DeployState::load(&live.backend.automation_state))
                            })
                            .await;
                        // The same state path keeps in-memory widths, including edits made during Reload.
                        let dir = &session.backend.state_dir;
                        let columns = if previous_state_dir.as_ref() == Some(dir) { None } else { Some(column_store.load(dir.clone()).await) };
                        Loaded { session: Some((session, deploy_state, columns)), snapshot: Ok(snapshot) }
                    }
                    Err(err) => Loaded { session: None, snapshot: Err(err) },
                }
            } else {
                let session = session.expect("refreshes require a session");
                let basis = request.clone();
                let snapshot = cx.background_spawn(async move { read_snapshot(&basis, &session, &previous, None) }).await;
                Loaded { session: None, snapshot: Ok(snapshot) }
            };
            let _ = this.update_in(cx, |this, window, cx| this.finish_refresh(request, revision, loaded, detail_refresh, window, cx));
        });
    }

    fn install_session(&mut self, session: Session, window: &mut Window, cx: &mut Context<Self>) {
        self.config_path = Some(session.backend.config_path.clone());
        if !session.config.deploys().any(|(_, _, rule)| rule.enabled) {
            self.deploy_problem = None;
        }
        if self.herdr.is_none() {
            self.herdr = Some(herdr_link::HerdrLink::start(session.backend.runner.clone(), window, cx));
        }
        let previous = self.desk().map(|desk| desk.name.clone());
        self.cached_config = None;
        self.cached_desks.clear();
        self.sync_view_agent_settings(&session.config);
        let state_dir = session.backend.state_dir.clone();
        let logs = session.backend.git.logs.clone();
        let first_session = self.session.is_none();
        self.session = Some(session);
        if first_session {
            self.watch_git_logs(logs, window, cx);
        }
        self.work.install_preference_dir(&state_dir);
        self.load_zoom(state_dir.clone(), window, cx);
        self.load_reviews(state_dir, window, cx);
        self.restore_desk(previous, self.desk.clone(), window, cx);
        self.show_desk_rules();
        self.session_revision = self.backend_revision;
        self.deploy_timer = None;
        self.deploy_tries = 0;
        self.config_problem = None;
        self.watch_git(window, cx);
    }

    fn show_cached(&mut self, config: Arc<Config>, mut caches: CachedDesks, window: &mut Window, cx: &mut Context<Self>) {
        for (name, cache) in &mut caches {
            self.seed_ticket_views(name, std::mem::take(&mut Arc::make_mut(&mut cache.data).ticket_views));
        }
        self.desk = chosen_desk(&config, self.desk.as_deref()).map(|desk| desk.name.clone());
        self.ui.work_visible_only = self.work.visible_only(self.desk.as_deref());
        self.cached_config = Some(config);
        self.cached_desks = caches;
        self.summary_cached();
        self.show_cached_desk();
        self.show_ticket_view(None, cx);
        self.rebuild(window, cx);
    }

    fn show_cached_desk(&mut self) {
        let cache = self.desk.as_ref().and_then(|name| self.cached_desks.get(name));
        self.cached_at = cache.map(|cache| cache.written_at);
        self.snapshot = cache.map(|cache| cache.data.clone()).unwrap_or_default();
        self.sync_inbox_merge_eligibility();
        self.update_fetch_time();
    }

    fn refresh_revision(&self, kind: RefreshKind) -> u64 {
        if kind == RefreshKind::Reload { self.config_revision } else { self.backend_revision }
    }

    fn finish_refresh(
        &mut self,
        request: RefreshRequest,
        revision: u64,
        loaded: Loaded,
        detail_refresh: DetailRefresh,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let kind = request.kind();
        if revision == self.refresh_revision(kind) {
            match loaded.snapshot {
                Ok(update) if matches!(request, RefreshRequest::Git(_)) => {
                    if detail_refresh.force {
                        self.detail.invalidate_source(window, cx);
                    } else {
                        self.invalidate_git_detail(&detail_refresh.git);
                    }
                    self.apply_git_changes(update, window, cx);
                }
                Ok(mut snapshot) => {
                    // Preserve the latest event-fed Herdr state, never the cold cache's terminals.
                    if self.herdr.is_some() {
                        snapshot.set_terminals(&self.snapshot.terminals);
                        snapshot.herdr_spaces.clone_from(&self.snapshot.herdr_spaces);
                        snapshot.herdr_error.clone_from(&self.snapshot.herdr_error);
                    }
                    let reloaded = loaded.session.is_some();
                    if let Some((session, deploy_state, columns)) = loaded.session {
                        let cold = self.session.is_none();
                        self.pending_config = None;
                        self.deploy_state = Arc::new(deploy_state);
                        if let Some(columns) = columns {
                            self.graph.install_columns(session.backend.state_dir.clone(), columns);
                        }
                        self.install_session(session, window, cx);
                        self.refresh_queue.request(RefreshKind::Fetch, cx.background_executor().now());
                        self.summary_connected_snapshot(&snapshot, cold);
                    } else {
                        // Feed work can finish after this Keep/Fetch captured its previous Snapshot.
                        snapshot.preserve_feed(&self.snapshot);
                    }
                    if detail_refresh.force || reloaded {
                        self.detail.invalidate_source(window, cx);
                    } else {
                        self.invalidate_git_detail(&detail_refresh.git);
                    }
                    self.install_snapshot(snapshot, reloaded, window, cx);
                    self.schedule_deploy(reloaded.then_some(Duration::from_secs(1)), window, cx);
                    if reloaded {
                        self.show_ticket_view(None, cx);
                        self.prefetch_tickets(window, cx);
                    }
                }
                Err(err) => {
                    self.pending_config = None;
                    self.config_problem = Some(format!("{err:#}"));
                }
            }
        } else {
            self.detail_refresh.force |= detail_refresh.force;
            self.detail_refresh.git.extend(detail_refresh.git);
            if kind == RefreshKind::Reload && revision >= self.backend_revision {
                // A View-only change does not restart work, but an already running
                // Reload must not replace the newer View settings with its old copy.
                self.refresh_queue.request(RefreshKind::Reload, cx.background_executor().now());
            }
        }
        self.watch_config(window, cx);
        if let Some(request) = self.refresh_queue.complete(cx.background_executor().now()) {
            self.start_refresh(request, None, window, cx);
        }
        self.pump_summary(window, cx);
        cx.notify();
    }

    fn notify_blocked(snapshot: &Snapshot, previously_blocked: &mut Option<BTreeSet<String>>, window: &mut Window, cx: &mut Context<Self>) {
        // A reconnect isn't evidence that a blocked agent became unblocked.
        if snapshot.herdr_error.is_none() {
            let mut blocked = BTreeSet::new();
            for terminal in snapshot.terminals.iter().filter(|terminal| terminal.is_agent() && terminal.status.as_deref() == Some("blocked")) {
                if blocked.insert(terminal.address.clone()) && previously_blocked.as_ref().is_some_and(|previous| !previous.contains(&terminal.address)) {
                    let agent = terminal.agent.as_deref().unwrap_or("Agent");
                    let branch = snapshot
                        .items
                        .iter()
                        .find(|item| item.agents.iter().any(|agent| agent.address == terminal.address))
                        .map_or_else(|| "Herdr".to_owned(), |item| item.title());
                    window.push_notification(Notification::warning(format!("{agent} is blocked in {branch}")), cx);
                }
            }
            *previously_blocked = Some(blocked);
        }
    }

    #[cfg(test)]
    fn apply_snapshot(&mut self, snapshot: Snapshot, window: &mut Window, cx: &mut Context<Self>) {
        self.install_snapshot(snapshot, false, window, cx);
    }

    fn install_snapshot(&mut self, mut snapshot: Snapshot, reloaded: bool, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(config) = self.presentation_config() {
            snapshot.preserve_ticket_details(config, &self.snapshot);
        }
        let dirty = self.session.as_ref().map_or_else(Vec::new, |session| {
            if reloaded {
                session.config.desks.iter().map(|desk| desk.name.clone()).collect()
            } else {
                self.snapshot.changed_desk_caches(&snapshot, &session.config)
            }
        });
        self.invalidate_replaced_detail_source(&snapshot);
        self.graph.invalidate(&self.snapshot, &snapshot);
        if let Some(session) = &self.session {
            session.backend.git.update_worktrees(&snapshot);
        }
        self.snapshot = Arc::new(snapshot);
        self.sync_inbox_merge_eligibility();
        self.refresh_review_worktrees(window, cx, |_, _| true);
        self.schedule_refresh_cache(dirty, cx);
        self.present_snapshot(window, cx);
        self.ensure_detail(window, cx);
    }

    fn apply_git_changes(&mut self, update: Snapshot, window: &mut Window, cx: &mut Context<Self>) {
        let changed: BTreeSet<_> = update.envs.iter().map(|env| env.id.clone()).collect();
        if changed.is_empty() {
            return;
        }
        self.graph.invalidate_git_changes(&self.snapshot, &update);
        let dirty = Arc::make_mut(&mut self.snapshot).splice_git_changes(update, &changed);
        if let Some(session) = &self.session {
            session.backend.git.update_worktrees(&self.snapshot);
        }
        let desks: Vec<_> = self
            .session
            .iter()
            .flat_map(|session| &session.config.desks)
            .filter(|desk| desk.repos.iter().any(|repo| dirty.contains(repo)))
            .map(|desk| desk.name.clone())
            .collect();
        self.schedule_refresh_cache(desks, cx);
        self.present_snapshot(window, cx);
        self.ensure_detail(window, cx);
    }

    fn present_snapshot(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.changes.sync_branch_tips(&self.snapshot);
        self.sync_needs_you(window, cx);
        self.update_deploy_waiting();
        self.apply_pending_reveal();
        self.last_update = Some(time::now());
        self.cached_at = None;
        self.update_fetch_time();
        self.rebuild(window, cx);
    }

    fn rebuild(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.sync_inbox_desk();
        self.summary_sync_desk();
        let contains_repo =
            |repo: &str| self.desk().zip(self.presentation_config()).is_some_and(|(desk, config)| config.repo(repo).is_some_and(|repo| repo.in_desk(desk)));
        let stale_selection = self.ui.selected.as_ref().and_then(|key| key.repo()).is_some_and(|repo| !contains_repo(repo));
        let stale_reveal = self.ui.reveal.as_ref().is_some_and(|(repo, _)| !contains_repo(repo));
        if stale_selection {
            self.ui.selected = None;
        }
        if stale_reveal {
            self.ui.reveal = None;
        }
        // A mixed action may reveal a ref that doesn't exist until its refresh lands.
        let mut revealed = None;
        if let Some((repo, rev)) = self.ui.reveal.clone() {
            let ref_section = self.snapshot.repos.iter().find(|data| data.id == repo).and_then(|data| {
                data.branches
                    .iter()
                    .find(|branch| branch.name == rev)
                    .map(|branch| match &branch.kind {
                        hj_desk_core::git::RefKind::Local => (SectionKind::Local, None, model::SelectionKind::Local),
                        hj_desk_core::git::RefKind::Remote { remote } => (SectionKind::Remote, Some(remote.as_str()), model::SelectionKind::RemoteBranch),
                    })
                    .or_else(|| data.tags.iter().any(|tag| tag.name == rev).then_some((SectionKind::Tags, None, model::SelectionKind::Tag)))
            });
            if ref_section.is_some() || self.snapshot.item(&repo, &rev).is_some() {
                self.ui.collapsed_repos.remove(&repo);
                if let Some((section, remote, _)) = ref_section {
                    self.ui.collapsed.remove(&section.key(&repo));
                    if let Some(remote) = remote {
                        self.ui.set_remote_expanded(&repo, remote, true);
                    }
                }
                if !self.ui.filter.is_empty() {
                    self.ui.filter.clear();
                    self.filter.update(cx, |filter, cx| filter.set_value("", window, cx));
                }
                let kind = ref_section.map_or(model::SelectionKind::Item, |(_, _, kind)| kind);
                self.reset_work_query_for_reveal(window, cx);
                revealed = Some(model::Selection::InRepo { repo, kind, name: rev });
            }
        }
        let rows = self.desk_work_rows();
        let did_reveal = revealed.is_some();
        if let Some(fallback) = revealed
            && let Some((repo, rev)) = self.ui.reveal.take()
        {
            // An explicit Reveal still opens Detail when its ref is outside
            // the installed Graph pages, without changing the Work scope.
            self.ui.selected = rows.iter().find(|row| row.ref_name() == Some((repo.as_str(), rev.as_str()))).and_then(Row::selection).or(Some(fallback));
        }
        let has_repos = self.desk().is_some_and(|desk| !desk.repos.is_empty());
        self.work.replace_rows(rows, &self.ui, &self.snapshot, has_repos);
        self.rebuild_pull_requests();
        self.rebuild_worktrees();
        self.rebuild_ticket_rows();
        if did_reveal {
            self.work.scroll_to_selected();
        }
        self.rebuild_toolbar();
        cx.notify();
    }

    fn repositories_empty_state(&self, id: &'static str, button: &'static str, focus: Option<&FocusHandle>, cx: &Context<Self>) -> impl IntoElement {
        let name = self.desk().map(|desk| desk.name.clone());
        let unavailable = self.config_path.is_none() || (name.is_some() && self.session.is_none());
        let message: SharedString = name.as_ref().map_or_else(|| "No repositories yet.".into(), |name| format!("No repository in {name}")).into();
        v_flex()
            .when_some(focus, |pane, focus| pane.track_focus(focus))
            .items_start()
            .p_3()
            .gap_2()
            .child(
                div()
                    .id(id)
                    .test_support()
                    .role(Role::Label)
                    .aria_label(message.clone())
                    .text_size(UI_FONT)
                    .text_color(cx.theme().muted_foreground)
                    .child(message),
            )
            .child(Button::new(button).small().outline().desk_label("Connect repositories").disabled(unavailable).on_click(cx.listener(
                move |desk, _, window, cx| {
                    if let Some(name) = &name {
                        desk.open_desk_connections(name, ConnectionFocus::Repositories, window, cx);
                    } else {
                        desk.open_settings(settings::Section::Repos, window, cx);
                    }
                },
            )))
    }

    fn filter_empty_state(&self, id: &'static str, clear_id: &'static str, prefix: &str, cx: &Context<Self>) -> impl IntoElement {
        let message: SharedString = format!("{prefix} “{}”", self.ui.filter.trim()).into();
        v_flex()
            .items_start()
            .p_3()
            .gap_2()
            .text_color(cx.theme().muted_foreground)
            .child(div().id(id).test_support().role(Role::Label).aria_label(message.clone()).child(message))
            .child(
                Button::new(clear_id)
                    .small()
                    .outline()
                    .desk_label("Clear filter")
                    .on_click(cx.listener(|this, _, window, cx| this.filter.update(cx, |filter, cx| filter.replace_all("", window, cx)))),
            )
    }

    fn apply_view_op(&mut self, repo: Option<&str>, op: ViewOp, window: &mut Window, cx: &mut Context<Self>) {
        match op {
            ViewOp::ShowPr { repo, id } => {
                if !self.show_pr_detail(repo, id, window, cx) {
                    self.action_error(format!("Pull request #{id} is no longer in the Snapshot"), window, cx);
                }
            }
            ViewOp::ShowTicket(key) => {
                let source = self.linked_ticket_source(&key).or_else(|| self.session.as_ref()?.backend.trackers.source_for_ticket(&key, None).ok());
                self.show_ticket_detail(key, source, window, cx);
            }
            op => {
                if let Some(repo) = repo {
                    self.apply_view(repo, op, window, cx);
                }
            }
        }
    }

    fn linked_ticket_source(&self, key: &TicketKey) -> Option<TrackerSource> {
        let desk = &self.desk()?.name;
        let matching = |ticket: &Ticket| ticket.source.as_ref().filter(|source| &ticket.key == key && &source.desk == desk).cloned();
        // A matching row in the active View is the strongest available context.
        // Without one, use a source only if the loaded Views in this Desk agree.
        let mut sources = self.tickets.all().iter().filter_map(matching).collect::<BTreeSet<_>>();
        if sources.is_empty() {
            for (source, view) in self.summary_views() {
                if &source.desk == desk {
                    sources.extend(view.tickets.iter().filter_map(matching));
                }
            }
        }
        if sources.len() == 1 { sources.pop_first() } else { None }
    }

    /// Graph and Changes operations stay scoped to a Repository.
    fn apply_view(&mut self, repo: &str, op: ViewOp, window: &mut Window, cx: &mut Context<Self>) {
        if let ViewOp::Diff { scope, file } = op {
            self.open_diff_view(repo, scope, file, window, cx);
            return;
        }
        self.ui.apply(repo, op);
        self.rebuild(window, cx);
        self.reload_detail(window, cx);
    }

    pub(super) fn active_repository(&self) -> Option<&RepoEnv> {
        let (desk, config) = self.desk().zip(self.presentation_config())?;
        let repository = |id: &str| {
            let repo = config.repo(id)?;
            self.snapshot.repo_env(id).filter(|env| env.path == repo.path)
        };
        self.active_repos
            .get(&desk.name)
            .filter(|id| desk.repos.contains(id))
            .and_then(|id| repository(id))
            .or_else(|| desk.repos.iter().find_map(|id| repository(id)))
    }

    fn repository_for_ticket(&self, key: &TicketKey) -> Option<&str> {
        let items = &self.snapshot.items;
        if let Some(repo) = self.active_repository()
            && first_ticket_item_in_repo(items, &repo.id, key).is_some()
        {
            return Some(&repo.id);
        }
        // Only a selection change can search other Repositories in the Desk.
        let desk = self.desk()?;
        items.iter().find(|item| item.tickets.contains(key) && desk.repos.contains(&item.repo)).map(|item| item.repo.as_str())
    }

    fn has_detail_selection(&self) -> bool {
        // Ticket and commit multi-selections both keep their focused row here.
        // Inactive pane highlights and already-loaded Detail content do not open it.
        self.ui.selected.is_some()
    }

    fn open_palette_with_selection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.parent_view_open() {
            self.open_palette(window, cx);
        }
    }

    fn focus_detail_or_graph(&self, window: &mut Window, cx: &mut Context<Self>) {
        let focus = if self.has_detail_selection() { &self.detail.focus } else { &self.graph.focus };
        focus.focus(window, cx);
    }

    fn clear_selection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.detail.pane_focus.contains_focused(window, cx) {
            let focus = match self.ui.selected.as_ref() {
                Some(model::Selection::Ticket(_) | model::Selection::TicketRow { .. }) => &self.tickets.focus,
                Some(model::Selection::InRepo { kind: model::SelectionKind::PullRequest, .. }) => &self.pull_requests.focus,
                Some(model::Selection::InRepo { kind: model::SelectionKind::Worktree, .. }) => {
                    if self.worktrees_collapsed() || !self.worktrees.has_rows() {
                        &self.worktrees.collapse_focus
                    } else {
                        &self.worktrees.focus
                    }
                }
                Some(model::Selection::InRepo { kind: model::SelectionKind::Commit, .. }) | None => &self.graph.focus,
                Some(model::Selection::InRepo { .. }) if self.work.selected_row().is_some() => &self.work.focus,
                Some(model::Selection::InRepo { .. }) => &self.graph.focus,
            };
            focus.focus(window, cx);
        }
        self.ui.selected = None;
        self.ui.reveal = None;
        self.graph.clear_selection();
        self.tickets.clear_selection();
        self.work.clear_selection();
        self.pull_requests.clear_selection();
        self.worktrees.clear_selection();
        self.detail.clear_selection(window);
        self.rebuild_toolbar();
        cx.notify();
    }

    fn rebuild_toolbar(&mut self) {
        if self.last_repo_selection != self.ui.selected {
            self.last_repo_selection.clone_from(&self.ui.selected);
            if let Some((desk, selection)) = self.desk().zip(self.ui.selected.as_ref()) {
                let repo = selection.repo().or_else(|| {
                    let (key, _) = selection.ticket_ref()?;
                    self.repository_for_ticket(key)
                });
                if let Some(repo) = repo.filter(|repo| desk.repos.iter().any(|id| id == repo)) {
                    self.active_repos.insert(desk.name.clone(), repo.to_owned());
                }
            }
        }
        let repo = self.active_repository();
        self.toolbar = repo.zip(self.session.as_ref()).map(|(repo, session)| {
            let env = self.snapshot.env(&session.config);
            let items = action::menu(&Target::Repo { repo: repo.id.clone() }, &env);
            let head = repo.head();
            let item = head.and_then(|head| self.snapshot.item(&repo.id, head));
            let (ahead, behind) = item.and_then(|item| item.local.as_ref()).map_or((0, 0), |branch| (branch.ahead, branch.behind));
            let pr = item.and_then(|item| {
                let pr = item.prs.iter().find(|pr| matches!(pr.state, PrState::Open | PrState::Draft))?;
                let target = Target::PullRequest { repo: repo.id.clone(), pr: pr.clone() };
                let item = action::menu(&target, &env).into_iter().find(|item| item.id.starts_with("open.url:"));
                Some((pr.id, target, item))
            });
            let previous = self.toolbar.as_ref().filter(|(id, _)| *id == repo.id).and_then(|(_, toolbar)| toolbar.checkout.as_ref());
            let checkout = self.snapshot.repos.iter().find(|data| data.id == repo.id).map(|data| ToolbarCheckout::for_repo(repo, &data.branches, previous));
            (repo.id.clone(), RepoToolbar { checkout, current_unavailable: repo.committed_head().err(), ahead, behind, items, pr })
        });
    }

    fn watch_config(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.config_watch.is_some() {
            return;
        }
        let Some(path) = self.config_path.clone() else { return };
        #[cfg(test)]
        let input = self.config_watch_input.clone();
        self.config_watch = Some(cx.spawn_in(window, async move |desk, cx| {
            loop {
                #[cfg(test)]
                if let Some(input) = &input {
                    if input.recv().await.is_err() {
                        break;
                    }
                } else {
                    // The GPUI test scheduler cannot be woken by the native watcher.
                    cx.background_executor().timer(Duration::from_secs(1)).await;
                }
                let watched = path.clone();
                #[cfg(not(test))]
                let (watch, settings) = cx.background_spawn(async move { (ConfigWatch::start(&watched), read_settings(&watched)) }).await;
                #[cfg(test)]
                let settings = cx.background_spawn(async move { read_settings(&watched) }).await;
                if desk.update_in(cx, |desk, window, cx| desk.config_changed(settings, window, cx)).is_err() {
                    break;
                }
                #[cfg(not(test))]
                {
                    let Ok(watch) = watch else { break };
                    if watch.changed().await.is_none() {
                        break;
                    }
                }
            }
        }));
    }

    fn check_settings(&self, window: &Window, cx: &Context<Self>) {
        let Some(path) = self.config_path.clone() else { return };
        cx.spawn_in(window, async move |desk, cx| {
            let settings = cx.background_spawn(async move { read_settings(&path) }).await;
            let _ = desk.update_in(cx, |desk, window, cx| desk.config_changed(settings, window, cx));
        })
        .detach();
    }

    fn watch_git(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.git_watch = None;
        #[cfg(test)]
        if !self.watch_in_test {
            return;
        }
        let Some(session) = &self.session else { return };
        // The live snapshot already covers all tabs; keep that read model current
        // even for an inactive tab, so switching never has to reload its rows.
        let config = &session.config;
        let repos: Vec<_> =
            config.repos.iter().filter(|repo| config.desks.iter().any(|desk| repo.in_desk(desk))).map(|repo| (repo.id.clone(), repo.path.clone())).collect();
        if repos.is_empty() {
            return;
        }
        let runner = session.backend.runner.clone();
        self.git_watch = Some(cx.spawn_in(window, async move |this, cx| {
            let Ok(watch) = cx.background_spawn(async move { GitWatch::start(runner.as_ref(), repos) }).await else { return };
            loop {
                #[cfg(not(test))]
                let Some(changed) = watch.changed().await else { break };
                // GPUI's simulated scheduler cannot accept a wake from an OS thread.
                #[cfg(test)]
                let changed = {
                    cx.background_executor().timer(Duration::from_millis(10)).await;
                    let Some(changed) = watch.try_changed() else { continue };
                    changed
                };
                if this.update_in(cx, |this, window, cx| this.git_changed(changed, window, cx)).is_err() {
                    break;
                }
            }
        }));
    }

    fn git_changed(&mut self, changed: Vec<RepoChanged>, window: &mut Window, cx: &mut Context<Self>) {
        if self.session.is_some() && !changed.is_empty() {
            let changed = changed.into_iter().map(|RepoChanged(id)| id).collect();
            self.reload_visible_changes_in(&changed, window, cx);
            self.refresh_review_worktrees(window, cx, |subject, _| changed.contains(&subject.repo));
            self.queue_refresh(RefreshRequest::Git(changed), window, cx);
        }
    }

    fn save_ticket_views(&mut self, desk: String, views: BTreeMap<String, Arc<model::TicketView>>, cx: &Context<Self>) {
        let Some(mut batch) = self.cache_batch() else { return };
        batch.mark_views(desk, views);
        self.enqueue_cache(batch, cx);
    }

    fn schedule_refresh_cache(&mut self, desks: Vec<String>, cx: &Context<Self>) {
        if self.session.is_some() {
            let mut dirty = std::mem::take(&mut self.herdr_cache_dirty);
            dirty.extend(desks);
            self.schedule_snapshot_cache(dirty.into_iter().collect(), cx);
        }
    }

    fn schedule_snapshot_cache(&mut self, desks: Vec<String>, cx: &Context<Self>) {
        if desks.is_empty() {
            return;
        }
        let Some(mut batch) = self.cache_batch() else { return };
        for desk in desks {
            batch.mark_snapshot(desk);
        }
        self.enqueue_cache(batch, cx);
    }

    fn cache_batch(&self) -> Option<CacheBatch> {
        let session = self.session.as_ref()?;
        Some(CacheBatch::new(session.backend.state_dir.clone(), session.config.clone(), self.snapshot.clone()))
    }

    fn enqueue_cache(&mut self, batch: CacheBatch, cx: &Context<Self>) {
        let queue = self.cache_writes.clone();
        if queue.lock().unwrap().enqueue(batch) {
            self.cache_write = Some(cx.background_spawn(async move { CacheWrites::drain(&queue) }));
        }
    }

    fn snapshot_time(&self) -> i64 {
        self.cached_at.or(self.last_update).unwrap_or_default()
    }

    fn update_fetch_time(&mut self) {
        self.updated_warning = self.snapshot.repos.iter().any(|repo| repo.error.is_some() || repo.pr_error.is_some());
        let Some(last_update) = self.cached_at.or(self.last_update) else {
            self.updated_text = SharedString::default();
            return;
        };
        let suffix = if self.cached_at.is_some() { " · cached" } else { "" };
        let clock = time::local_clock(last_update);
        self.updated_text = format!("Fetched {}{suffix}", clock.get(..5).unwrap_or(&clock)).into();
    }

    fn invalidate_backend_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.detail.invalidate_parent_source(window, cx);
        self.config_revision += 1;
        self.backend_revision = self.config_revision;
    }

    fn config_changed(&mut self, settings: SettingsRead, window: &mut Window, cx: &mut Context<Self>) {
        // The optimistic grouping save will read the file again at completion.
        if self.group_save_pending() {
            return;
        }
        match settings {
            Ok(config) if self.pending_config.is_none() && self.presentation_config() == Some(&config) => {
                if self.config_problem.take().is_some() {
                    cx.notify();
                }
            }
            Ok(config) if self.pending_config.as_ref() == Some(&config) => {}
            Ok(config) if self.apply_view_settings(&config, window, cx) || self.apply_summary_settings(&config, window, cx) => {}
            Ok(config) => {
                self.pending_config = Some(config);
                self.invalidate_backend_settings(window, cx);
                self.deploy_timer = None;
                self.refresh(RefreshKind::Reload, window, cx);
            }
            Err(error) => {
                if self.pending_config.take().is_some() {
                    self.invalidate_backend_settings(window, cx);
                }
                self.config_problem = Some(format!("{error:#}"));
                cx.notify();
            }
        }
    }

    fn apply_view_settings(&mut self, config: &Arc<Config>, window: &Window, cx: &mut Context<Self>) -> bool {
        let Some(session) = &mut self.session else { return false };
        if self.pending_config.is_some() || self.backend_revision != self.session_revision || session.config.desks.len() != config.desks.len() {
            return false;
        }
        // A View only needs the existing Tracker connections. Check that no other
        // settings changed before installing the new tab strip from the file event.
        let previous = session.config.clone();
        let mut views_only = (*previous).clone();
        for (old, new) in views_only.desks.iter_mut().zip(&config.desks) {
            old.views.clone_from(&new.views);
        }
        if views_only != **config {
            return false;
        }
        session.config = config.clone();
        self.config_revision += 1;
        self.config_problem = None;
        self.sync_view_settings(&previous, config, window, cx);
        true
    }

    fn presentation_config(&self) -> Option<&Arc<Config>> {
        self.session.as_ref().map(|session| &session.config).or(self.cached_config.as_ref())
    }

    /// The desk tab on screen.
    pub(super) fn desk(&self) -> Option<&Desk> {
        chosen_desk(self.presentation_config()?, self.desk.as_deref())
    }

    pub(super) fn switch_desk(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) {
        let previous = self.desk().map(|desk| desk.name.clone());
        if previous.as_deref() == Some(key) || self.presentation_config().is_none_or(|config| config.desk(key).is_none()) {
            return;
        }
        self.measure_ticket_paint(tickets::TicketPaint::Desk(key.to_owned()), window);
        self.restore_desk(previous, Some(key.to_owned()), window, cx);
        if self.session.is_none() {
            self.show_cached_desk();
        }
        self.show_desk_rules();
        self.show_ticket_view(None, cx);
        self.ensure_ticket_view(window, cx);
        self.rebuild(window, cx);
        self.work.scroll_to_selected();
        self.reload_detail(window, cx);
    }

    fn restore_desk(&mut self, previous: Option<String>, chosen: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let config = self.presentation_config().expect("a Desk needs loaded settings").clone();
        let next = chosen_desk(&config, chosen.as_deref()).map(|desk| desk.name.clone());
        if previous != next {
            self.detail.switch_desk(window, cx);
            if self.changes.active {
                self.close_changes(window, cx);
            }
            if matches!(self.menus.message, Some(menus::Status::Failed(_))) {
                self.menus.message = None;
            }
            let restored = next.as_ref().and_then(|key| self.desk_ui.remove(key)).unwrap_or_default();
            self.work.clear_selection();
            self.pull_requests.switch_desks(cx);
            self.worktrees.switch_desks();
            self.ui.filter = self.filter.read(cx).value().to_string();
            let outgoing = std::mem::replace(&mut self.ui, restored);
            self.last_repo_selection.clone_from(&self.ui.selected);
            if let Some(key) = previous.filter(|key| config.desk(key).is_some()) {
                self.desk_ui.insert(key, outgoing);
            }
            self.filter.update(cx, |filter, cx| filter.set_value(self.ui.filter.clone(), window, cx));
            self.work.set_filter_input(&self.ui.work_filter, window, cx);
        }
        self.desk_ui.retain(|key, _| config.desk(key).is_some());
        self.pull_requests.retain_desks(&config);
        self.active_repos.retain(|key, id| config.desk(key).zip(config.repo(id)).is_some_and(|(desk, repo)| repo.in_desk(desk)));
        self.desk = next;
        self.ui.work_visible_only = self.work.visible_only(self.desk.as_deref());
    }

    fn step_zoom(&mut self, delta: i8, window: &mut Window, cx: &mut Context<Self>) {
        self.zoom_touched = true;
        let next = self.zoom_level.saturating_add(delta).clamp(ZOOM_MIN_LEVEL, ZOOM_MAX_LEVEL);
        if next != self.zoom_level {
            self.apply_zoom(next, true, window, cx);
        }
    }

    fn reset_zoom(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.zoom_touched = true;
        if self.zoom_level != 0 {
            self.apply_zoom(0, true, window, cx);
        }
    }

    fn apply_zoom(&mut self, level: i8, persist: bool, window: &mut Window, cx: &mut Context<Self>) {
        let level = level.clamp(ZOOM_MIN_LEVEL, ZOOM_MAX_LEVEL);
        self.zoom_level = level;
        set_zoom_metrics(level, window, Theme::global_mut(cx));
        if persist && let Some(dir) = self.zoom_state_dir.clone() {
            self.zoom_task = Some(cx.background_spawn(async move {
                if let Err(error) = hj_desk_core::store::save(&dir, ZOOM_STATE, ZOOM_STATE_VERSION, &level) {
                    eprintln!("Could not save UI zoom: {error}");
                }
            }));
        }
        cx.notify();
    }

    fn load_zoom(&mut self, dir: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        if self.zoom_state_dir.as_ref() == Some(&dir) {
            return;
        }
        self.zoom_state_dir = Some(dir.clone());
        self.zoom_task = Some(cx.spawn_in(window, async move |this, cx| {
            let loaded = cx.background_spawn(async move { saved_zoom(&dir) }).await;
            if let Some(level) = loaded {
                let _ = this.update_in(cx, |desk, window, cx| {
                    if !desk.zoom_touched && desk.zoom_level != level {
                        desk.apply_zoom(level, false, window, cx);
                    }
                });
            }
        }));
    }

    fn step_desk(&mut self, delta: isize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(session) = &self.session else { return };
        let desks = &session.config.desks;
        if desks.len() < 2 {
            return;
        }
        let current = desks.iter().position(|desk| Some(desk.name.as_str()) == self.desk.as_deref()).unwrap_or(0);
        let key = desks[(current as isize + delta).rem_euclid(desks.len() as isize) as usize].name.clone();
        self.switch_desk(&key, window, cx);
    }

    pub(super) fn refresh_active_desk(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.summary_request_all();
        self.reload_visible_changes(window, cx);
        self.refresh_with_detail(RefreshKind::Fetch, window, cx);
        self.prefetch_tickets(window, cx);
    }

    pub(super) fn open_desk_connections(&mut self, key: &str, focus: ConnectionFocus, window: &mut Window, cx: &mut Context<Self>) {
        if self.session.as_ref().is_none_or(|session| session.config.desk(key).is_none()) {
            return;
        }
        self.open_settings_with_focus(Some(key.to_owned()), settings::Section::Connections, Some(focus), window, cx);
    }

    fn edit_desk_dialog(&mut self, close: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        if window.has_active_dialog(cx) || self.desk_write.is_some() {
            return;
        }
        let Some(base) = self.session.as_ref().map(|session| session.config.clone()) else { return };
        let (title, paragraphs) = if let Some(key) = &close {
            let Some(desk) = base.desk(key) else { return };
            (format!("Close tab {key}?"), close_desk_summary(&base, desk))
        } else {
            ("New Desk".into(), Vec::new())
        };
        let closing = close.is_some();
        let desk = cx.entity().downgrade();
        let view = cx.new(|cx: &mut Context<DeskForm>| {
            let (kind, input_subscription) = if let Some(key) = close {
                (DeskFormKind::Close(key), None)
            } else {
                let input = cx.new(|cx| InputState::new(window, cx).placeholder("Shop"));
                let subscription = cx.subscribe_in(&input, window, |form, _, event, window, cx| match event {
                    InputEvent::Change => {
                        form.problem = None;
                        cx.notify();
                    }
                    InputEvent::PressEnter { .. } => {
                        cx.stop_propagation();
                        form.submit(window, cx);
                    }
                    _ => {}
                });
                (DeskFormKind::Add(input), Some(subscription))
            };
            DeskForm { desk, base, kind, problem: None, saving: false, _input: input_subscription }
        });
        let cancel_focus = cx.focus_handle();
        let focus = match &view.read(cx).kind {
            DeskFormKind::Add(input) => input.read(cx).focus_handle(cx),
            DeskFormKind::Close(_) => cancel_focus.clone(),
        };
        window.open_dialog(cx, move |dialog, _, cx| {
            let form = view.read(cx);
            let saving = form.saving;
            let mut body = v_flex().gap_3().text_size(UI_FONT);
            match &form.kind {
                DeskFormKind::Add(input) => {
                    let muted = cx.theme().muted_foreground;
                    body = body.child(
                        v_flex()
                            .gap_1()
                            .child(div().id("desk-name-label").test_support().text_size(ROW_META_FONT).font_medium().text_color(muted).child("Desk name"))
                            .child(Input::new(input).id("desk-name").aria_label("Desk name").disabled(saving))
                            .child(
                                div().id("desk-name-help").test_support().text_size(ROW_META_FONT).text_color(muted).child("Give this desk a name, like Shop."),
                            ),
                    );
                }
                DeskFormKind::Close(_) => {
                    body = body.child(v_flex().gap_2().children(paragraphs.iter().enumerate().map(|(ix, paragraph)| {
                        div().id(("desk-close-description", ix)).test_support().role(Role::Label).aria_label(paragraph.clone()).child(paragraph.clone())
                    })));
                }
            }
            if let Some(problem) = &form.problem {
                body = body.child(
                    div().id("desk-problem").test_support().role(Role::Label).aria_label(problem.clone()).text_color(cx.theme().danger).child(problem.clone()),
                );
            }
            let cancel = view.clone();
            let submit = view.clone();
            let (cancel_id, submit_id) = if closing { ("desk-close-cancel", "desk-close-confirm") } else { ("desk-add-cancel", "desk-add-confirm") };
            dialog
                .title(title.clone())
                .w(px(if closing { 420. } else { 360. }))
                .overlay_closable(false)
                .close_button(false)
                .on_cancel(move |_, _, cx| !cancel.read(cx).saving)
                .child(body)
                .footer(
                    DialogFooter::new()
                        .child(
                            Button::new(cancel_id)
                                .desk_label("Cancel")
                                .outline()
                                .track_focus(&cancel_focus)
                                .disabled(saving)
                                .on_click(|_, window, cx| window.close_dialog(cx)),
                        )
                        .child(
                            Button::new(submit_id)
                                .loading(saving)
                                .disabled(saving)
                                .when(closing, |button| button.desk_label("Close tab").danger())
                                .when(!closing, |button| button.desk_label("Add tab").primary())
                                .on_click(move |_, window, cx| submit.update(cx, |form, cx| form.submit(window, cx))),
                        ),
                )
        });
        focus.focus(window, cx);
    }

    fn move_desk_tab(&mut self, key: &str, delta: isize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(base) = self.session.as_ref().map(|session| session.config.clone()) else { return };
        let Some(from) = base.desks.iter().position(|desk| desk.name == key) else { return };
        let Some(to) = from.checked_add_signed(delta).filter(|to| *to < base.desks.len()) else { return };
        let mut next = (*base).clone();
        next.desks.swap(from, to);
        self.save_desk_tabs(base, next, None, None, window, cx);
    }

    fn save_desk_tabs(
        &mut self,
        base: Arc<Config>,
        next: Config,
        selection: Option<String>,
        dialog: Option<WeakEntity<DeskForm>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.desk_write.is_some() {
            return false;
        }
        let Some(path) = self.config_path.clone() else { return false };
        let Some(session) = &self.session else { return false };
        let backend = session.backend.clone();
        self.desk_write = Some(cx.spawn_in(window, async move |desk, cx| {
            let written = cx
                .background_spawn(async move {
                    let saved = settings::persist_settings(&path, &base, &base, &next)?;
                    anyhow::ensure!(saved, "the settings file changed on disk. Reopen and try again.");
                    Ok::<_, anyhow::Error>(Session::new(next, backend))
                })
                .await;
            let _ = desk.update_in(cx, |desk, window, cx| {
                desk.desk_write = None;
                match written {
                    Ok(session) => {
                        let previous = desk.desk().map(|desk| desk.name.clone());
                        let chosen = selection.or_else(|| previous.clone());
                        desk.invalidate_backend_settings(window, cx);
                        desk.pending_config = None;
                        desk.session = Some(session);
                        desk.restore_desk(previous, chosen, window, cx);
                        desk.show_desk_rules();
                        desk.show_ticket_view(None, cx);
                        desk.rebuild(window, cx);
                        desk.reload_detail(window, cx);
                        if dialog.is_some() {
                            window.close_dialog(cx);
                        }
                        desk.refresh(RefreshKind::Reload, window, cx);
                    }
                    Err(error) => {
                        let message = format!("Could not save: {error:#}");
                        if let Some(dialog) = dialog {
                            let _ = dialog.update(cx, |form, cx| {
                                form.saving = false;
                                form.problem = Some(message);
                                cx.notify();
                            });
                        } else {
                            desk.action_error(message, window, cx);
                        }
                    }
                }
                cx.notify();
            });
        }));
        cx.notify();
        true
    }

    fn show_desk_rules(&mut self) {
        let desk = self.session.as_ref().and_then(|session| chosen_desk(&session.config, self.desk.as_deref()));
        self.menus.set_deploy_rules(desk);
    }

    fn schedule_deploy(&mut self, delay: Option<Duration>, window: &Window, cx: &mut Context<Self>) {
        let Some(session) = &self.session else { return };
        if self.deploy_task.is_some() || self.session_revision != self.backend_revision {
            return;
        }
        let mut prs = None;
        let pending = session.config.deploys().any(|(desk, project, rule)| {
            if !rule.enabled || !session.backend.slack.contains_key(&desk.name) || session.backend.trackers.in_tracker(&desk.name, &project.tracker).is_err() {
                return false;
            }
            // An unseen rule needs one baseline before a newly merged PR can become pending.
            !self.deploy_state.rules.contains(&automation::rule_key(&project.key, rule))
                || !automation::waiting(
                    &project.key,
                    rule,
                    prs.get_or_insert_with(|| {
                        self.snapshot.repos.iter().flat_map(|repo| repo.prs.iter().map(|pr| (repo.id.clone(), pr.clone()))).collect::<Vec<_>>()
                    }),
                    &self.deploy_state,
                )
                .is_empty()
        });
        if !pending {
            self.deploy_timer = None;
        } else if self.deploy_timer.is_none() {
            let delay = delay.unwrap_or_else(|| Duration::from_secs(session.config.poll_interval()));
            self.deploy_timer = Some(cx.spawn_in(window, async move |desk, cx| {
                cx.background_executor().timer(delay).await;
                let _ = desk.update_in(cx, |desk, window, cx| {
                    desk.deploy_timer = None;
                    desk.poll_deploy(window, cx);
                });
            }));
        }
    }

    fn poll_deploy(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.session_revision != self.backend_revision {
            return;
        }
        let Some(session) = self.session.clone() else { return };
        let config_revision = self.config_revision;
        let backend_revision = self.backend_revision;
        let last_try = self.deploy_tries >= 2;
        self.deploy_task = Some(cx.spawn_in(window, async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    // The timer and the filesystem event can arrive in either order.
                    let settings = read_settings(&session.backend.config_path);
                    if settings.as_ref().ok() != Some(&session.config) {
                        return Err(settings);
                    }
                    Ok(deploy::poll(&session.config, &session.backend, last_try))
                })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.deploy_task = None;
                match result {
                    Ok(report) => this.finish_deploy(report, this.backend_revision == backend_revision, last_try, window, cx),
                    Err(settings) if this.config_revision == config_revision => this.config_changed(settings, window, cx),
                    Err(_) => {}
                }
                this.schedule_deploy(None, window, cx);
            });
        }));
    }

    fn finish_deploy(&mut self, report: deploy::Report, current: bool, last_try: bool, window: &mut Window, cx: &mut Context<Self>) {
        let deploy::Report { rows, problem, state, moved_trackers, retry } = report;
        if current {
            self.deploy_tries = if retry { self.deploy_tries.saturating_add(1) } else { 0 };
            let problem = problem.map(SharedString::from);
            if problem != self.deploy_problem {
                self.deploy_problem = problem;
                cx.notify();
            }
            if *self.deploy_state != state {
                self.deploy_state = Arc::new(state);
                self.update_deploy_waiting();
                self.rebuild_ticket_rows();
                cx.notify();
            }
        }
        if !moved_trackers.is_empty() {
            let mut keys = BTreeSet::new();
            for row in rows.iter().filter(|row| row.outcome == deploy::Outcome::Moved) {
                keys.insert(row.key.as_str());
                self.menus.message = Some(menus::Status::Note(format!("{} → {}", row.key, row.to).into()));
            }
            let keys = keys.into_iter().collect::<Vec<_>>().join(", ");
            window.push_notification(Notification::success(format!("Deploy moved {keys}")), cx);
            self.invalidate_ticket_views(&moved_trackers, window, cx);
            self.refresh_with_detail(RefreshKind::Fetch, window, cx);
        }
        if current
            && last_try
            && let Some(error) = rows.iter().find_map(|row| match &row.outcome {
                deploy::Outcome::Failed(error) => Some(error),
                _ => None,
            })
        {
            let message: SharedString = format!("Deploy automation failed: {}", menus::headline(error)).into();
            self.menus.message = Some(menus::Status::Failed(message.clone()));
            // Deploy history keeps earlier failures; the persistent toast shows the latest one.
            struct LatestDeployFailure;
            window.push_notification(Notification::error(message).id::<LatestDeployFailure>().autohide(false), cx);
        }
        // Rows from an older revision still describe real effects; only its status and waiting state are stale.
        if !rows.is_empty() {
            self.append_deploy_rows(rows);
            cx.notify();
        }
    }

    fn update_deploy_waiting(&mut self) {
        let state = self.deploy_state.clone();
        self.rebuild_deploy_waiting(&state);
    }

    fn copy_branch_name(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let target = self.work.selected_row().and_then(|row| model::target(row, &self.snapshot));
        if let (Some(target), Some(session)) = (target, &self.session)
            && action::menu(&target, &self.snapshot.env(&session.config)).iter().any(|item| item.id == "copy.name" && item.disabled.is_none())
        {
            self.invoke(target, "copy.name", window, cx);
        } else {
            self.menus.message = Some(menus::Status::Note("Select a branch to copy its name".into()));
            cx.notify();
        }
    }

    fn live_agent_detail_changed(&self, next: &[hj_desk_core::herdr::Terminal]) -> bool {
        let dir = match self.work.selected_row() {
            Some(Row::Item { repo, branch }) => self.snapshot.item(repo, branch).and_then(|item| item.worktree_path()).map(PathBuf::as_path),
            Some(Row::Branch { branch, .. }) => branch.worktree.as_deref(),
            _ => match self.ui.selected.as_ref() {
                Some(model::Selection::InRepo { kind: model::SelectionKind::Worktree, name, .. }) => Some(Path::new(name)),
                _ => None,
            },
        };
        dir.is_some_and(|dir| {
            let here = |terminal: &&hj_desk_core::herdr::Terminal| terminal.is_agent() && terminal.state == "live" && terminal.is_in(dir);
            self.snapshot.terminals.iter().filter(here).ne(next.iter().filter(here))
        })
    }

    fn desk_add_button(&self, first: bool, cx: &mut Context<Self>) -> Button {
        let button = if first {
            Button::new("desk-add-first").accessibility_id("desk-add-first").desk_label("Add Desk").outline().small()
        } else {
            Button::new("desk-add").accessibility_id("desk-add").icon(IconName::Plus).ghost().xsmall().tooltip("New Desk").accessibility_label("New Desk")
        };
        button.disabled(self.session.is_none() || self.desk_write.is_some() || self.config_problem.is_some()).on_click(cx.listener(|this, _, window, cx| {
            cx.stop_propagation();
            this.edit_desk_dialog(None, window, cx);
        }))
    }

    fn render_desk_tabs(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let bar = TabBar::new("desk-tabs").folder().small().min_w_0().max_width(px(176.)).bg(cx.theme().transparent);
        let Some(session) = self.session.as_ref() else {
            let desks = &self.cached_config.as_ref()?.desks;
            let selected = desks.iter().position(|desk| Some(desk.name.as_str()) == self.desk.as_deref()).unwrap_or(0);
            return Some(
                bar.selected_index(selected)
                    .children(desks.iter().map(|desk| desk_tab_control(desk.name.clone().into())))
                    .on_click(cx.listener(|desk, index: &usize, window, cx| {
                        if let Some(name) = desk.cached_config.as_ref().and_then(|config| config.desks.get(*index)).map(|desk| desk.name.clone()) {
                            desk.switch_desk(&name, window, cx);
                        }
                    }))
                    .into_any_element(),
            );
        };
        let desks = &session.config.desks;
        if desks.is_empty() {
            return None;
        }
        let active = desks.iter().position(|desk| Some(desk.name.as_str()) == self.desk.as_deref()).unwrap_or(0);
        let mut bar = bar.selected_index(active);
        let writing = self.desk_write.is_some() || self.config_problem.is_some();
        let config = session.config.clone();
        let desk = cx.entity().downgrade();
        bar = bar.context_menu(move |ix, menu, _, _| {
            let Some(configured) = config.desks.get(ix) else { return menu };
            let item = |label, action: fn(&mut HjDesk, &str, &mut Window, &mut Context<HjDesk>)| {
                let desk = desk.clone();
                let key = configured.name.clone();
                PopupMenuItem::new(label).on_click(move |_, window, cx| {
                    let desk = desk.clone();
                    let key = key.clone();
                    window.defer(cx, move |window, cx| {
                        let _ = desk.update(cx, |desk, cx| action(desk, &key, window, cx));
                    });
                })
            };
            menu.item(item("Connections…", |desk, key, window, cx| desk.open_desk_connections(key, ConnectionFocus::Tracker, window, cx)))
                .item(item("Move left", |desk, key, window, cx| desk.move_desk_tab(key, -1, window, cx)).disabled(writing || ix == 0))
                .item(item("Move right", |desk, key, window, cx| desk.move_desk_tab(key, 1, window, cx)).disabled(writing || ix + 1 == config.desks.len()))
                .separator()
                .item(item("Close tab…", |desk, key, window, cx| desk.edit_desk_dialog(Some(key.to_owned()), window, cx)).danger().disabled(writing))
        });
        for (ix, desk) in desks.iter().enumerate() {
            let presentation = &session.desk_tabs[&desk.name];
            let key = presentation.title.clone();
            let tooltip = presentation.tooltip.clone();
            let needs = self.inbox.desk_counts(&desk.name);
            let label = if needs.total() > 0 { format!("{}, {}", presentation.label, needs.label(", ")).into() } else { presentation.label.clone() };
            let mut tab = desk_tab_control(key.clone()).aria_label(label).tooltip(move |window, cx| Tooltip::new(tooltip.clone()).build(window, cx));
            if let Some((id, problem)) = &presentation.mark {
                let theme = cx.theme();
                let problem = *problem;
                tab = tab.prefix(
                    div()
                        .id(id.clone())
                        .test_support()
                        .size(px(8.))
                        .rounded_full()
                        .when(problem, |mark| mark.bg(theme.danger))
                        .when(!problem, |mark| mark.border_1().border_color(theme.muted_foreground)),
                );
            }
            let suffix = h_flex().gap_1().when(needs.total() > 0, |suffix| suffix.child(inbox::count_badge(format!("desk-{key}-needs").into(), needs, cx)));
            if active == ix || needs.total() > 0 {
                let key = key.clone();
                tab = tab.suffix(suffix.when(active == ix, |suffix| {
                    suffix.child(
                        Button::new("desk-close")
                            .accessibility_id("desk-close")
                            .ghost()
                            .xsmall()
                            .size_4()
                            .icon(IconName::Close)
                            .tooltip("Close tab")
                            .accessibility_label("Close tab")
                            .disabled(writing)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                this.edit_desk_dialog(Some(key.to_string()), window, cx);
                            })),
                    )
                }));
            }
            bar = bar.child(tab.on_click(cx.listener(move |this, _, window, cx| this.switch_desk(&key, window, cx))));
        }
        Some(bar.into_any_element())
    }

    fn titlebar_desk_list(&self, cx: &Context<Self>) -> Option<impl IntoElement> {
        if self.session.as_ref()?.config.desks.is_empty() {
            return None;
        }
        let switch_desk = cx.weak_entity();
        Some(
            dropdown_trigger("titlebar-desk-list")
                .ghost()
                .xsmall()
                .icon(IconName::ChevronDown)
                .tooltip("All desk tabs")
                .accessibility_label("All desk tabs")
                .dropdown_menu_with_anchor(Anchor::TopLeft, move |popup, window, cx| {
                    let Some(desk) = switch_desk.upgrade() else { return popup };
                    let state = desk.read(cx);
                    let Some(session) = &state.session else { return popup };
                    let active = state.desk().map(|desk| desk.name.as_str());
                    session.config.desks.iter().fold(popup.scrollable(true).max_h(window.bounds().size.height - px(80.)), |popup, desk| {
                        let name = desk.name.clone();
                        let desk = switch_desk.clone();
                        popup.item(PopupMenuItem::new(name.clone()).checked(active == Some(name.as_str())).on_click(move |_, window, cx| {
                            let _ = desk.update(cx, |desk, cx| desk.switch_desk(&name, window, cx));
                        }))
                    })
                }),
        )
    }

    fn render_titlebar(&self, summary_open: bool, cx: &mut Context<Self>) -> TitleBar {
        let bell = self.render_needs_you_bell(cx);
        let accounts = self.desk().map_or_else(|| "Accounts".to_owned(), |desk| format!("Accounts for {}", desk.name));
        let profile = Button::new("titlebar-profile")
            .accessibility_id("titlebar-profile")
            .ghost()
            .small()
            .icon(IconName::CircleUser)
            .tooltip(accounts.clone())
            .accessibility_label(accounts)
            .disabled(self.session.is_none() || self.desk().is_none())
            .on_click(cx.listener(|this, _, window, cx| {
                if let Some(desk) = this.desk().map(|desk| desk.name.clone()) {
                    this.open_desk_connections(&desk, ConnectionFocus::Tracker, window, cx);
                }
            }));
        let tabs = self.render_desk_tabs(cx);
        let controls = h_flex().flex_none().child(self.desk_add_button(false, cx)).children(self.titlebar_desk_list(cx));
        TitleBar::new().h(TITLEBAR_H).child(
            h_flex()
                .id("desk-titlebar")
                .accessibility_id("desk-titlebar")
                .test_support()
                .role(Role::Group)
                .aria_label("Desk tabs and controls")
                .size_full()
                .min_w_0()
                .px_2()
                .gap_2()
                .children(tabs)
                .child(controls)
                .child(div().flex_1())
                .child(
                    h_flex()
                        .gap_1()
                        .flex_shrink_0()
                        .child(bell)
                        .child(
                            Button::new("desk-settings")
                                .accessibility_id("desk-settings")
                                .ghost()
                                .small()
                                .icon(IconName::Settings2)
                                .tooltip("Settings (⌘,)")
                                .accessibility_label("Settings")
                                .disabled(self.config_path.is_none() || self.cached_config.is_some())
                                .on_click(cx.listener(|this, _, window, cx| this.open_settings(settings::Section::Commit, window, cx))),
                        )
                        .child(profile)
                        .child(self.render_summary_toggle(summary_open, cx)),
                ),
        )
    }

    fn render_desk_empty(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let session = self.session.as_ref()?;
        let Some(desk) = self.desk() else {
            return Some(
                v_flex()
                    .id("desk-no-desks")
                    .test_support()
                    .size_full()
                    .items_center()
                    .justify_center()
                    .gap_3()
                    .child(div().text_size(UI_FONT).text_color(cx.theme().muted_foreground).child("No desk tabs"))
                    .child(self.desk_add_button(true, cx))
                    .into_any_element(),
            );
        };
        if !session.desk_tabs[&desk.name].needs_setup {
            return None;
        }
        let key = &desk.name;
        let rows = [
            ("tracker", "Jira", format!("Tickets, views and statuses of {key}."), "Connect Jira", ConnectionFocus::Tracker),
            (
                "repos",
                "Bitbucket or GitHub",
                format!("Repositories whose branches and pull requests belong to {key}."),
                "Connect repositories",
                ConnectionFocus::Repositories,
            ),
            ("slack", "Slack", format!("Deploy messages that move {key} tickets."), "Connect Slack", ConnectionFocus::Slack),
        ];
        let theme = cx.theme();
        let border = theme.border;
        let muted = theme.muted_foreground;
        let radius = theme.radius_lg;
        let card = v_flex()
            .id("desk-setup")
            .test_support()
            .w(px(480.))
            .gap_3()
            .child(div().text_size(UI_FONT).font_semibold().child(format!("Set up {key}")))
            .child(div().text_size(UI_FONT).text_color(muted).child("Connect what this tab works with. Each one is optional."))
            .children(rows.into_iter().map(|(id, title, description, button, focus)| {
                let key = key.clone();
                h_flex()
                    .id(SharedString::from(format!("desk-setup-{id}")))
                    .test_support()
                    .p_3()
                    .gap_3()
                    .border_1()
                    .border_color(border)
                    .rounded(radius)
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(div().id("desk-setup-provider").test_support().text_size(UI_FONT).font_medium().child(title))
                            .child(div().id("desk-setup-description").test_support().text_size(ROW_META_FONT).text_color(muted).child(description)),
                    )
                    .child(
                        Button::new(SharedString::from(format!("desk-setup-{id}-connect")))
                            .desk_label(button)
                            .small()
                            .outline()
                            .on_click(cx.listener(move |this, _, window, cx| this.open_desk_connections(&key, focus, window, cx))),
                    )
            }));
        Some(v_flex().size_full().items_center().justify_center().child(card).into_any_element())
    }

    fn choose_active_repository(&mut self, desk_name: &str, repo: &str, cx: &mut Context<Self>) {
        if self.desk().is_some_and(|desk| desk.name == desk_name && desk.repos.iter().any(|id| id == repo)) && self.snapshot.repo_env(repo).is_some() {
            self.active_repos.insert(desk_name.to_owned(), repo.to_owned());
            self.rebuild_toolbar();
            cx.notify();
        }
    }

    fn toolbar_repo_menu(&self, popup: PopupMenu, owner: &WeakEntity<Self>, cx: &App) -> PopupMenu {
        let Some((desk, session)) = self.desk().zip(self.session.as_ref()) else { return popup };
        desk.repos.iter().filter_map(|id| session.config.repo(id)).filter(|repo| self.snapshot.repo_env(&repo.id).is_some()).fold(popup, |popup, repo| {
            let id: SharedString = repo.id.clone().into();
            let row = if let Some(color) = repo_mark(desk, &id, cx) {
                let label = id.clone();
                PopupMenuItem::element(move |_, _| {
                    h_flex().min_w_0().gap_1().child(repo_mark_dot(color)).child(div().min_w_0().truncate().text_ellipsis_middle().child(label.clone()))
                })
                .accessibility_label(id.clone())
            } else {
                PopupMenuItem::new(id.clone())
            };
            let (id, desk_name, owner) = (repo.id.clone(), desk.name.clone(), owner.clone());
            let checked = self.toolbar.as_ref().is_some_and(|(current, _)| *current == id);
            popup.item(row.checked(checked).on_click(move |_, _, cx| {
                let _ = owner.update(cx, |this, cx| this.choose_active_repository(&desk_name, &id, cx));
            }))
        })
    }

    fn prepare_toolbar_branch_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((repo, checkout)) = self.toolbar.as_ref().and_then(|(repo, toolbar)| Some((repo, toolbar.checkout.as_ref()?))) else {
            self.toolbar_branch = None;
            return;
        };
        if self.toolbar_branch.as_ref().is_some_and(|picker| Arc::ptr_eq(&picker.checkout, checkout)) {
            return;
        }
        let picker = BranchPicker::for_checkout(repo, checkout, window, cx);
        let repo = repo.clone();
        let _selection = picker.on_select(window, cx, {
            let repo = repo.clone();
            move |desk, name, window, cx| desk.checkout_from_toolbar(&repo, name, window, cx)
        });
        self.toolbar_branch = Some(ToolbarBranchPicker { repo, checkout: checkout.clone(), picker, _selection });
    }

    fn checkout_from_toolbar(&mut self, repo: &str, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(checkout) = self.toolbar.as_ref().filter(|(active, _)| active == repo).and_then(|(_, toolbar)| toolbar.checkout.as_ref()) else { return };
        // The trigger reports HEAD, not a requested checkout that might still fail.
        if let Some(picker) = self.toolbar_branch.as_mut().filter(|picker| picker.repo == repo) {
            picker.picker.set_value(checkout.head.as_deref().unwrap_or("detached"), window, cx);
        }
        if checkout.head.as_deref() != Some(name)
            && let Some(target) = self.toolbar_branch_target(repo, name)
        {
            self.invoke(target, "branch.checkout", window, cx);
        }
    }

    fn toolbar_branch_target(&self, repo: &str, name: &str) -> Option<Target> {
        let picker = self.toolbar_branch.as_ref().filter(|picker| picker.repo == repo)?;
        let active = self.active_repository().filter(|active| active.id == repo && active.path == picker.checkout.path)?;
        model::Selection::InRepo { repo: active.id.clone(), kind: model::SelectionKind::Local, name: name.to_owned() }.branch_target(&self.snapshot)
    }

    fn fetch_all_repositories(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(desk) = self.desk().filter(|desk| desk.repos.len() > 1) else { return };
        self.fetch_repositories(desk.repos.clone(), window, cx);
    }

    fn toolbar_history_action(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        // The command palette also uses a kit dialog. Keep modal focus isolated even
        // when an overlay can dispatch a Desk action outside an Input context.
        if window.has_active_dialog(cx) || window.has_active_sheet(cx) {
            return;
        }
        if let Some((repo, _)) = self.toolbar.as_ref().filter(|(_, toolbar)| toolbar.items.iter().any(|item| item.id == id && item.disabled.is_none())) {
            self.invoke(Target::Repo { repo: repo.clone() }, id, window, cx);
        }
    }

    fn render_toolbar(&self, refreshing: bool, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let width = window.viewport_size().width;
        let more = width < px(760.);
        let show_actions_label = width >= px(880.);
        let theme = cx.theme();
        let desk = cx.weak_entity();
        let repo = self.toolbar.as_ref().map(|(id, _)| id.as_str());
        let repo_suffix = repo.filter(|_| self.desk().is_some_and(|desk| desk.repos.len() > 1));
        let option_fetch = window.modifiers().alt && repo_suffix.is_some();
        let target = repo.map(|repo| Target::Repo { repo: repo.to_owned() });
        let head = self.toolbar.as_ref().and_then(|(_, toolbar)| toolbar.checkout.as_ref()).and_then(|checkout| checkout.head.as_deref());
        let (ahead, behind) = self.toolbar.as_ref().map_or((0, 0), |(_, toolbar)| (toolbar.ahead, toolbar.behind));
        let lookup = |id: &str| self.toolbar.as_ref().and_then(|(_, toolbar)| toolbar.items.iter().find(|item| item.id == id));
        let command_button =
            |command: &ToolbarCommand, icon: Icon, count: u32, qualified| {
                let item = lookup(command.action);
                let label = command.label(item);
                let help = match command.action {
                    "repo.undo" | "repo.redo" if let Some(env) = repo.and_then(|id| self.snapshot.repo_env(id)) => {
                        let offer = if command.action == "repo.undo" { &env.undo.undo } else { &env.undo.redo };
                        match offer {
                            hj_desk_core::undo::Offer::Ready { plan, .. } => format!("{label} · {}", plan.effect()),
                            _ => label.to_string(),
                        }
                    }
                    "repo.fetch" => "Fetch (⌥-click: Fetch all repositories)".to_owned(),
                    PRIMARY_PULL if let Some(item) = item => item.label.clone(),
                    _ => label.to_string(),
                };
                let button = toolbar_glyph(Button::new(command.trigger).accessibility_id(command.trigger).ghost().small(), command.trigger, icon, 24., cx)
                    .when(count > 0, |this| {
                        // Keep the icon centred in the first 24px. Place the count
                        // 2px after the 14px glyph, including the kit's 4px gap.
                        this.w_auto()
                            .child(div().ml(px(-7.)).pr(px(5.)).flex_none().text_size(ROW_META_FONT).font_features(tabular_numbers()).child(count.to_string()))
                    });
                if option_fetch && command.action == "repo.fetch" {
                    // The Desk action is available even if the Active Repository has no remote.
                    return button
                        .accessibility_label("Fetch all repositories")
                        .tooltip("Fetch all repositories")
                        .on_click(cx.listener(|desk, _, window, cx| desk.fetch_all_repositories(window, cx)));
                }
                let unavailable = if repo.is_some() { "Action is no longer available" } else { "No repository" };
                toolbar_action_button(button, target.as_ref().zip(item), label, &help, qualified, unavailable, cx)
            };
        let repo_picker = dropdown_trigger("toolbar-repo")
            .ghost()
            .small()
            .min_w(px(72.))
            .max_w(px(144.))
            .flex_shrink_1()
            .dropdown_caret(true)
            .map(|picker| {
                if let Some(mark) = self.desk().zip(repo).and_then(|(desk, repo)| repo_mark(desk, repo, cx)) {
                    picker.child(repo_mark_dot(mark))
                } else {
                    picker.icon(IconName::Folder)
                }
            })
            .desk_label(repo.unwrap_or("No repository").to_owned())
            .accessibility_label(repo.map_or_else(|| "No repository".to_owned(), |id| format!("Repository {id}")))
            .tooltip(repo.map_or_else(|| "No repository".to_owned(), |id| format!("Repository {id}")))
            .disabled(repo.is_none())
            .dropdown_menu_with_anchor(Anchor::TopLeft, {
                let owner = desk.clone();
                move |popup, _, cx| {
                    let Some(desk) = owner.upgrade() else { return popup };
                    desk.read(cx).toolbar_repo_menu(popup, &owner, cx)
                }
            });
        let branch_picker = self.toolbar_branch.as_ref().map(|entry| entry.picker.toolbar(head, toolbar_icon(AssetIcon::GitBranch), cx));
        let unavailable = self.toolbar.as_ref().map_or(Some("No repository"), |(_, toolbar)| toolbar.current_unavailable);
        let current = toolbar_glyph(
            Button::new("toolbar-current").accessibility_id("toolbar-current").ghost().small(),
            "toolbar-current",
            Icon::default().data(include_bytes!("../../assets/current.svg")),
            24.,
            cx,
        )
        .accessibility_label("Current")
        .tooltip(format!("Current · {}", unavailable.unwrap_or("Show checked-out commit in Graph")))
        .disabled(unavailable.is_some())
        .on_click(cx.listener(|desk, _, window, cx| desk.show_current_commit(window, cx)));
        let pr_badge = self.toolbar.as_ref().and_then(|(_, toolbar)| toolbar.pr.as_ref()).map(|(number, target, item)| {
            let state = if matches!(target, Target::PullRequest { pr, .. } if pr.state == PrState::Draft) { "draft" } else { "open" };
            let label: SharedString = format!("Pull request #{number} · {state}").into();
            let button = Button::new("toolbar-pr")
                .accessibility_id("toolbar-pr")
                .ghost()
                .small()
                .compact()
                .child(div().text_size(ROW_META_FONT).font_features(tabular_numbers()).child(format!("#{number}")));
            toolbar_action_button(button, item.as_ref().map(|item| (target, item)), label.clone(), &label, None, "No link available", cx)
        });
        let pull_menu = toolbar_glyph(
            dropdown_trigger("toolbar-pull-menu").ghost().small().rounded_l_none(),
            "toolbar-pull-menu",
            Icon::new(IconName::ChevronDown).size(px(12.)),
            16.,
            cx,
        )
        .accessibility_label("Pull options")
        .tooltip(if repo.is_some() { "Pull options" } else { "Pull options · No repository" })
        .disabled(repo.is_none())
        .dropdown_menu_with_anchor(Anchor::TopLeft, {
            let owner = desk.clone();
            let target = target.clone();
            let items: Vec<_> = std::iter::once("repo.fetch").chain(action::PULLS.iter().map(|mode| mode.id)).filter_map(|id| lookup(id).cloned()).collect();
            let desk_name = self.desk().filter(|desk| desk.repos.len() > 1).map(|desk| desk.name.clone());
            move |mut popup, _, _| {
                let Some(target) = target.as_ref() else { return popup };
                for item in &items {
                    popup = popup.item(toolbar_menu_item(&item.id, &item.label, item.disabled.as_deref(), target.clone(), &owner));
                    if item.id == "repo.fetch"
                        && let Some(name) = desk_name.clone()
                    {
                        let owner = owner.clone();
                        popup = popup.item(PopupMenuItem::new("Fetch all repositories").on_click(move |_, window, cx| {
                            let _ = owner.update(cx, |desk, cx| {
                                if desk.desk().is_some_and(|desk| desk.name == name) {
                                    desk.fetch_all_repositories(window, cx);
                                }
                            });
                        }));
                    }
                }
                popup
            }
        });
        let divider = || div().mx_1().w(px(1.)).h_4().flex_none().bg(theme.border);
        let actions = toolbar_glyph(
            Button::new("toolbar-actions").accessibility_id("toolbar-actions").ghost().small(),
            "toolbar-actions",
            Icon::new(IconName::Search).size_3p5(),
            if show_actions_label { 66. } else { 24. },
            cx,
        )
        .when(show_actions_label, |button| button.child(div().id("toolbar-actions-label").test_support().text_size(UI_FONT).child("Actions")))
        .accessibility_label("Actions")
        .when(!self.parent_view_open(), |button| button.tooltip_with_action("Actions", &OpenPalette, Some("Desk")))
        .when(self.parent_view_open(), |button| button.disabled(true).tooltip("Go back to use selected Ticket actions"))
        .on_click(cx.listener(|desk, _, window, cx| desk.open_palette_with_selection(window, cx)));
        h_flex()
            .id("desk-toolbar-row")
            .accessibility_id("desk-toolbar-row")
            .test_support()
            .role(Role::Group)
            .aria_label("Repository toolbar")
            .w_full()
            .h(TOOLBAR_H)
            .px_2()
            .gap_1()
            .flex_shrink_0()
            .border_b_1()
            .border_color(theme.border)
            .child(repo_picker)
            .when_some(branch_picker, |row, picker| row.child(Icon::new(IconName::ChevronRight).size(px(12.)).text_color(theme.muted_foreground)).child(picker))
            .children(pr_badge)
            .child(divider())
            .child(current)
            .when(!more, |row| {
                row.children(TOOLBAR_HISTORY.iter().map(|command| command_button(command, toolbar_icon(command.icon), 0, None))).child(divider())
            })
            .child(command_button(
                &ToolbarCommand::new("toolbar-fetch", "repo.fetch", AssetIcon::ArrowDownToLine, "Fetch", None),
                toolbar_icon(AssetIcon::ArrowDownToLine),
                0,
                repo_suffix,
            ))
            .child(
                h_flex()
                    .flex_none()
                    .child(
                        command_button(
                            &ToolbarCommand::new("toolbar-pull", PRIMARY_PULL, AssetIcon::ArrowDown, "Pull", None),
                            Icon::new(IconName::ArrowDown).size_3p5(),
                            behind,
                            repo_suffix,
                        )
                        .rounded_r_none(),
                    )
                    .child(pull_menu),
            )
            .child(command_button(
                &ToolbarCommand::new("toolbar-push", "repo.push", AssetIcon::ArrowUp, "Push", None),
                Icon::new(IconName::ArrowUp).size_3p5(),
                ahead,
                repo_suffix,
            ))
            .child(divider())
            .map(|row| {
                if !more {
                    return row.children(TOOLBAR_BRANCH.iter().map(|command| command_button(command, toolbar_icon(command.icon), 0, repo_suffix)));
                }
                let more_menu =
                    toolbar_glyph(dropdown_trigger("toolbar-more").ghost().small(), "toolbar-more", Icon::new(IconName::Ellipsis).size_3p5(), 24., cx)
                        .accessibility_label("More")
                        .tooltip(if repo.is_some() { "More" } else { "More · No repository" })
                        .disabled(repo.is_none())
                        .dropdown_menu_with_anchor(Anchor::TopLeft, {
                            let items: Vec<_> =
                                TOOLBAR_HISTORY.iter().chain(&TOOLBAR_BRANCH).map(|command| (*command, lookup(command.action).cloned())).collect();
                            let target = target.clone();
                            let owner = desk.clone();
                            move |mut popup, _, _| {
                                let Some(target) = target.as_ref() else { return popup };
                                for (index, (command, item)) in items.iter().enumerate() {
                                    if index == TOOLBAR_HISTORY.len() {
                                        popup = popup.separator();
                                    }
                                    let reason = item.as_ref().map_or(Some("Action is not available"), |item| item.disabled.as_deref());
                                    popup = popup.item(
                                        toolbar_menu_item(command.action, &command.label(item.as_ref()), reason, target.clone(), &owner)
                                            .icon(toolbar_icon(command.icon)),
                                    );
                                }
                                popup
                            }
                        });
                row.child(more_menu)
            })
            .child(divider())
            .child(command_button(
                &ToolbarCommand::new("toolbar-terminal", "open.herdr", AssetIcon::SquareTerminal, "Open in Herdr", None),
                Icon::new(IconName::SquareTerminal).size_3p5(),
                0,
                repo_suffix,
            ))
            .child(div().flex_1().min_w_0())
            .child(actions)
            .child(
                div()
                    .id("toolbar-filter-field")
                    .w(px(200.))
                    .min_w(px(96.))
                    .flex_shrink(100.)
                    .tooltip(|window, cx| Tooltip::new(FILTER_LABEL).action(&FocusFilter, Some("Desk")).build(window, cx))
                    .child(
                        Input::new(&self.filter)
                            .id("desk-filter")
                            .accessibility_id("desk-filter")
                            .small()
                            .text_size(UI_FONT)
                            .cleanable(true)
                            .aria_label(FILTER_LABEL)
                            .w_full(),
                    ),
            )
            .child(
                Button::new("desk-refresh")
                    .accessibility_id("desk-refresh")
                    .ghost()
                    .small()
                    .icon(IconName::RefreshCw)
                    .tooltip_with_action("Refresh", &Refresh, Some("Desk"))
                    .accessibility_label("Refresh")
                    .loading(refreshing)
                    .disabled(refreshing)
                    .on_click(cx.listener(|this, _, window, cx| this.refresh_active_desk(window, cx))),
            )
    }

    fn render_updated(&self, refresh: Option<&'static str>, cx: &App) -> impl gpui_kit::Styled + IntoElement {
        let label = refresh.map(SharedString::from).unwrap_or_else(|| self.updated_text.clone());
        div()
            .id("desk-updated")
            .accessibility_id("desk-updated")
            .test_support()
            .role(Role::Label)
            .aria_label(label.clone())
            .when(refresh.is_none() && self.updated_warning, |text| text.text_color(cx.theme().warning))
            .child(label)
    }

    fn render_status(&self, action_status: Option<AnyElement>, refresh: Option<&'static str>, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let problem = self
            .config_problem
            .as_ref()
            .map(|err| format!("Settings: {err}"))
            .or_else(|| self.snapshot.herdr_error.as_ref().map(|err| format!("Herdr not reachable: {err}")))
            .or_else(|| self.deploy_problem.as_ref().map(|err| format!("Deploy watch: {err}")));
        let left = action_status.unwrap_or_else(|| {
            if let Some(menus::Status::Failed(failure)) = &self.menus.message {
                Button::new("menu-action-failed")
                    .accessibility_id("menu-action-failed")
                    .ghost()
                    .small()
                    .h(FOOTER_ICON_BUTTON_H)
                    .text_color(theme.danger)
                    .max_w_full()
                    .desk_label(failure.clone())
                    .tooltip("Open activity log")
                    .on_click(cx.listener(|this, _, _, cx| this.show_activity(cx)))
                    .into_any_element()
            } else if let Some(problem) = problem {
                div()
                    .id("desk-status-problem")
                    .accessibility_id("desk-status-problem")
                    .test_support()
                    .role(Role::Label)
                    .aria_label(problem.clone())
                    .truncate()
                    .text_color(theme.warning)
                    .child(problem)
                    .into_any_element()
            } else {
                let message =
                    self.menus.message.as_ref().map_or_else(|| if self.loading() { "Loading…".into() } else { "Ready".into() }, |status| status.text().clone());
                div()
                    .id("desk-status-message")
                    .accessibility_id("desk-status-message")
                    .test_support()
                    .role(Role::Label)
                    .aria_label(message.clone())
                    .truncate()
                    .text_color(theme.muted_foreground)
                    .child(message)
                    .into_any_element()
            }
        });
        let needs = self.desk().and_then(|desk| {
            let counts = self.inbox.desk_counts(&desk.name);
            (counts.total() > 0).then(|| {
                let label = format!("{} · {}", desk.name, counts.label(" · "));
                Button::new("desk-needs-you")
                    .accessibility_id("desk-needs-you")
                    .xsmall()
                    .h(CHIP_H)
                    .rounded(px(8.))
                    .max_w(px(248.))
                    .when(counts.has_blocked(), |button| button.warning())
                    .when(!counts.has_blocked(), |button| button.ghost())
                    .accessibility_label(label.clone())
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(ROW_META_FONT)
                            .font_features(tabular_numbers())
                            .when(counts.has_blocked(), |label| label.text_color(theme.foreground))
                            .child(label),
                    )
                    .tooltip("Needs you (⌘J)")
                    .on_click(cx.listener(|desk, _, window, cx| desk.set_needs_you_open(true, window, cx)))
            })
        });
        let zoom = (self.zoom_level != 0).then(|| {
            let pct = format!("{}%", (zoom_scale(self.zoom_level) * 100.).round() as i32);
            Button::new("desk-zoom-reset")
                .accessibility_id("desk-zoom-reset")
                .xsmall()
                .ghost()
                .h(CHIP_H)
                .px_1()
                .accessibility_label(format!("Zoom {pct}"))
                .child(div().text_size(ROW_META_FONT).font_features(tabular_numbers()).text_color(theme.muted_foreground).child(pct))
                .tooltip("Reset zoom (⌘0)")
                .on_click(cx.listener(|desk, _, window, cx| desk.reset_zoom(window, cx)))
        });
        div()
            .id("desk-status")
            .accessibility_id("desk-status")
            .test_support()
            .role(Role::Group)
            .aria_label("Desk status")
            .flex_none()
            .child(
                StatusBar::new().h(FOOTER_H).py_0().px_2().text_size(UI_FONT).left(left).right(
                    h_flex()
                        .gap_2()
                        .children(zoom)
                        .children(needs)
                        .child(self.render_activity_toggle(cx).size(FOOTER_ICON_BUTTON_H))
                        .children(self.render_ticket_view_age())
                        .child(self.render_updated(refresh, cx)),
                ),
            )
            .into_any_element()
    }
}

impl Render for HjDesk {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.prepare_toolbar_branch_picker(window, cx);
        self.mark_ticket_paint(window, cx);
        self.sync_graph(cx);
        let rem = window.rem_size();
        let viewport = window.bounds().size;
        let operation = self.render_git_operation(cx);
        let progress_height = if operation.is_some() { SECTION_HEADER_H.to_pixels(rem) } else { px(0.) };
        let pane_height = (viewport.height - (TITLEBAR_H + TOOLBAR_H + FOOTER_H).to_pixels(rem) - progress_height).max(px(0.));
        self.prepare_left_split(pane_height, rem, window, cx);
        let show_detail = self.has_detail_selection();
        let summary_open = self.summary_open(window);
        let docked = summary_open && viewport.width >= px(summary::DOCK_WIDTH);
        let overlay = summary_open && !docked;
        // Reserve the four minima first. Near the breakpoint, the split
        // handles share the remaining width instead of overflowing the Graph.
        let spare = (viewport.width - rem * 84.).max(px(0.));
        let summary_extra = (spare / 2.).min(rem * 10.);
        let summary_max = rem * 16. + summary_extra;
        let side_spare = spare - summary_extra;
        let left_default_extra = side_spare.min(rem * 2.);
        let detail_default_extra = (side_spare - left_default_extra).min(rem * 4.);
        let drag_spare = side_spare - left_default_extra - detail_default_extra;
        let left_max = if docked { rem * 20. + (left_default_extra + drag_spare * (8. / 22.)).min(rem * 10.) } else { rem * 30. };
        let detail_max = if docked { rem * 22. + (detail_default_extra + drag_spare * (14. / 22.)).min(rem * 18.) } else { rem * 40. };
        let left = (rem * 22.).min(left_max);
        let detail = (rem * 26.).min(detail_max);
        let summary_width = (rem * 18.).min(summary_max);
        let sizes = self.pane_split.read(cx).sizes().clone();
        for (ix, visible) in [true, true, show_detail, docked].into_iter().enumerate() {
            if visible && sizes.get(ix).is_some_and(|w| *w > px(0.)) {
                self.pane_widths[ix] = Some(sizes[ix]);
            }
        }
        // gpui-base 1.0's `shrink_to_container` records a shrunk placeholder into `panel.size`
        // when a panel that started hidden is revealed for the first time, overriding `size()`.
        let first_reveal = (show_detail && !self.pane_seen[2]) || (docked && !self.pane_seen[3]);
        if first_reveal && !sizes.is_empty() {
            self.pane_split.update(cx, |state, _| state.clear());
        }
        self.pane_seen = [true, true, self.pane_seen[2] || show_detail, self.pane_seen[3] || docked];
        let left = self.pane_widths[0].map(|w| w.clamp(rem * 20., left_max)).unwrap_or(left);
        let detail = self.pane_widths[2].map(|w| w.clamp(rem * 22., detail_max)).unwrap_or(detail);
        let summary_width = self.pane_widths[3].map(|w| w.clamp(rem * 16., summary_max)).unwrap_or(summary_width);
        let alt = window.modifiers().alt;
        let panes = if let Some(empty) = self.render_desk_empty(cx) {
            h_flex()
                .size_full()
                .child(div().flex_1().min_w_0().size_full().child(empty))
                .when(docked, |row| {
                    // The empty Desk uses a plain row, so there is no split handle here.
                    row.child(div().w(summary_width).h_full().flex_none().border_l_1().border_color(cx.theme().border).child(self.render_summary(false, cx)))
                })
                .into_any_element()
        } else {
            div()
                .id("desk-panes")
                .test_support()
                .size_full()
                .child(
                    h_resizable("desk-pane-split")
                        .with_state(&self.pane_split)
                        .child(
                            resizable_panel()
                                .size(left)
                                .size_range(rem * 20. ..left_max)
                                // Graph takes Detail's and Summary's freed width, not the left column.
                                .fixed()
                                .child(div().id("desk-left-column").test_support().size_full().child(self.render_left_column(pane_height, window, cx))),
                        )
                        .child(resizable_panel().size_range(rem * 26. ..rem * 200.).child(self.render_graph(window, cx)))
                        .child(
                            resizable_panel()
                                .size(detail)
                                .size_range(rem * 22. ..detail_max)
                                .when(docked, |panel| panel.fixed())
                                .visible(show_detail)
                                .when(show_detail, |panel| panel.child(self.render_detail(cx))),
                        )
                        .child(
                            resizable_panel()
                                .size(summary_width)
                                .size_range(rem * 16. ..summary_max)
                                .fixed()
                                .visible(docked)
                                .when(docked, |panel| panel.child(self.render_summary(false, cx))),
                        ),
                )
                .into_any_element()
        };
        let overlay = overlay.then(|| {
            div()
                .id("summary-overlay")
                .test_support()
                .absolute()
                .top_0()
                .bottom_0()
                .right_0()
                .w(px(320.))
                .max_w(gpui_kit::relative(0.85))
                .child(self.render_summary(true, cx))
        });
        // Arm the shared clock before sampling visibility so a boundary crossed
        // during this frame cannot leave the indicator hidden without a wakeup.
        let action_status = self.render_action_status(cx);
        let refresh = self.refresh_queue.shown(cx.background_executor().now());
        v_flex()
            .id("desk-root")
            .test_support()
            .key_context("Desk")
            .when(self.desk().is_some_and(|desk| desk.repos.len() > 1), |root| {
                root.on_modifiers_changed(cx.listener(move |_, event: &gpui_kit::ModifiersChangedEvent, _, cx| {
                    if event.modifiers.alt != alt {
                        cx.notify();
                    }
                }))
            })
            .size_full()
            .min_w_0()
            .min_h_0()
            .bg(cx.theme().background)
            .text_size(UI_FONT)
            .text_color(cx.theme().foreground)
            .on_action(cx.listener(|this, _: &Refresh, window, cx| this.refresh_active_desk(window, cx)))
            .on_action(cx.listener(|this, _: &NextDesk, window, cx| this.step_desk(1, window, cx)))
            .on_action(cx.listener(|this, _: &PreviousDesk, window, cx| this.step_desk(-1, window, cx)))
            .on_action(cx.listener(|this, _: &FocusFilter, window, cx| this.filter.read(cx).focus_handle(cx).focus(window, cx)))
            .on_action(cx.listener(|this, _: &FocusTickets, window, cx| this.tickets.focus.focus(window, cx)))
            .on_action(cx.listener(|this, _: &FocusWork, window, cx| this.work.focus.focus(window, cx)))
            .on_action(cx.listener(|this, _: &FocusDetail, window, cx| this.focus_detail_or_graph(window, cx)))
            .on_action(cx.listener(|this, _: &FocusGraph, window, cx| {
                if this.changes.active {
                    this.changes.focus.focus(window, cx);
                } else {
                    this.graph.focus.focus(window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &changes::Show, window, cx| this.show_changes(window, cx)))
            .on_action(cx.listener(|this, _: &summary::FocusSummary, window, cx| this.summary_focus(window, cx)))
            .on_action(cx.listener(|this, _: &summary::ToggleSummary, window, cx| this.summary_toggle(window, cx)))
            .on_action(cx.listener(|this, _: &OpenNeedsYou, window, cx| this.toggle_needs_you(window, cx)))
            .on_action(cx.listener(|this, _: &ToggleActivity, window, cx| this.toggle_activity(window, cx)))
            .on_action(cx.listener(|this, _: &OpenPalette, window, cx| this.open_palette_with_selection(window, cx)))
            .on_action(cx.listener(|this, _: &UndoRepository, window, cx| this.toolbar_history_action("repo.undo", window, cx)))
            .on_action(cx.listener(|this, _: &RedoRepository, window, cx| this.toolbar_history_action("repo.redo", window, cx)))
            .on_action(cx.listener(|this, _: &CopyBranchName, window, cx| this.copy_branch_name(window, cx)))
            .on_action(cx.listener(|this, _: &ZoomIn, window, cx| this.step_zoom(1, window, cx)))
            .on_action(cx.listener(|this, _: &ZoomOut, window, cx| this.step_zoom(-1, window, cx)))
            .on_action(cx.listener(|this, _: &ZoomReset, window, cx| this.reset_zoom(window, cx)))
            .on_action(cx.listener(|this, _: &settings::OpenSettings, window, cx| this.open_settings(settings::Section::Commit, window, cx)))
            .on_action(cx.listener(|this, _: &ExitFilter, window, cx| {
                if cx.stop_active_drag(window) {
                    return;
                }
                if this.summary_close_overlay(window, cx) {
                    return;
                }
                if this.tickets.focus.is_focused(window) && this.collapse_ticket_selection(window, cx) {
                    return;
                }
                if this.graph.focus.is_focused(window) && this.collapse_graph_selection(window, cx) {
                    return;
                }
                if this.filter.read(cx).focus_handle(cx).is_focused(window) {
                    this.filter.update(cx, |filter, cx| filter.set_value("", window, cx));
                    this.work.focus.focus(window, cx);
                } else {
                    cx.propagate();
                }
            }))
            .child(self.render_titlebar(summary_open, cx))
            .child(self.render_toolbar(refresh.is_some(), window, cx))
            .children(operation)
            .child(div().relative().flex_1().min_h_0().child(panes).children(overlay))
            .children(self.render_activity(cx))
            .child(self.render_status(action_status, refresh, cx))
            .children(self.render_action_popup())
    }
}
