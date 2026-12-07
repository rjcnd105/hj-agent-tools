//! A settings draft owns the editor controls; the session keeps using its installed Config until the file reloads.
use super::{ConnectionFocus, DeskButtonLabel, HjDesk, ROW_META_FONT, UI_FONT};
use crate::model::{Backend, RefreshKind, Snapshot};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, ElementExt as _, Icon, IconName, IndexPath, Selectable as _, Sizable as _, StyledExt as _, WindowExt as _,
    button::{Button, ButtonVariants as _},
    checkbox::Checkbox,
    dialog::DialogFooter,
    empty::{Empty, EmptyContent, EmptyDescription, EmptyHeader, EmptyTitle},
    h_flex,
    input::{Input, InputContentType, InputEvent, InputState, Textarea, TextareaState},
    list::ListItem,
    scroll::ScrollableElement as _,
    select::{SearchableVec, Select, SelectEvent, SelectItem, SelectState},
    spinner::Spinner,
    switch::Switch,
    tag::Tag,
    v_flex,
};
use gpui_kit::{
    AccessibleAction, AnyElement, App, AppContext as _, ClipboardItem, Context, Entity, EntityId, FocusHandle, Focusable as _, InteractiveElement as _,
    IntoElement, KeyBinding, ParentElement as _, PathPromptOptions, Render, RenderOnce, Role, ScrollHandle, SharedString, StatefulInteractiveElement as _,
    Styled as _, Subscription, Task, TestSupportExt as _, WeakEntity, Window, div, point, prelude::FluentBuilder as _, px,
};
use hj_desk_core::config::{Config, DeployRule, Desk, Editor, Project, Repo, ServerSpec, Tracker, View, id_from_name};
use hj_desk_core::ticket::{GroupBy, Status, TicketKey};
use hj_desk_core::workitem::{BranchNaming, branch_name_problem};
use hj_desk_core::{forge::ForgeRef, git};
use hj_desk_providers::connect::{self, Connection, Field as ConnectField, Service, State as ConnectionState, Typed};
use std::cell::OnceCell;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;

gpui_kit::actions!(settings, [OpenSettings, Previous, Next]);

const DISK_CHANGED: &str = "The settings file changed on disk. Saving overwrites that change.";

pub(super) fn init(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("cmd-,", OpenSettings, Some("Desk")),
        KeyBinding::new("up", Previous, Some("SettingsNav")),
        KeyBinding::new("down", Next, Some("SettingsNav")),
    ]);
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Section {
    Connections,
    #[default]
    Commit,
    Branch,
    Repos,
    Views,
    Automation,
    Editors,
}

impl Section {
    const SCOPED: [Self; 3] = [Self::Connections, Self::Views, Self::Automation];
    const GLOBAL: [Self; 4] = [Self::Commit, Self::Branch, Self::Repos, Self::Editors];
    pub(super) const ALL: [Self; 7] = [Self::Connections, Self::Views, Self::Automation, Self::Commit, Self::Branch, Self::Repos, Self::Editors];

    pub(super) fn scoped(self) -> bool {
        Self::SCOPED.contains(&self)
    }

    pub(super) fn title(self) -> &'static str {
        match self {
            Self::Connections => "Connections",
            Self::Commit => "Commit",
            Self::Branch => "Branch naming",
            Self::Repos => "Repositories",
            Self::Views => "Views",
            Self::Automation => "Automation",
            Self::Editors => "Editors",
        }
    }

    fn id(self) -> &'static str {
        match self {
            Self::Connections => "connections",
            Self::Commit => "commit",
            Self::Branch => "branch",
            Self::Repos => "repos",
            Self::Views => "views",
            Self::Automation => "automation",
            Self::Editors => "editors",
        }
    }
}

#[derive(Clone)]
pub(super) struct Pick {
    title: SharedString,
    value: SharedString,
}

impl Pick {
    pub(super) fn plain(value: impl Into<SharedString>) -> Self {
        let value = value.into();
        Self { title: value.clone(), value }
    }

    pub(super) fn named(title: impl Into<SharedString>, value: impl Into<SharedString>) -> Self {
        Self { title: title.into(), value: value.into() }
    }
}

impl SelectItem for Pick {
    type Value = SharedString;

    fn title(&self) -> SharedString {
        self.title.clone()
    }
    fn value(&self) -> &SharedString {
        &self.value
    }

    fn render(&self, _: &mut Window, _: &mut App) -> impl IntoElement {
        div()
            .id("settings-option")
            .test_support()
            .role(Role::ListBoxOption)
            .aria_label(self.title.clone())
            .child(self.title.clone())
            // Expose AXPress on the named option. The enclosing Kit list row
            // receives the bubbled click and owns selection and confirmation.
            .on_click(|_, _, _| {})
    }
}

type Picker = SelectState<SearchableVec<Pick>>;

struct Settings {
    owner: WeakEntity<HjDesk>,
    backend: Arc<Backend>,
    snapshot: Arc<Snapshot>,
    status_retry: BTreeSet<String>,
    connections: Vec<Connection>,
    connections_task: Option<Task<()>>,
    connection_edit: Option<ConnectionEdit>,
    connection_message: Option<ConnectionMessage>,
    connection_task: Option<Task<()>>,
    repo_add: Option<RepoAdd>,
    base: Arc<Config>,
    latest: Arc<Config>,
    path: PathBuf,
    /// Drafts for all tabs survive a picker change.
    desk: Option<String>,
    desks: Entity<Picker>,
    invalid_desks: BTreeSet<String>,
    _desk_select: Subscription,
    project: Option<String>,
    projects: Entity<Picker>,
    _project_select: Subscription,
    draft: Draft,
    review: OnceCell<Review>,
    external_change: bool,
    section: Section,
    repo: usize,
    view: usize,
    nav: FocusHandle,
    connection_buttons: BTreeMap<ConnectionTarget, FocusHandle>,
    connections_repos: FocusHandle,
    pane_scroll: ScrollHandle,
    pane_focus: Option<FocusHandle>,
    reveal_focus: bool,
    touched: BTreeSet<EntityId>,
    show_errors: bool,
    problem: Option<String>,
    saving: Option<Task<()>>,
    _observe_config: Subscription,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct ConnectionTarget {
    service: Service,
    tracker: Option<String>,
}

impl ConnectionTarget {
    fn default_for(service: Service) -> Self {
        Self { service, tracker: service.tracker_id().map(str::to_owned) }
    }

    fn for_tracker(id: &str, tracker: &Tracker) -> Self {
        let service = match tracker {
            Tracker::Jira { .. } => Service::Jira,
            Tracker::Linear { .. } => Service::Linear,
        };
        Self { service, tracker: Some(id.to_owned()) }
    }

    fn element_id(&self, suffix: &str) -> SharedString {
        let provider = self.service.name().to_ascii_lowercase();
        match self.tracker.as_deref() {
            Some(id) if Some(id) != self.service.tracker_id() => format!("settings-connect-{provider}-tracker-{id}{suffix}"),
            _ => format!("settings-connect-{provider}{suffix}"),
        }
        .into()
    }
}

struct ConnectForm {
    target: ConnectionTarget,
    fields: Vec<(ConnectField, Entity<InputState>, Subscription)>,
}

enum ConnectionEdit {
    Connect(ConnectForm),
    Disconnect(ConnectionTarget),
    Rename(Entity<InputState>),
}

struct ConnectionMessage {
    target: Option<ConnectionTarget>,
    error: bool,
    text: String,
}

enum ConnectionChange {
    Connect { target: ConnectionTarget, typed: Typed, repo: Option<ForgeRef> },
    Disconnect(ConnectionTarget),
    Rename(String),
}

impl ConnectionChange {
    fn target(&self) -> Option<&ConnectionTarget> {
        match self {
            Self::Connect { target, .. } | Self::Disconnect(target) => Some(target),
            Self::Rename(_) => None,
        }
    }
}

struct ConnectionUpdate {
    config: Option<Config>,
    renamed: Option<String>,
    text: String,
}

fn connect_field(field: ConnectField) -> (&'static str, &'static str, &'static str) {
    match field {
        ConnectField::Host => ("-host", "Host", "your-team.atlassian.net"),
        ConnectField::Workspace => ("-workspace", "Workspace URL key", "acme"),
        ConnectField::Email => ("-email", "Email", "you@company.com"),
        ConnectField::Token => ("-token", "Token", ""),
    }
}

type RepoProbe = Result<(PathBuf, Option<ForgeRef>), String>;

struct RepoAdd {
    path: Field,
    id: Field,
    probe: Option<(String, RepoProbe)>,
    task: Option<Task<()>>,
    choosing: Option<Task<()>>,
    error: Option<String>,
}

struct Draft {
    template: Field,
    instructions: Field,
    generator: Generator,
    custom: CommandField,
    push_after: bool,
    skip_hooks: bool,
    prefix: Field,
    separator: Field,
    slug_max: Field,
    branch_generator: Generator,
    repos: Vec<RepoDraft>,
    desks: BTreeMap<String, DeskDraft>,
    projects: BTreeMap<String, ProjectDraft>,
    poll_seconds: Field,
    editors: Vec<EditorDraft>,
}

struct DeskDraft {
    views: Vec<ViewDraft>,
    /// The repository ids the tab shows, as in [`Desk::repos`].
    repos: Vec<String>,
}

struct ProjectDraft {
    tracker: TrackerPicker,
    on_start: StatusDraft,
    on_pr_opened: StatusDraft,
    deploys: Vec<DeployDraft>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Generator {
    Off,
    Agent(usize),
    Custom,
}

impl Generator {
    /// The Agent whose one-shot form this command is, else Custom; Off when empty.
    fn of(agents: &[hj_desk_core::herdr::AgentSpec], argv: &[String]) -> Self {
        if argv.is_empty() { Self::Off } else { agents.iter().position(|agent| agent.oneshot == argv).map_or(Self::Custom, Self::Agent) }
    }
}

struct CommandField {
    input: Field,
    literal_argv: Option<Vec<String>>,
}

struct RepoDraft {
    source: Repo,
    worktree: bool,
    start_server: bool,
    command: CommandField,
    url: Field,
    port: Field,
    base: Field,
}

struct ViewDraft {
    saved: Option<View>,
    tracker: TrackerPicker,
    name: Field,
    query: Field,
    group_by: GroupBy,
}

struct TrackerPicker {
    picker: Entity<Picker>,
    _select: Subscription,
}

struct StatusDraft {
    field: Field,
    picker: Entity<Picker>,
    optional: bool,
    _select: Subscription,
}

#[derive(Clone, Copy)]
enum Workflow<'a> {
    Ready(&'a [Status]),
    Loading,
    Unavailable { reason: &'a str, retry: bool },
}

fn workflow_status<'a>(statuses: &'a [Status], value: &str) -> Option<&'a Status> {
    let value = value.trim();
    statuses.iter().find(|status| status.name == value).or_else(|| statuses.iter().find(|status| status.name.eq_ignore_ascii_case(value)))
}

struct DeployDraft {
    enabled: bool,
    repo: Option<String>,
    branch: Field,
    channel: Field,
    contains: Field,
    status: StatusDraft,
}

struct EditorDraft {
    name: String,
    enabled: bool,
    app: Field,
}

struct Field {
    original: SharedString,
    state: FieldState,
    _subscription: Subscription,
}

enum FieldState {
    Text(Entity<InputState>),
    Long(Entity<TextareaState>),
}

fn on_input(this: &mut Settings, entity: EntityId, event: &InputEvent, window: &mut Window, cx: &mut Context<Settings>) {
    match event {
        InputEvent::Blur => {
            this.touched.insert(entity);
            if this.repo_add.as_ref().is_some_and(|form| form.path.id() == entity && form.choosing.is_none()) {
                this.probe_repo(false, window, cx);
            }
            cx.notify();
        }
        InputEvent::Change => {
            if let Some(form) = this.repo_add.as_mut().filter(|form| form.path.id() == entity || form.id.id() == entity) {
                form.error = None;
                cx.notify();
                return;
            }
            this.draft_changed(cx);
        }
        InputEvent::PressEnter { secondary: true, .. } => this.save(window, cx),
        _ => {}
    }
}

impl Field {
    fn text(value: impl Into<SharedString>, placeholder: &'static str, window: &mut Window, cx: &mut Context<Settings>) -> Self {
        let original = value.into();
        let state = cx.new(|cx| InputState::new(window, cx).default_value(original.clone()).placeholder(placeholder));
        let subscription = cx.subscribe_in(&state, window, |this, input, event, window, cx| on_input(this, input.entity_id(), event, window, cx));
        Self { original, state: FieldState::Text(state), _subscription: subscription }
    }

    fn long(value: impl Into<SharedString>, placeholder: &'static str, lines: (usize, usize), window: &mut Window, cx: &mut Context<Settings>) -> Self {
        let original = value.into();
        let state = cx.new(|cx| TextareaState::new(window, cx).auto_grow(lines.0, lines.1).default_value(original.clone()).placeholder(placeholder));
        let subscription = cx.subscribe_in(&state, window, |this, input, event, window, cx| on_input(this, input.entity_id(), event, window, cx));
        Self { original, state: FieldState::Long(state), _subscription: subscription }
    }

    fn value(&self, cx: &App) -> String {
        match &self.state {
            FieldState::Text(input) => input.read(cx).value().to_string(),
            FieldState::Long(input) => input.read(cx).value().to_string(),
        }
    }

    fn set(&self, text: impl Into<SharedString>, window: &mut Window, cx: &mut App) {
        let FieldState::Text(input) = &self.state else { return };
        input.update(cx, |input, cx| input.set_value(text.into(), window, cx));
    }

    fn id(&self) -> EntityId {
        match &self.state {
            FieldState::Text(input) => input.entity_id(),
            FieldState::Long(input) => input.entity_id(),
        }
    }

    fn focus(&self, cx: &App) -> FocusHandle {
        match &self.state {
            FieldState::Text(input) => input.read(cx).focus_handle(cx),
            FieldState::Long(input) => input.read(cx).focus_handle(cx),
        }
    }
}

impl CommandField {
    fn new(argv: &[String], window: &mut Window, cx: &mut Context<Settings>) -> Self {
        let literal_argv = argv.iter().any(|arg| arg.is_empty() || arg.chars().any(char::is_whitespace)).then(|| argv.to_vec());
        Self { input: Field::text(argv.join(" "), "", window, cx), literal_argv }
    }

    fn argv(&self, cx: &App) -> Vec<String> {
        self.literal_argv.clone().unwrap_or_else(|| self.input.value(cx).split_whitespace().map(str::to_owned).collect())
    }
}

fn query_placeholder(tracker: Option<&Tracker>) -> &'static str {
    match tracker {
        Some(Tracker::Linear { .. }) => r#"JSON IssueFilter, e.g. {"assignee":{"isMe":{"eq":true}}}"#,
        Some(Tracker::Jira { .. }) => "JQL query",
        None => "Query",
    }
}

impl TrackerPicker {
    fn new(desk: &Desk, id: &str, query: Option<Entity<TextareaState>>, window: &mut Window, cx: &mut Context<Settings>) -> Self {
        let picks = Self::picks(desk);
        let selected = desk.trackers.iter().position(|entry| entry.id == id).map(IndexPath::new);
        let picker: Entity<Picker> = cx.new(|cx| SelectState::new(picks, selected, window, cx));
        let subscription = cx.subscribe_in(&picker, window, move |settings, _, event, window, cx| {
            if let SelectEvent::Confirm(Some(id)) = event {
                if let Some(query) = &query {
                    let placeholder = query_placeholder(settings.desk().tracker(id.as_ref()));
                    query.update(cx, |input, cx| input.set_placeholder(placeholder, window, cx));
                } else {
                    settings.sync_status_pickers(window, cx);
                }
                settings.draft_changed(cx);
            }
        });
        Self { picker, _select: subscription }
    }

    fn picks(desk: &Desk) -> SearchableVec<Pick> {
        SearchableVec::new(
            desk.trackers
                .iter()
                .map(|entry| Pick {
                    title: format!("{} · {} ({})", entry.tracker.name(), entry.tracker.site(), entry.id).into(),
                    value: entry.id.clone().into(),
                })
                .collect::<Vec<_>>(),
        )
    }

    fn id<'a>(&'a self, cx: &'a App) -> &'a str {
        self.picker.read(cx).selected_value().map_or("", SharedString::as_ref)
    }

    fn update(&self, desk: &Desk, fallback: &str, window: &mut Window, cx: &mut App) {
        self.picker.update(cx, |picker, cx| {
            picker.set_items(Self::picks(desk), window, cx);
            if picker.selected_value().is_none() {
                picker.set_selected_value(&SharedString::from(fallback.to_owned()), window, cx);
            }
        });
    }
}

impl ViewDraft {
    fn new(desk: &Desk, saved: Option<&View>, window: &mut Window, cx: &mut Context<Settings>) -> Self {
        let id = saved.map(|view| view.tracker.as_str()).or_else(|| desk.trackers.first().map(|entry| entry.id.as_str())).unwrap_or_default();
        let query = Field::long(saved.map(|view| view.query.clone()).unwrap_or_default(), query_placeholder(desk.tracker(id)), (2, 6), window, cx);
        let FieldState::Long(input) = &query.state else { unreachable!() };
        Self {
            saved: saved.cloned(),
            tracker: TrackerPicker::new(desk, id, Some(input.clone()), window, cx),
            name: Field::text(saved.map(|view| view.name.clone()).unwrap_or_default(), "Name", window, cx),
            query,
            group_by: saved.map_or(GroupBy::Status, |view| view.group_by),
        }
    }

    fn value(&self, cx: &App) -> View {
        let name = self.name.value(cx);
        View {
            id: self.saved.as_ref().map_or_else(|| id_from_name(&name), |view| view.id.clone()),
            name,
            tracker: self.tracker.id(cx).to_owned(),
            query: self.query.value(cx),
            group_by: self.group_by,
        }
    }
}

impl StatusDraft {
    fn new(value: &str, optional: bool, window: &mut Window, cx: &mut Context<Settings>) -> Self {
        let field = Field::text(value, "Status name", window, cx);
        let picker: Entity<Picker> = cx.new(|cx| SelectState::new(SearchableVec::new(Vec::new()), None, window, cx));
        let FieldState::Text(input) = &field.state else { unreachable!() };
        let input = input.clone();
        let subscription = cx.subscribe_in(&picker, window, move |settings, _, event, window, cx| {
            if let SelectEvent::Confirm(Some(value)) = event
                && input.read(cx).value().as_ref() != value.as_ref()
            {
                input.update(cx, |input, cx| input.set_value(value.clone(), window, cx));
                settings.draft_changed(cx);
            }
        });
        Self { field, picker, optional, _select: subscription }
    }

    fn refresh(&self, key: &str, workflow: Workflow<'_>, window: &mut Window, cx: &mut App) {
        let stored = self.field.value(cx);
        let mut picks = Vec::new();
        if self.optional {
            picks.push(Pick { title: "Off".into(), value: "".into() });
        }
        let selected = match workflow {
            Workflow::Ready(statuses) => {
                let at = if stored.trim().is_empty() {
                    self.optional.then_some(0)
                } else if let Some(status) = workflow_status(statuses, &stored) {
                    Some(picks.len() + statuses.iter().position(|candidate| candidate == status).unwrap())
                } else {
                    let at = picks.len();
                    picks.push(Pick { title: format!("{stored} (not in {key})").into(), value: stored.clone().into() });
                    Some(at)
                };
                picks.extend(statuses.iter().map(|status| Pick::plain(status.name.clone())));
                at
            }
            Workflow::Loading | Workflow::Unavailable { .. } => {
                if stored.trim().is_empty() {
                    self.optional.then_some(0)
                } else {
                    picks.push(Pick::plain(stored));
                    Some(picks.len() - 1)
                }
            }
        };
        self.picker.update(cx, |picker, cx| {
            picker.set_items(SearchableVec::new(picks), window, cx);
            picker.set_selected_index(selected.map(IndexPath::new), window, cx);
        });
    }
}

impl DeployDraft {
    fn new(rule: Option<&DeployRule>, window: &mut Window, cx: &mut Context<Settings>) -> Self {
        Self {
            enabled: rule.is_none_or(|rule| rule.enabled),
            repo: rule.and_then(|rule| rule.repo.clone()),
            branch: Field::text(rule.map(|rule| rule.branch.clone()).unwrap_or_default(), "", window, cx),
            channel: Field::text(rule.map(|rule| rule.channel.clone()).unwrap_or_default(), "C0123ABCD", window, cx),
            contains: Field::text(rule.map(|rule| rule.contains.clone()).unwrap_or_default(), "", window, cx),
            status: StatusDraft::new(rule.map_or("", |rule| rule.status.as_str()), false, window, cx),
        }
    }
}

impl DeskDraft {
    fn new(desk: &Desk, window: &mut Window, cx: &mut Context<Settings>) -> Self {
        Self { views: desk.views.iter().map(|view| ViewDraft::new(desk, Some(view), window, cx)).collect(), repos: desk.repos.clone() }
    }
}

impl ProjectDraft {
    fn new(desk: &Desk, project: &Project, window: &mut Window, cx: &mut Context<Settings>) -> Self {
        Self {
            tracker: TrackerPicker::new(desk, &project.tracker, None, window, cx),
            on_start: StatusDraft::new(project.on_start.as_deref().unwrap_or_default(), true, window, cx),
            on_pr_opened: StatusDraft::new(project.on_pr_opened.as_deref().unwrap_or_default(), true, window, cx),
            deploys: project.deploys.iter().map(|rule| DeployDraft::new(Some(rule), window, cx)).collect(),
        }
    }
}

impl RepoDraft {
    fn new(source: Repo, window: &mut Window, cx: &mut Context<Settings>) -> Self {
        let server = source.server.as_ref();
        Self {
            worktree: source.worktree,
            start_server: source.start_server,
            command: CommandField::new(server.map_or(&[], |server| &server.argv), window, cx),
            url: Field::text(server.map(|server| server.url.clone()).unwrap_or_default(), "http://localhost:{port}", window, cx),
            port: Field::text(server.map(|server| server.port.to_string()).unwrap_or_default(), "3000", window, cx),
            base: Field::text(source.base.clone().unwrap_or_default(), "Remote default branch", window, cx),
            source,
        }
    }
}

impl Draft {
    fn new(config: &Config, window: &mut Window, cx: &mut Context<Settings>) -> Self {
        let repos = config.repos.iter().map(|repo| RepoDraft::new(repo.clone(), window, cx)).collect();
        let mut editors = config
            .editors
            .iter()
            .map(|editor| EditorDraft { name: editor.name.clone(), enabled: true, app: Field::text(editor.app.clone(), "", window, cx) })
            .collect::<Vec<_>>();
        for (name, app) in [("Zed", "Zed Preview"), ("Cursor", "Cursor")] {
            if !editors.iter().any(|editor| editor.name == name) {
                editors.push(EditorDraft { name: name.into(), enabled: false, app: Field::text(app, "", window, cx) });
            }
        }
        let generator = Generator::of(&config.agents, &config.commit.generator);
        Self {
            template: Field::text(config.commit.template.clone(), "", window, cx),
            instructions: Field::long(config.commit.instructions.clone(), "Added to the generator prompt", (3, 8), window, cx),
            generator,
            custom: CommandField::new(&config.commit.generator, window, cx),
            push_after: config.commit.push_after,
            skip_hooks: config.commit.skip_hooks,
            prefix: Field::text(config.branch.prefix.clone(), "", window, cx),
            separator: Field::text(config.branch.separator.clone(), "", window, cx),
            slug_max: Field::text(config.branch.slug_max.to_string(), "", window, cx),
            branch_generator: Generator::of(&config.agents, &config.branch.generator),
            repos,
            desks: config.desks.iter().map(|desk| (desk.name.clone(), DeskDraft::new(desk, window, cx))).collect(),
            projects: config
                .desks
                .iter()
                .flat_map(|desk| desk.projects.iter().map(move |project| (desk, project)))
                .map(|(desk, project)| (project.key.clone(), ProjectDraft::new(desk, project, window, cx)))
                .collect(),
            poll_seconds: Field::text(config.poll_seconds.to_string(), "60", window, cx),
            editors,
        }
    }
}

struct Issue {
    desk: Option<String>,
    project: Option<String>,
    section: Section,
    index: Option<usize>,
    field: Option<(EntityId, FocusHandle)>,
    immediate: bool,
    reason: String,
}

struct Review {
    config: Config,
    issues: Vec<Issue>,
    branch_previews: [(String, Option<String>); 2],
    projects: BTreeMap<String, ProjectReview>,
    invalid_desks: BTreeSet<String>,
    dirty: bool,
}

struct ProjectReview {
    status_sentences: [String; 2],
    deploy_sentences: Vec<String>,
}

impl Review {
    fn issue(&mut self, section: Section, index: Option<usize>, field: Option<&Field>, reason: impl Into<String>, cx: &App) {
        self.dirty |= field.is_some_and(|field| field.value(cx) != field.original.as_ref());
        self.issues.push(Issue {
            desk: None,
            project: None,
            section,
            index,
            field: field.map(|field| (field.id(), field.focus(cx))),
            immediate: false,
            reason: reason.into(),
        });
    }
}

fn status_issue(key: &str, draft: &StatusDraft, workflow: Workflow<'_>, section: Section, index: Option<usize>, value: &str, cx: &App) -> Option<Issue> {
    let (reason, immediate) = if value.trim().is_empty() {
        if draft.optional {
            return None;
        }
        let reason = match workflow {
            Workflow::Ready(_) => "Pick the status to move to",
            Workflow::Unavailable { .. } => "Enter the status to move to",
            Workflow::Loading => return None,
        };
        (reason.to_owned(), false)
    } else if let Workflow::Ready(statuses) = workflow
        && workflow_status(statuses, value).is_none()
    {
        (format!("{value} is not a status of {key}. Pick another."), true)
    } else {
        return None;
    };
    let field = if matches!(workflow, Workflow::Unavailable { .. }) {
        (draft.field.id(), draft.field.focus(cx))
    } else {
        (draft.picker.entity_id(), draft.picker.read(cx).focus_handle(cx))
    };
    Some(Issue { desk: None, project: None, section, index, field: Some(field), immediate, reason })
}

fn display_status<'a>(workflow: Workflow<'a>, value: &'a str) -> &'a str {
    match workflow {
        Workflow::Ready(statuses) => workflow_status(statuses, value).map_or(value.trim(), |status| &status.name),
        _ => value.trim(),
    }
}

fn desk_picks(config: &Config, invalid: &BTreeSet<String>) -> SearchableVec<Pick> {
    SearchableVec::new(
        config
            .desks
            .iter()
            .map(|desk| {
                let mut pick = Pick::plain(desk.name.clone());
                if invalid.contains(&desk.name) {
                    pick.title = format!("{} (invalid)", desk.name).into();
                }
                pick
            })
            .collect::<Vec<_>>(),
    )
}

fn sentence_value<'a>(value: &'a str, blank: &'a str) -> &'a str {
    let value = value.trim();
    if value.is_empty() { blank } else { value }
}

pub(super) fn deploy_sentence(enabled: bool, key: &str, repo: Option<&str>, branch: &str, channel: &str, contains: &str, status: &str) -> String {
    let lead = if enabled { "When" } else { "Off — when" };
    let repo = sentence_value(repo.unwrap_or_default(), "any repo");
    let branch = sentence_value(branch, "‹branch›");
    let channel = channel.trim();
    let channel = sentence_value(channel.strip_prefix('#').unwrap_or(channel), "‹channel›");
    let contains = sentence_value(contains, "‹text›");
    let status = sentence_value(status, "‹status›");
    format!("{lead} a pull request merges into {branch} in {repo} and #{channel} says “{contains}”, move its {key} tickets to {status}.")
}

fn status_sentence(key: &str, start: bool, status: Option<&str>) -> String {
    match (start, status) {
        (true, Some(status)) => format!("When I take a {key} ticket, move it to {status}."),
        (true, None) => format!("When I take a {key} ticket, nothing moves."),
        (false, Some(status)) => format!("When I open a pull request, move its {key} tickets to {status}."),
        (false, None) => format!("When I open a pull request, {key} tickets do not move."),
    }
}

fn preview(naming: &BranchNaming) -> [String; 2] {
    let keys = [TicketKey::parse("ABC-12").unwrap(), TicketKey::parse("ABC-15").unwrap()];
    [naming.name(&keys[..1], "Password reset mail"), naming.name(&keys, "Password reset mail")]
}

fn bad_placeholder(text: &str) -> Option<String> {
    let mut text = text;
    while let Some((_, after_open)) = text.split_once('{') {
        let Some((name, rest)) = after_open.split_once('}') else {
            break;
        };
        if !matches!(name, "port" | "branch" | "slug" | "keys") {
            return Some(format!("Unknown placeholder {{{name}}}. Use {{port}}, {{branch}}, {{slug}} or {{keys}}."));
        }
        text = rest;
    }
    None
}

impl Settings {
    fn review(&self, cx: &App) -> &Review {
        self.review.get_or_init(|| self.validate(cx))
    }

    fn draft_changed(&mut self, cx: &mut Context<Self>) {
        self.review.take();
        cx.notify();
    }

    fn validate(&self, cx: &App) -> Review {
        #[cfg(test)]
        tests::VALIDATIONS.with(|count| count.set(count.get() + 1));

        let draft = &self.draft;
        let slug_max = draft.slug_max.value(cx).trim().parse::<usize>().ok().filter(|&count| count > 0);
        let branch = BranchNaming {
            prefix: draft.prefix.value(cx),
            separator: draft.separator.value(cx),
            slug_max: slug_max.unwrap_or(self.base.branch.slug_max),
            generator: match draft.branch_generator {
                Generator::Off => Vec::new(),
                Generator::Agent(index) => self.base.agents[index].oneshot.clone(),
                Generator::Custom => self.base.branch.generator.clone(),
            },
        };
        let branch_previews = preview(&branch).map(|name| {
            let problem = branch_name_problem(&name).map(|reason| format!("Not a valid branch name: {reason}"));
            (name, problem)
        });
        let mut review = Review {
            config: (*self.base).clone(),
            issues: Vec::new(),
            branch_previews,
            projects: BTreeMap::new(),
            invalid_desks: BTreeSet::new(),
            dirty: false,
        };
        let generator = match draft.generator {
            Generator::Off => Vec::new(),
            Generator::Agent(index) => self.base.agents[index].oneshot.clone(),
            Generator::Custom => {
                let argv = draft.custom.argv(cx);
                if argv.is_empty() {
                    review.issue(Section::Commit, None, Some(&draft.custom.input), "Enter a command, for example claude -p", cx);
                }
                argv
            }
        };
        let commit = &mut review.config.commit;
        commit.template = draft.template.value(cx);
        commit.instructions = draft.instructions.value(cx);
        commit.generator = generator;
        commit.push_after = draft.push_after;
        commit.skip_hooks = draft.skip_hooks;

        let invalid_prefix = review.branch_previews[0].1.is_some();
        if let Some(problem) = &review.branch_previews[0].1 {
            review.issue(Section::Branch, None, Some(&draft.prefix), problem.clone(), cx);
        }
        if branch.separator.is_empty() {
            review.issue(Section::Branch, None, Some(&draft.separator), "Enter a separator, for example ,", cx);
        } else if !invalid_prefix && let Some(problem) = &review.branch_previews[1].1 {
            review.issue(Section::Branch, None, Some(&draft.separator), problem.clone(), cx);
        }
        if slug_max.is_none() {
            review.issue(Section::Branch, None, Some(&draft.slug_max), "Enter a whole number, 1 or more", cx);
        }
        review.config.branch = branch;

        review.config.repos = draft.repos.iter().map(|repo| repo.source.clone()).collect();
        for (index, repo) in draft.repos.iter().enumerate() {
            let argv = repo.command.argv(cx);
            let url = repo.url.value(cx);
            let base = repo.base.value(cx);
            let port = repo.port.value(cx);
            let parsed_port = if port.trim().is_empty() { Some(3000) } else { port.trim().parse::<u16>().ok().filter(|&port| port > 0) };
            let mut err = |field, reason| review.issue(Section::Repos, Some(index), Some(field), reason, cx);
            if let Some(reason) = argv.iter().find_map(|value| bad_placeholder(value)) {
                err(&repo.command.input, reason);
            }
            if argv.is_empty() && !url.is_empty() {
                err(&repo.command.input, "Enter the command that starts the server".to_owned());
            } else if !argv.is_empty() && url.trim().is_empty() {
                err(&repo.url, "Enter the URL the server answers on".to_owned());
            } else if !url.is_empty() && !url.starts_with("http://") && !url.starts_with("https://") {
                err(&repo.url, "Start the URL with http:// or https://".to_owned());
            } else if let Some(reason) = bad_placeholder(&url) {
                err(&repo.url, reason);
            }
            if parsed_port.is_none() {
                err(&repo.port, "Enter a port from 1 to 65535".to_owned());
            }
            if !base.is_empty()
                && let Some(reason) = branch_name_problem(&base)
            {
                err(&repo.base, format!("Not a valid branch name: {reason}"));
            }
            let dest = &mut review.config.repos[index];
            dest.worktree = repo.worktree;
            dest.start_server = !argv.is_empty() && repo.start_server;
            dest.base = (!base.is_empty()).then_some(base);
            dest.server = (!argv.is_empty() || !url.is_empty()).then_some(ServerSpec { argv, url, port: parsed_port.unwrap_or(3000) });
        }

        let poll_seconds = draft.poll_seconds.value(cx);
        if let Some(seconds) = poll_seconds.trim().parse::<u64>().ok().filter(|&seconds| seconds >= 10) {
            review.config.poll_seconds = seconds;
        } else {
            review.issue(Section::Automation, None, Some(&draft.poll_seconds), "Enter a whole number, 10 or more", cx);
        }
        for desk in &self.base.desks {
            self.validate_desk(desk, &draft.desks[&desk.name], &mut review, cx);
            for project in &desk.projects {
                self.validate_project(&desk.name, &project.key, &draft.projects[&project.key], &mut review, cx);
            }
        }
        review.config.editors = draft
            .editors
            .iter()
            .filter(|editor| editor.enabled)
            .map(|editor| {
                let app = editor.app.value(cx);
                if app.trim().is_empty() {
                    review.issue(Section::Editors, None, Some(&editor.app), "Enter the app name", cx);
                }
                Editor { name: editor.name.clone(), app }
            })
            .collect();
        review.dirty |= review.config != *self.base;
        review.invalid_desks.extend(review.issues.iter().filter_map(|issue| issue.desk.clone()));
        review
    }

    fn validate_desk(&self, saved: &Desk, draft: &DeskDraft, review: &mut Review, cx: &App) {
        let issue_start = review.issues.len();
        let mut views: Vec<_> = draft.views.iter().map(|view| view.value(cx)).collect();
        let mut id_counts = HashMap::with_capacity(views.len());
        for (draft, view) in draft.views.iter().zip(&views) {
            if draft.saved.is_some() {
                *id_counts.entry(view.id.clone()).or_insert(0usize) += 1;
            }
        }
        // Reserve saved ids first. Resume numbering for each base instead of re-scanning used ids.
        let mut next_suffix = HashMap::new();
        for (draft, view) in draft.views.iter().zip(&mut views) {
            if draft.saved.is_none() {
                if id_counts.contains_key(&view.id) {
                    let suffix = next_suffix.entry(view.id.clone()).or_insert(2usize);
                    while let Some(next) = suffix.checked_add(1) {
                        let candidate = format!("{}-{suffix}", view.id);
                        *suffix = next;
                        if !id_counts.contains_key(&candidate) {
                            view.id = candidate;
                            break;
                        }
                    }
                }
                *id_counts.entry(view.id.clone()).or_insert(0) += 1;
            }
        }
        for (index, (draft, view)) in draft.views.iter().zip(&views).enumerate() {
            let mut err = |field, reason| review.issue(Section::Views, Some(index), Some(field), reason, cx);
            if view.name.trim().is_empty() {
                err(&draft.name, "Enter a name".to_owned());
            } else if id_counts[view.id.as_str()] > 1 {
                err(&draft.name, format!("Another view already uses the id {}. Change the name.", view.id));
            }
            // A saved empty query is the tracker's "everything"; only a newly emptied one is a slip.
            let untouched = draft.saved.as_ref().is_some_and(|saved| saved.query == view.query);
            if view.query.trim().is_empty() && !untouched {
                err(&draft.query, "Enter a query".to_owned());
            } else if matches!(saved.tracker(&view.tracker), Some(Tracker::Linear { .. }))
                && !view.query.trim().is_empty()
                && !serde_json::from_str::<serde_json::Value>(&view.query).is_ok_and(|value| value.is_object())
            {
                err(&draft.query, "Enter a JSON IssueFilter object".to_owned());
            }
        }

        let repos = draft.repos.iter().filter(|id| review.config.repo(id).is_some()).cloned().collect();
        let desk = review.config.desk_mut(&saved.name).expect("drafts belong to base desks");
        desk.views = views;
        desk.repos = repos;
        for issue in &mut review.issues[issue_start..] {
            issue.desk = Some(saved.name.clone());
        }
    }

    fn validate_project(&self, desk: &str, key: &str, draft: &ProjectDraft, review: &mut Review, cx: &App) {
        let issue_start = review.issues.len();
        let workflow = self.workflow(key, cx);
        let mut target_status = |rule: &StatusDraft, start| {
            let value = rule.field.value(cx);
            let issue = status_issue(key, rule, workflow, Section::Automation, None, &value, cx);
            review.issues.extend(issue);
            let value = (!value.trim().is_empty()).then_some(value);
            let sentence = status_sentence(key, start, value.as_deref().map(|value| display_status(workflow, value)));
            (value, sentence)
        };
        let (on_start, start_sentence) = target_status(&draft.on_start, true);
        let (on_pr_opened, pr_sentence) = target_status(&draft.on_pr_opened, false);
        let status_sentences = [start_sentence, pr_sentence];
        let mut deploy_sentences = Vec::with_capacity(draft.deploys.len());
        let deploys: Vec<_> = draft
            .deploys
            .iter()
            .enumerate()
            .map(|(index, rule)| {
                let branch = rule.branch.value(cx);
                let channel = rule.channel.value(cx);
                let contains = rule.contains.value(cx);
                let status = rule.status.field.value(cx);
                deploy_sentences.push(deploy_sentence(
                    rule.enabled,
                    key,
                    rule.repo.as_deref(),
                    &branch,
                    &channel,
                    &contains,
                    display_status(workflow, &status),
                ));
                if let Some(repo) = &rule.repo
                    && !review.config.repo(repo).is_some_and(|repo| repo.in_project(key))
                {
                    review.issue(Section::Automation, Some(index), None, format!("Repository {repo} is not in this Desk. Pick another."), cx);
                }
                let mut err = |field, reason| review.issue(Section::Automation, Some(index), Some(field), reason, cx);
                if branch.trim().is_empty() {
                    err(&rule.branch, "Enter the branch pull requests are merged into".to_owned());
                } else if let Some(reason) = branch_name_problem(&branch) {
                    err(&rule.branch, format!("Not a valid branch name: {reason}"));
                }
                if channel.is_empty() || channel.starts_with('#') || channel.chars().any(char::is_whitespace) {
                    err(&rule.channel, "Use the channel ID, not its name. In Slack: channel details, at the bottom.".to_owned());
                }
                if contains.trim().is_empty() {
                    err(&rule.contains, "Enter text the deploy message contains".to_owned());
                }
                review.issues.extend(status_issue(key, &rule.status, workflow, Section::Automation, Some(index), &status, cx));
                DeployRule { enabled: rule.enabled, repo: rule.repo.clone(), branch, channel, contains, status }
            })
            .collect();
        let project = review.config.project_mut(key).expect("drafts belong to base projects");
        project.tracker = draft.tracker.id(cx).to_owned();
        project.on_start = on_start;
        project.on_pr_opened = on_pr_opened;
        project.deploys = deploys;
        review.projects.insert(key.to_owned(), ProjectReview { status_sentences, deploy_sentences });
        for issue in &mut review.issues[issue_start..] {
            issue.desk = Some(desk.to_owned());
            issue.project = Some(key.to_owned());
        }
    }

    fn project_problem(&self, key: &str) -> Option<&str> {
        self.snapshot
            .status_problems
            .get(key)
            .map(String::as_str)
            .or_else(|| self.base.desk_of(key).and_then(|desk| self.backend.trackers.problem_for(&desk.name, &desk.project(key)?.tracker)))
    }

    fn tracker_problem(&self, desk: &Desk, id: &str) -> Option<&str> {
        self.backend.trackers.problem_for(&desk.name, id).or_else(|| {
            desk.projects.iter().filter(|project| project.tracker == id).find_map(|project| self.snapshot.status_problems.get(&project.key).map(String::as_str))
        })
    }

    fn workflow(&self, key: &str, cx: &App) -> Workflow<'_> {
        let Some(project) = self.base.project(key).filter(|project| !project.tracker.is_empty()) else {
            return Workflow::Unavailable { reason: "no tracker is connected", retry: false };
        };
        if self.draft.projects[key].tracker.id(cx) != project.tracker {
            return Workflow::Unavailable { reason: "save the new tracker first", retry: false };
        }
        if self.status_retry.contains(key) {
            return Workflow::Loading;
        }
        if let Some(statuses) = self.snapshot.statuses.get(key) {
            if !statuses.is_empty() {
                return Workflow::Ready(statuses);
            }
            return Workflow::Unavailable { reason: "the workflow has no statuses", retry: true };
        }
        if let Some(reason) = self.project_problem(key) {
            return Workflow::Unavailable { reason, retry: true };
        }
        Workflow::Loading
    }

    fn sync_status_pickers(&self, window: &mut Window, cx: &mut App) {
        for (key, draft) in &self.draft.projects {
            let workflow = self.workflow(key, cx);
            draft.on_start.refresh(key, workflow, window, cx);
            draft.on_pr_opened.refresh(key, workflow, window, cx);
            for rule in &draft.deploys {
                rule.status.refresh(key, workflow, window, cx);
            }
        }
    }

    fn retry_statuses(&mut self, all_projects: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(desk) = self.desk.as_deref().and_then(|name| self.base.desk(name)) else { return };
        let reload = desk.trackers.iter().any(|entry| self.backend.trackers.problem_for(&desk.name, &entry.id).is_some());
        for project in desk.projects.iter().filter(|project| all_projects || self.project.as_ref() == Some(&project.key)) {
            let key = &project.key;
            // Empty results are otherwise considered cached by the snapshot reader.
            if self.snapshot.statuses.get(key).is_some_and(Vec::is_empty) {
                self.backend.statuses.lock().unwrap().remove(key);
            }
            self.status_retry.insert(key.clone());
        }
        self.sync_status_pickers(window, cx);
        self.draft_changed(cx);
        let _ = self.owner.update(cx, |desk, cx| desk.refresh(if reload { RefreshKind::Reload } else { RefreshKind::Fetch }, window, cx));
    }

    fn refresh_connections(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(desk) = self.desk.as_deref().and_then(|name| self.base.desk(name)).cloned() else { return };
        let runner = self.backend.runner.clone();
        self.connections_task = Some(cx.spawn_in(window, async move |editor, cx| {
            let connections = cx.background_spawn(async move { connect::status(&desk, runner.as_ref()) }).await;
            let _ = editor.update_in(cx, |editor, _, cx| {
                editor.connections = connections;
                editor.connections_task = None;
                cx.notify();
            });
        }));
    }

    fn connection_busy(&self) -> bool {
        self.connection_task.is_some() || self.saving.is_some()
    }

    fn add_tracker(&mut self, service: Service, window: &mut Window, cx: &mut Context<Self>) {
        let base = service.tracker_id().expect("a tracker service");
        let desk = self.desk();
        let id =
            if desk.tracker(base).is_none() { base.to_owned() } else { (2..).map(|n| format!("{base}-{n}")).find(|id| desk.tracker(id).is_none()).unwrap() };
        self.open_connect(ConnectionTarget { service, tracker: Some(id) }, window, cx);
    }

    fn open_connect(&mut self, target: ConnectionTarget, window: &mut Window, cx: &mut Context<Self>) {
        if self.connection_busy() {
            return;
        }
        self.connection_message = None;
        let service = target.service;
        if service.asks().is_empty() {
            self.connection_edit = None;
            self.change_connection(ConnectionChange::Connect { target, typed: Typed::default(), repo: None }, window, cx);
            return;
        }
        self.connection_buttons.entry(target.clone()).or_insert_with(|| cx.focus_handle());
        let tracker = target.tracker.as_deref().and_then(|id| self.desk().tracker(id));
        let fields: Vec<_> = service
            .asks()
            .iter()
            .map(|&field| {
                let (_, _, placeholder) = connect_field(field);
                let initial = match (tracker, field) {
                    (Some(tracker @ Tracker::Jira { .. }), ConnectField::Host) => tracker.site(),
                    (Some(Tracker::Jira { email, .. }), ConnectField::Email) => email,
                    (Some(Tracker::Linear { workspace }), ConnectField::Workspace) => workspace,
                    _ => "",
                }
                .to_owned();
                let input = cx.new(|cx| InputState::new(window, cx).default_value(initial).placeholder(placeholder).masked(field == ConnectField::Token));
                let subscription = cx.subscribe_in(&input, window, |state, _, event, window, cx| {
                    if matches!(event, InputEvent::PressEnter { .. }) {
                        state.submit_connection_edit(window, cx);
                    }
                });
                (field, input, subscription)
            })
            .collect();
        fields[0].1.read(cx).focus_handle(cx).focus(window, cx);
        self.connection_edit = Some(ConnectionEdit::Connect(ConnectForm { target, fields }));
        cx.notify();
    }

    fn open_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.connection_busy() {
            return;
        }
        let name = self.desk().name.clone();
        let input = cx.new(|cx| InputState::new(window, cx).default_value(name));
        input.read(cx).focus_handle(cx).focus(window, cx);
        self.connection_edit = Some(ConnectionEdit::Rename(input));
        self.connection_message = None;
        cx.notify();
    }

    fn cancel_connection_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let target = match self.connection_edit.take() {
            Some(ConnectionEdit::Connect(form)) => Some(form.target),
            Some(ConnectionEdit::Disconnect(target)) => Some(target),
            _ => None,
        };
        self.connection_message = None;
        self.focus_connection(target.as_ref(), window, cx);
        cx.notify();
    }

    fn submit_connection_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.connection_busy() {
            return;
        }
        let change = match &self.connection_edit {
            Some(ConnectionEdit::Connect(form)) => {
                let mut typed = Typed::default();
                for (field, input, _) in &form.fields {
                    let value = input.read(cx).value().to_string();
                    match field {
                        ConnectField::Host => typed.host = value,
                        ConnectField::Workspace => typed.workspace = value,
                        ConnectField::Email => typed.email = value,
                        ConnectField::Token => typed.token = value,
                    }
                }
                let repo = if form.target.service == Service::Bitbucket {
                    self.base.repos.iter().filter(|repo| repo.in_desk(self.desk())).find_map(|repo| {
                        let forge = repo.forge.as_ref().or_else(|| self.backend.forge_refs.get(&repo.id))?;
                        matches!(forge, ForgeRef::Bitbucket { .. }).then(|| forge.clone())
                    })
                } else {
                    None
                };
                ConnectionChange::Connect { target: form.target.clone(), typed, repo }
            }
            Some(ConnectionEdit::Disconnect(target)) => ConnectionChange::Disconnect(target.clone()),
            Some(ConnectionEdit::Rename(input)) => {
                let name = input.read(cx).value().trim().to_owned();
                if name == self.desk().name {
                    self.cancel_connection_edit(window, cx);
                    return;
                }
                ConnectionChange::Rename(name)
            }
            None => return,
        };
        self.change_connection(change, window, cx);
    }

    fn change_connection(&mut self, change: ConnectionChange, window: &mut Window, cx: &mut Context<Self>) {
        let target = change.target().cloned();
        let path = self.path.clone();
        let before = self.base.clone();
        let name = self.desk().name.clone();
        let backend = self.backend.clone();
        self.connection_message = None;
        self.connection_task = Some(cx.spawn_in(window, async move |editor, cx| {
            let old_name = name.clone();
            let previous = before.clone();
            let result = cx.background_spawn(async move { apply_connection_change(&path, &previous, &old_name, &change, &backend) }).await;
            let _ = editor.update_in(cx, |editor, window, cx| {
                editor.connection_task = None;
                match result {
                    Ok(update) => {
                        editor.connection_edit = None;
                        if let Some(config) = update.config {
                            let config = Arc::new(config);
                            if let Some(new) = &update.renamed {
                                let draft = editor.draft.desks.remove(&name).unwrap();
                                editor.draft.desks.insert(new.clone(), draft);
                                editor.desk = Some(new.clone());
                                editor.invalid_desks.clear();
                                editor.desks.update(cx, |picker, cx| picker.set_items(desk_picks(&config, &editor.invalid_desks), window, cx));
                                // Update the picker without throwing away drafts, scroll or focus.
                                editor.desks.update(cx, |picker, cx| picker.set_selected_value(&SharedString::from(new.clone()), window, cx));
                            } else {
                                let desk = config.desk(&name).unwrap();
                                let draft = editor.draft.desks.get_mut(&name).unwrap();
                                if draft.views.is_empty() && before.desk(&name).is_some_and(|desk| desk.views.is_empty()) {
                                    draft.views = desk.views.iter().map(|view| ViewDraft::new(desk, Some(view), window, cx)).collect();
                                }
                                for view in &draft.views {
                                    let fallback = desk.trackers.first().map_or("", |entry| entry.id.as_str());
                                    view.tracker.update(desk, fallback, window, cx);
                                    if let FieldState::Long(input) = &view.query.state {
                                        let placeholder = query_placeholder(desk.tracker(view.tracker.id(cx)));
                                        input.update(cx, |input, cx| input.set_placeholder(placeholder, window, cx));
                                    }
                                }
                                for project in &desk.projects {
                                    editor.draft.projects[&project.key].tracker.update(desk, &project.tracker, window, cx);
                                }
                            }
                            editor.base = config.clone();
                            editor.latest = config;
                            editor.external_change = false;
                            editor.draft_changed(cx);
                        }
                        editor.connection_message = Some(ConnectionMessage { target: target.clone(), error: false, text: update.text });
                        if target.is_some() && editor.section == Section::Connections {
                            editor.focus_connection(target.as_ref(), window, cx);
                        }
                        editor.refresh_connections(window, cx);
                        let _ = editor.owner.update(cx, |desk, cx| {
                            if let Some(new) = update.renamed
                                && desk.desk().is_some_and(|desk| desk.name == name)
                            {
                                desk.desk = Some(new);
                            }
                            desk.refresh(RefreshKind::Reload, window, cx);
                        });
                    }
                    Err(text) => editor.connection_message = Some(ConnectionMessage { target, error: true, text }),
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn open_repo_add(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let path = Field::text("", "/path/to/repository", window, cx);
        let id = Field::text("", "repository-id", window, cx);
        path.focus(cx).focus(window, cx);
        self.repo_add = Some(RepoAdd { path, id, probe: None, task: None, choosing: None, error: None });
        cx.notify();
    }

    fn choose_repo(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(form) = &mut self.repo_add else { return };
        let response = cx.prompt_for_paths(PathPromptOptions { files: false, directories: true, multiple: false, prompt: Some("Choose a repository".into()) });
        form.choosing = Some(cx.spawn_in(window, async move |editor, cx| {
            let selection = response.await;
            let _ = editor.update_in(cx, |editor, window, cx| {
                let Some(form) = editor.repo_add.as_mut() else { return };
                form.choosing = None;
                match selection {
                    Ok(Ok(Some(paths))) => {
                        if let Some(path) = paths.first() {
                            form.path.set(path.display().to_string(), window, cx);
                            form.id.set(id_from_name(&path.file_name().unwrap_or_default().to_string_lossy()), window, cx);
                            editor.probe_repo(false, window, cx);
                        }
                    }
                    Ok(Err(err)) => form.error = Some(err.to_string()),
                    _ => {}
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn probe_repo(&mut self, confirm: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(form) = &mut self.repo_add else { return };
        let text = form.path.value(cx).trim().to_owned();
        if text.is_empty() {
            if confirm {
                form.error = Some("Choose the repository folder".into());
                form.path.focus(cx).focus(window, cx);
                cx.notify();
            }
            return;
        }
        if form.probe.as_ref().is_some_and(|(path, _)| *path == text) {
            if confirm {
                self.finish_add_repo(window, cx);
            }
            return;
        }
        let runner = self.backend.runner.clone();
        form.task = Some(cx.spawn_in(window, async move |editor, cx| {
            let folder = text.clone();
            let probe = cx
                .background_spawn(async move {
                    let path = Path::new(&folder)
                        .canonicalize()
                        .ok()
                        .filter(|path| path.join(".git").exists())
                        .ok_or_else(|| format!("{folder} is not a git repository"))?;
                    let forge = git::origin_forge(runner.as_ref(), &path);
                    Ok((path, forge))
                })
                .await;
            let _ = editor.update_in(cx, |editor, window, cx| {
                let Some(form) = editor.repo_add.as_mut() else { return };
                form.task = None;
                if form.path.value(cx).trim() == text {
                    if let Ok((path, _)) = &probe
                        && form.id.value(cx).is_empty()
                    {
                        form.id.set(id_from_name(&path.file_name().unwrap_or_default().to_string_lossy()), window, cx);
                    }
                    form.probe = Some((text, probe));
                    if confirm {
                        editor.finish_add_repo(window, cx);
                    }
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn finish_add_repo(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(form) = &mut self.repo_add else { return };
        let Some((_, probe)) = &form.probe else { return };
        let (path, forge) = match probe {
            Ok(details) => details,
            Err(error) => {
                form.error = Some(error.clone());
                form.path.focus(cx).focus(window, cx);
                cx.notify();
                return;
            }
        };
        let id = form.id.value(cx).trim().to_owned();
        let error = if id.is_empty() || !id.bytes().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-') {
            Some("Use lowercase letters, digits and dashes".into())
        } else if self.draft.repos.iter().any(|repo| repo.source.id == id) {
            Some(format!("A repository with the id {id} already exists"))
        } else {
            None
        };
        if error.is_some() {
            form.error = error;
            form.id.focus(cx).focus(window, cx);
            cx.notify();
            return;
        }
        let repo = Repo {
            id,
            path: path.clone(),
            forge: forge.clone(),
            read_only: false,
            projects: self.desk().projects.iter().map(|project| project.key.clone()).collect(),
            base: None,
            server: None,
            worktree: true,
            start_server: false,
        };
        self.desk_draft_mut().repos.push(repo.id.clone());
        self.draft.repos.push(RepoDraft::new(repo, window, cx));
        self.repo_add = None;
        self.draft_changed(cx);
        self.connections_repos.focus(window, cx);
    }

    fn add_deploy(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let rule = DeployDraft::new(None, window, cx);
        let key = self.project.as_deref().unwrap();
        rule.status.refresh(key, self.workflow(key, cx), window, cx);
        rule.channel.focus(cx).focus(window, cx);
        self.project_draft_mut().deploys.push(rule);
        self.draft_changed(cx);
    }

    fn desk(&self) -> &Desk {
        self.base.desk(self.desk.as_deref().expect("a scoped section has a desk")).unwrap()
    }

    fn desk_draft(&self) -> &DeskDraft {
        &self.draft.desks[&self.desk().name]
    }

    fn desk_draft_mut(&mut self) -> &mut DeskDraft {
        self.draft.desks.get_mut(self.desk.as_deref().expect("a scoped section has a desk")).unwrap()
    }

    fn project_draft(&self) -> &ProjectDraft {
        &self.draft.projects[self.project.as_deref().expect("a scoped section has a project")]
    }

    fn project_draft_mut(&mut self) -> &mut ProjectDraft {
        self.draft.projects.get_mut(self.project.as_deref().expect("a scoped section has a project")).unwrap()
    }

    fn focus_connection(&self, target: Option<&ConnectionTarget>, window: &mut Window, cx: &mut App) {
        let focus = target.and_then(|target| self.connection_buttons.get(target)).unwrap_or(&self.nav);
        focus.focus(window, cx);
    }

    fn select_desk(&mut self, name: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(desk) = name.as_deref().and_then(|name| self.base.desk(name)) {
            for entry in &desk.trackers {
                self.connection_buttons.entry(ConnectionTarget::for_tracker(&entry.id, &entry.tracker)).or_insert_with(|| cx.focus_handle());
            }
        }
        if self.desk != name {
            self.connections.clear();
            self.connections_task = None;
            self.connection_edit = None;
            self.connection_message = None;
            self.desk = name;
            self.project = None;
            self.repo_add = None;
            self.view = 0;
            self.pane_scroll.set_offset(point(px(0.), px(0.)));
        }
        self.desks.update(cx, |picker, cx| {
            if let Some(name) = &self.desk {
                picker.set_selected_value(&SharedString::from(name.clone()), window, cx);
            } else {
                picker.set_selected_index(None, window, cx);
            }
        });
        let projects = self.desk.as_deref().and_then(|name| self.base.desk(name)).map_or(&[][..], |desk| &desk.projects);
        let selected =
            self.project.as_deref().and_then(|key| projects.iter().position(|project| project.key == key)).or_else(|| (!projects.is_empty()).then_some(0));
        self.project = selected.map(|index| projects[index].key.clone());
        self.projects.update(cx, |picker, cx| {
            picker.set_items(SearchableVec::new(projects.iter().map(|project| Pick::plain(project.key.clone())).collect::<Vec<_>>()), window, cx);
            picker.set_selected_index(selected.map(IndexPath::new), window, cx);
        });
        cx.notify();
    }

    fn select_project(&mut self, key: String, window: &mut Window, cx: &mut Context<Self>) {
        if self.desk().project(&key).is_some() {
            self.projects.update(cx, |picker, cx| picker.set_selected_value(&SharedString::from(key.clone()), window, cx));
            self.project = Some(key);
            cx.notify();
        }
    }

    fn reload(&mut self, config: Arc<Config>, window: &mut Window, cx: &mut Context<Self>) {
        self.repo_add = None;
        self.draft = Draft::new(&config, window, cx);
        let desk = super::chosen_desk(&config, self.desk.as_deref()).map(|desk| desk.name.clone());
        self.invalid_desks.clear();
        self.desks.update(cx, |picker, cx| picker.set_items(desk_picks(&config, &self.invalid_desks), window, cx));
        self.base = config;
        self.select_desk(desk, window, cx);
        if self.desk.is_none() && self.section.scoped() {
            self.section = Section::Commit;
        }
        self.sync_status_pickers(window, cx);
        self.refresh_connections(window, cx);
        self.external_change = false;
        self.repo = self.repo.min(self.draft.repos.len().saturating_sub(1));
        self.view = self.view.min(self.desk.as_deref().and_then(|key| self.draft.desks.get(key)).map_or(0, |desk| desk.views.len().saturating_sub(1)));
        self.touched.clear();
        self.show_errors = false;
        self.problem = None;
        self.nav.focus(window, cx);
        self.draft_changed(cx);
    }

    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.connection_busy() || (!self.review(cx).dirty && self.review(cx).issues.is_empty()) {
            return;
        }
        self.problem = None;
        if let Some((desk, project, section, index, focus)) = self.review(cx).issues.first().map(|first| {
            (
                first.desk.clone(),
                first.project.clone(),
                first.section,
                first.index.unwrap_or(0),
                first.field.as_ref().map_or(&self.nav, |(_, focus)| focus).clone(),
            )
        }) {
            self.show_errors = true;
            let changed_pane = self.section != section
                || desk.as_ref().is_some_and(|name| Some(name) != self.desk.as_ref())
                || project.as_ref().is_some_and(|key| Some(key) != self.project.as_ref());
            if let Some(name) = desk.filter(|name| Some(name) != self.desk.as_ref()) {
                self.select_desk(Some(name), window, cx);
                self.refresh_connections(window, cx);
            }
            if let Some(key) = project {
                self.select_project(key, window, cx);
            }
            self.section = section;
            match section {
                Section::Repos => self.repo = index,
                Section::Views => self.view = index,
                _ => {}
            }
            if changed_pane {
                self.pane_scroll.set_offset(point(px(0.), px(0.)));
            }
            self.reveal_focus = true;
            focus.focus(window, cx);
            cx.notify();
            return;
        }
        let path = self.path.clone();
        let before = self.base.clone();
        let latest = self.latest.clone();
        let saved = Arc::new(self.review(cx).config.clone());
        let saved_view_ids: BTreeMap<_, Vec<_>> =
            self.draft.desks.iter().map(|(key, desk)| (key.clone(), desk.views.iter().map(|view| view.name.id()).collect())).collect();
        let writing = saved.clone();
        self.saving = Some(cx.spawn_in(window, async move |dialog, cx| {
            let result = cx.background_spawn(async move { persist_settings(&path, &before, &latest, &writing) }).await;
            let _ = dialog.update_in(cx, |dialog, window, cx| {
                dialog.saving = None;
                match result {
                    Ok(true) => {
                        let review = dialog.review(cx);
                        if review.config == *saved && review.issues.is_empty() {
                            window.close_dialog(cx);
                        } else {
                            // A keystroke during the write belongs to the next save, not the file just written.
                            for (key, desk) in &mut dialog.draft.desks {
                                let Some((ids, saved)) = saved_view_ids.get(key).zip(saved.desk(key)) else { continue };
                                for view in &mut desk.views {
                                    if let Some(ix) = ids.iter().position(|id| *id == view.name.id()) {
                                        view.saved = saved.views.get(ix).cloned();
                                    }
                                }
                            }
                            dialog.base = saved.clone();
                            dialog.latest = saved;
                            dialog.external_change = false;
                            dialog.review.take();
                        }
                    }
                    Ok(false) => dialog.problem = Some(DISK_CHANGED.into()),
                    Err(error) => dialog.problem = Some(format!("Could not save: {error:#}")),
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn show_section(&mut self, section: Section, window: &mut Window, cx: &mut Context<Self>) {
        self.section = section;
        self.pane_scroll.set_offset(point(px(0.), px(0.)));
        if section == Section::Connections && self.connections.is_empty() && self.connections_task.is_none() {
            self.refresh_connections(window, cx);
        }
        cx.notify();
    }

    fn step_nav(&mut self, delta: isize, window: &mut Window, cx: &mut Context<Self>) {
        let sections = if self.desk.is_some() { &Section::ALL[..] } else { &Section::GLOBAL[..] };
        let current = sections.iter().position(|section| *section == self.section).unwrap();
        self.show_section(sections[current.saturating_add_signed(delta).min(sections.len() - 1)], window, cx);
    }
}

fn apply_connection_change(path: &Path, before: &Config, name: &str, change: &ConnectionChange, backend: &Backend) -> Result<ConnectionUpdate, String> {
    let run = || -> anyhow::Result<ConnectionUpdate> {
        anyhow::ensure!(Config::load(path).is_ok_and(|current| current == *before), "{DISK_CHANGED}");
        let mut next = before.clone();
        let desk = before.desk(name).expect("the connection belongs to a saved desk");
        let runner = backend.runner.as_ref();
        let save = |next| {
            anyhow::ensure!(persist_settings(path, before, before, next)?, "{DISK_CHANGED}");
            Ok(())
        };
        let (config, renamed, text) = match change {
            ConnectionChange::Connect { target, typed, repo } => {
                let connected = connect::connect(target.service, desk, typed, repo.as_ref(), backend.http.as_ref(), runner, |connected| {
                    if let Some(tracker) = &connected.tracker {
                        let desk = next.desk_mut(name).unwrap();
                        let id = target.tracker.clone().expect("tracker connection has an id");
                        desk.upsert_tracker(id, tracker.clone());
                        desk.ensure_starter_views();
                        save(&next)?;
                    }
                    Ok(())
                })?;
                (connected.tracker.is_some().then_some(next), None, format!("Connected as {}", connected.who))
            }
            ConnectionChange::Disconnect(target) => {
                let id = target.tracker.as_deref();
                connect::disconnect(target.service, id, desk, before, runner, || {
                    if let Some(id) = id {
                        next.desk_mut(name).unwrap().remove_tracker(id)?;
                        save(&next)?;
                    }
                    Ok(())
                })?;
                (id.is_some().then_some(next), None, format!("Disconnected {}", target.service.name()))
            }
            ConnectionChange::Rename(new) => {
                anyhow::ensure!(Desk::is_name(new), "Use 1 to 40 letters, digits, spaces, dashes, dots or underscores");
                anyhow::ensure!(before.desk(new).is_none(), "A Desk named {new} already exists");
                next.desk_mut(name).unwrap().name.clone_from(new);
                connect::rename_desks(&[(name, new)], runner, || save(&next))?;
                (Some(next), Some(new.clone()), format!("Renamed to {new}"))
            }
        };
        Ok(ConnectionUpdate { config, renamed, text })
    };
    // A remote error or account name can echo credentials. Only sanitized text can reach Settings.
    let safe_text = |text: String| {
        if let ConnectionChange::Connect { typed, .. } = change
            && !typed.token.trim().is_empty()
        {
            let token = typed.token.trim();
            let auth = hj_desk_providers::http::basic_auth(typed.email.trim(), token);
            return text.replace(auth.trim_start_matches("Basic "), "[redacted]").replace(token, "[redacted]");
        }
        text
    };
    run()
        .map(|mut update| {
            update.text = safe_text(update.text);
            update
        })
        .map_err(|error| safe_text(format!("{error:#}")))
}

/// Only write if the on-disk config still matches the version shown to the user.
pub(super) fn persist_settings(path: &Path, before: &Config, latest: &Config, draft: &Config) -> anyhow::Result<bool> {
    let mut config = draft.clone();
    if before == latest
        && let Some(raw) = std::fs::read_to_string(path).ok().and_then(|text| serde_json::from_str::<Config>(&text).ok())
    {
        // Loading expands intentionally implicit defaults; an unrelated edit must not materialize them on disk.
        if raw.agents.is_empty() {
            config.agents.clear();
        }
        if raw.editors.is_empty() && before.editors == draft.editors {
            config.editors.clear();
        }
        for desk in &mut config.desks {
            let unchanged = before.desk(&desk.name).is_some_and(|before| before.views == desk.views && before.trackers == desk.trackers);
            if unchanged && raw.desk(&desk.name).is_some_and(|raw| raw.views.is_empty()) {
                desk.views.clear();
            }
        }
    }
    if !Config::load(path).is_ok_and(|current| current == *latest) {
        return Ok(false);
    }
    config.save(path)?;
    Ok(true)
}

fn close_button(id: &'static str, label: &'static str, disabled: bool) -> Button {
    // The button itself needs an activation handler for AXPress, not only a wrapping DialogClose.
    Button::new(id).accessibility_id(id).desk_label(label).outline().disabled(disabled).on_click(|_, window, cx| window.close_dialog(cx))
}

fn copy_button(path: PathBuf) -> Button {
    Button::new("settings-copy-path")
        .accessibility_id("settings-copy-path")
        .ghost()
        .xsmall()
        .icon(IconName::Copy)
        .tooltip("Copy settings file path")
        .accessibility_label("Copy settings file path")
        .on_click(move |_, _, cx| {
            cx.write_to_clipboard(ClipboardItem::new_string(path.display().to_string()));
        })
}

impl HjDesk {
    pub(super) fn open_settings(&mut self, section: Section, window: &mut Window, cx: &mut Context<Self>) {
        self.open_settings_for(None, section, window, cx);
    }

    pub(super) fn open_settings_for(&mut self, desk: Option<String>, section: Section, window: &mut Window, cx: &mut Context<Self>) {
        self.open_settings_with_focus(desk, section, None, window, cx);
    }

    pub(super) fn open_settings_with_focus(
        &mut self,
        desk: Option<String>,
        section: Section,
        focus: Option<ConnectionFocus>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if window.has_active_dialog(cx) || self.desk_write.is_some() {
            return;
        }
        let Some(path) = self.config_path.clone() else {
            return;
        };
        if let Some(problem) = self.config_problem.clone() {
            window.open_dialog(cx, move |dialog, _, _| {
                dialog
                    .title("Settings")
                    .w(px(760.))
                    .overlay_closable(false)
                    .close_button(false)
                    .child(
                        div().id("settings-read-error").test_support().child(
                            Empty::new()
                                .h(px(440.))
                                .header(
                                    EmptyHeader::new()
                                        .title(EmptyTitle::new().text_size(UI_FONT).child("The settings file could not be read"))
                                        .description(EmptyDescription::new().text_size(UI_FONT).child(problem.clone())),
                                )
                                .content(EmptyContent::new().child(copy_button(path.clone()).desk_label("Copy settings file path"))),
                        ),
                    )
                    .footer(DialogFooter::new().child(close_button("settings-close", "Close", false)))
            });
            return;
        }
        let Some(session) = self.session.as_ref() else { return };
        let base = session.config.clone();
        let backend = session.backend.clone();
        let snapshot = self.snapshot.clone();
        let desk = desk.filter(|name| base.desk(name).is_some()).or_else(|| self.desk().map(|desk| desk.name.clone()));
        let section = if desk.is_none() && section.scoped() { Section::Commit } else { section };
        let owner = cx.entity();
        let view = cx.new(|cx: &mut Context<Settings>| {
            let desks = cx.new(|cx| SelectState::new(desk_picks(&base, &BTreeSet::new()), None, window, cx));
            let desk_select = cx.subscribe_in(&desks, window, |state, _, event, window, cx| {
                if let SelectEvent::Confirm(Some(name)) = event
                    && !state.connection_busy()
                {
                    state.select_desk(Some(name.to_string()), window, cx);
                    state.refresh_connections(window, cx);
                }
            });
            let projects: Entity<Picker> = cx.new(|cx| SelectState::new(SearchableVec::new(Vec::<Pick>::new()), None, window, cx));
            let project_select = cx.subscribe_in(&projects, window, |state, _, event, window, cx| {
                if let SelectEvent::Confirm(Some(key)) = event {
                    state.select_project(key.to_string(), window, cx);
                }
            });
            let subscription = cx.observe_in(&owner, window, |editor, owner, window, cx| {
                let desk = owner.read(cx);
                let Some(session) = desk.session.as_ref() else { return };
                let config = session.config.clone();
                let updates_workflow = !Arc::ptr_eq(&desk.snapshot, &editor.snapshot)
                    && (desk.snapshot.statuses != editor.snapshot.statuses
                        || desk.snapshot.status_problems != editor.snapshot.status_problems
                        || (!editor.status_retry.is_empty() && !desk.refresh_queue.running()));
                let updates_backend = !Arc::ptr_eq(&session.backend, &editor.backend);
                editor.snapshot = desk.snapshot.clone();
                if updates_workflow || updates_backend {
                    editor.backend = session.backend.clone();
                    editor.status_retry.clear();
                    editor.sync_status_pickers(window, cx);
                    editor.draft_changed(cx);
                    if updates_backend && editor.section == Section::Connections && editor.connection_task.is_none() {
                        editor.refresh_connections(window, cx);
                    }
                }
                if config == editor.latest {
                    editor.latest = config;
                    return;
                }
                editor.latest = config.clone();
                if editor.problem.as_deref() == Some(DISK_CHANGED) {
                    editor.problem = None;
                }
                if !editor.connection_busy() && !editor.review(cx).dirty {
                    editor.reload(config, window, cx);
                } else {
                    editor.external_change = config != editor.base;
                    cx.notify();
                }
            });
            let editor = Settings {
                owner: owner.downgrade(),
                backend,
                snapshot,
                status_retry: BTreeSet::new(),
                connections: Vec::new(),
                connections_task: None,
                connection_edit: None,
                connection_message: None,
                connection_task: None,
                repo_add: None,
                draft: Draft::new(&base, window, cx),
                desk: None,
                desks,
                invalid_desks: BTreeSet::new(),
                _desk_select: desk_select,
                project: None,
                projects,
                _project_select: project_select,
                review: OnceCell::new(),
                external_change: false,
                latest: base.clone(),
                base,
                path,
                section,
                repo: 0,
                view: 0,
                nav: cx.focus_handle(),
                connection_buttons: Service::ALL.into_iter().map(|service| (ConnectionTarget::default_for(service), cx.focus_handle())).collect(),
                connections_repos: cx.focus_handle(),
                pane_scroll: ScrollHandle::new(),
                pane_focus: None,
                reveal_focus: false,
                touched: BTreeSet::new(),
                show_errors: false,
                problem: None,
                saving: None,
                _observe_config: subscription,
            };
            editor.sync_status_pickers(window, cx);
            editor
        });
        view.update(cx, |editor, cx| {
            editor.select_desk(desk, window, cx);
            if section == Section::Connections {
                editor.refresh_connections(window, cx);
            }
        });
        let editor = view.read(cx);
        let initial = match focus {
            Some(ConnectionFocus::Tracker) if editor.desk.is_some() => {
                let target = editor
                    .desk()
                    .trackers
                    .first()
                    .map_or_else(|| ConnectionTarget::default_for(Service::Jira), |entry| ConnectionTarget::for_tracker(&entry.id, &entry.tracker));
                editor.connection_buttons.get(&target).unwrap_or(&editor.nav).clone()
            }
            Some(ConnectionFocus::Repositories) if editor.desk.is_some() => {
                editor.pane_scroll.scroll_to_top_of_item(2);
                editor.connections_repos.clone()
            }
            Some(ConnectionFocus::Slack) if editor.desk.is_some() => {
                editor.connection_buttons.get(&ConnectionTarget::default_for(Service::Slack)).unwrap_or(&editor.nav).clone()
            }
            _ => editor.nav.clone(),
        };
        window.open_dialog(cx, move |dialog, _, cx| {
            let editor = view.read(cx);
            let review = editor.review(cx);
            let dirty = review.dirty;
            let saving = editor.saving.is_some();
            let busy = editor.connection_busy();
            let status = editor.status(review, &view, cx);
            let footer = h_flex().w_full().gap_3().child(div().flex_1().min_w_0().child(status));
            let footer = if dirty {
                let save = view.downgrade();
                footer.child(close_button("settings-cancel", "Cancel", busy)).child(
                    Button::new("settings-save").accessibility_id("settings-save").desk_label("Save").primary().disabled(busy).loading(saving).on_click(
                        move |_, window, cx| {
                            let _ = save.update(cx, |editor, cx| editor.save(window, cx));
                        },
                    ),
                )
            } else {
                footer.child(close_button("settings-close", "Close", busy))
            };
            let escape = view.clone();
            dialog
                .title("Settings")
                .w(px(760.))
                .overlay_closable(false)
                .close_button(false)
                // Decide at key dispatch, even if the latest edit has not repainted the dialog.
                .on_cancel(move |_, window, cx| {
                    escape.update(cx, |editor, cx| {
                        if editor.connection_busy() {
                            false
                        } else if editor.connection_edit.is_some() {
                            editor.cancel_connection_edit(window, cx);
                            false
                        } else {
                            !editor.review(cx).dirty
                        }
                    })
                })
                .content({
                    let view = view.clone();
                    move |content, _, _| content.min_h_0().child(view.clone())
                })
                .footer(DialogFooter::new().child(footer))
                // Dialog also binds plain Enter. Only the Save button and secondary InputEvent may commit.
                .on_ok(|_, _, _| false)
        });
        initial.focus(window, cx);
    }
}

fn scroll_pane(scroll: &ScrollHandle, direction: f32, window: &mut Window) {
    let offset = scroll.offset();
    let y = (offset.y + scroll.bounds().size.height * direction).clamp(-scroll.max_offset().y, px(0.));
    scroll.set_offset(point(offset.x, y));
    window.refresh();
}

fn forge_label(forge: &ForgeRef) -> String {
    match forge {
        ForgeRef::Bitbucket { workspace, slug } => format!("Bitbucket · {workspace}/{slug}"),
        ForgeRef::Github { owner, repo } => format!("GitHub · {owner}/{repo}"),
    }
}

fn muted(text: impl Into<SharedString>, cx: &App) -> gpui_kit::Div {
    div().text_size(ROW_META_FONT).text_color(cx.theme().muted_foreground).child(text.into())
}

fn group_label(group: GroupBy) -> &'static str {
    match group {
        GroupBy::Status => "Status",
        GroupBy::Sprint => "Sprint",
        GroupBy::Project => "Project",
        GroupBy::Assignee => "Assignee",
        GroupBy::None => "None",
    }
}

fn choice(id: impl Into<SharedString>, label: impl Into<SharedString>, selected: bool) -> Button {
    Button::new(id.into()).desk_label(label).outline().small().selected(selected)
}

fn check(id: &'static str, label: &'static str, checked: bool) -> Checkbox {
    Checkbox::new(id).label(label).checked(checked).small().text_size(px(12.))
}

#[derive(Default)]
struct Presentation {
    helper: &'static str,
    mono: bool,
    disabled: bool,
    readonly: bool,
    width: Option<f32>,
}

// Kit's Button owns a Stateful<Div> but doesn't expose its explicit AX actions.
#[derive(IntoElement)]
struct SemanticButton(Button);

impl gpui_kit::InteractiveElement for SemanticButton {
    fn interactivity(&mut self) -> &mut gpui_kit::Interactivity {
        self.0.interactivity()
    }
}

impl gpui_kit::StatefulInteractiveElement for SemanticButton {}

impl RenderOnce for SemanticButton {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        self.0
    }
}

// The scope isn't a tab stop. It lets the same reveal work for component-owned
// focus handles, including native accessibility focus and keyboard Tab.
#[derive(IntoElement)]
struct FocusReveal {
    id: SharedString,
    child: AnyElement,
    scroll: ScrollHandle,
    active: bool,
    focus: Option<FocusHandle>,
}

impl RenderOnce for FocusReveal {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let scoped = self.focus.is_none();
        let focus = self.focus.unwrap_or_else(|| window.use_keyed_state(self.id.clone(), cx, |_, cx| cx.focus_handle()).read(cx).clone());
        let scroll = self.scroll;
        div().id(self.id).relative().when(scoped, |row| row.track_focus(&focus)).child(self.child).when(self.active, |row| {
            row.on_prepaint(move |bounds, window, cx| {
                if !focus.is_focused(window) && !focus.contains_focused(window, cx) {
                    return;
                }
                let viewport = scroll.bounds();
                let delta = if bounds.top() < viewport.top() {
                    viewport.top() - bounds.top()
                } else if bounds.bottom() > viewport.bottom() {
                    viewport.bottom() - bounds.bottom()
                } else {
                    return;
                };
                let previous = scroll.offset();
                let scroll = scroll.clone();
                let focused = window.focused(cx);
                window.on_next_frame(move |window, cx| {
                    if window.focused(cx) == focused && scroll.offset() == previous {
                        let y = (previous.y + delta).clamp(-scroll.max_offset().y, px(0.));
                        scroll.set_offset(point(previous.x, y));
                        window.refresh();
                    }
                });
            })
        })
    }
}

struct SettingsView<'a> {
    state: &'a Settings,
    review: &'a Review,
    cx: &'a Context<'a, Settings>,
    reveal_focus: bool,
}

impl SettingsView<'_> {
    fn reveal(&self, id: impl std::fmt::Display, child: impl IntoElement) -> FocusReveal {
        FocusReveal {
            id: format!("settings-reveal-{id}").into(),
            child: child.into_any_element(),
            scroll: self.state.pane_scroll.clone(),
            active: self.reveal_focus,
            focus: None,
        }
    }

    fn desk_views(&self) -> &[View] {
        &self.review.config.desk(&self.state.desk().name).unwrap().views
    }

    fn visible(&self, issue: &Issue) -> bool {
        issue.immediate || self.state.show_errors || issue.field.as_ref().is_some_and(|(id, _)| self.state.touched.contains(id))
    }

    fn field(&self, id: impl Into<SharedString>, label: &str, field: &Field, style: Presentation) -> AnyElement {
        let theme = self.cx.theme();
        let id = id.into();
        let label = label.to_owned();
        let control = match &field.state {
            FieldState::Text(state) => Input::new(state)
                .text_size(UI_FONT)
                .id(id.clone())
                .aria_label(label.clone())
                .disabled(style.disabled)
                .readonly(style.readonly)
                .when(style.mono, |input| input.font_family(theme.mono_font_family.clone()))
                .into_any_element(),
            FieldState::Long(state) => div()
                .id(id.clone())
                .test_support()
                .child(
                    Textarea::new(state)
                        .text_size(UI_FONT)
                        .aria_label(label.clone())
                        .disabled(style.disabled)
                        .readonly(style.readonly)
                        .when(style.mono, |input| input.font_family(theme.mono_font_family.clone())),
                )
                .into_any_element(),
        };
        let reason = self.review.issues.iter().find(|issue| issue.field.as_ref().is_some_and(|(entity, _)| *entity == field.id()) && self.visible(issue));
        v_flex()
            .gap_1()
            .child(muted(label, self.cx))
            .child(
                div()
                    .when_some(style.width, |row, width| row.w(px(width)))
                    .child(FocusReveal { focus: Some(field.focus(self.cx)), ..self.reveal(&id, control) }),
            )
            .when_some(reason, |column, issue| {
                column.child(
                    div()
                        .id(SharedString::from(format!("{id}-error")))
                        .test_support()
                        .role(Role::Label)
                        .aria_label(issue.reason.clone())
                        .text_size(ROW_META_FONT)
                        .text_color(theme.danger)
                        .child(issue.reason.clone()),
                )
            })
            .when(reason.is_none() && !style.helper.is_empty(), |column| column.child(muted(style.helper, self.cx)))
            .into_any_element()
    }

    fn commit(&self) -> AnyElement {
        let draft = &self.state.draft;
        let cx = self.cx;
        let toggle = |id: SharedString, label: SharedString, mode| {
            choice(id, label, draft.generator == mode).on_click(cx.listener(move |state, _, _, cx| {
                if state.draft.generator != mode {
                    state.draft.generator = mode;
                    state.draft_changed(cx);
                }
            }))
        };
        let custom = draft.custom.literal_argv.is_some();
        v_flex()
            .gap_3()
            .child(self.field(
                "settings-commit-template",
                "Template",
                &draft.template,
                Presentation { helper: "{keys} becomes the branch’s ticket keys.", ..Presentation::default() },
            ))
            .child(self.field("settings-commit-instructions", "Custom instructions", &draft.instructions, Presentation::default()))
            .child(
                v_flex()
                    .gap_1()
                    .child(muted("Generator", cx))
                    .child(
                        h_flex()
                            .gap_1()
                            .flex_wrap()
                            .child(toggle("settings-generator-off".into(), "Off".into(), Generator::Off))
                            .children(self.state.base.agents.iter().enumerate().filter(|(_, agent)| !agent.oneshot.is_empty()).map(|(ix, agent)| {
                                toggle(SharedString::from(format!("settings-generator-{}", agent.name)), agent.name.clone().into(), Generator::Agent(ix))
                            }))
                            .child(toggle("settings-generator-custom".into(), "Custom".into(), Generator::Custom)),
                    )
                    .when(draft.generator == Generator::Off, |column| column.child(muted("Generate commit message is disabled.", cx))),
            )
            .when(draft.generator == Generator::Custom, |column| {
                column.child(self.field(
                    "settings-commit-generator",
                    "Command",
                    &draft.custom.input,
                    Presentation {
                        mono: true,
                        readonly: custom,
                        helper: if custom {
                            "Edit this command in the settings file."
                        } else {
                            "Gets the staged diff on stdin and the prompt as its last argument."
                        },
                        ..Presentation::default()
                    },
                ))
            })
            .child(check("settings-commit-push-after", "Push after commit", draft.push_after).on_click(cx.listener(|state, checked: &bool, _, cx| {
                state.draft.push_after = *checked;
                state.draft_changed(cx);
            })))
            .child(
                v_flex()
                    .gap_1()
                    .child(check("settings-commit-skip-hooks", "Skip hooks", draft.skip_hooks).on_click(cx.listener(|state, checked: &bool, _, cx| {
                        state.draft.skip_hooks = *checked;
                        state.draft_changed(cx);
                    })))
                    .child(muted("Commits without running the repository’s hooks.", cx)),
            )
            .into_any_element()
    }

    fn branch(&self) -> AnyElement {
        let draft = &self.state.draft;
        let cx = self.cx;
        let branch = &self.review.config.branch;
        let [(one, one_problem), (two, two_problem)] = &self.review.branch_previews;
        let tail = if branch.generator.is_empty() { "<title>" } else { "<summary>" };
        let pattern = format!("{}<KEY>{}<KEY>-{tail}", branch.prefix, branch.separator);
        let toggle = |id: SharedString, label: SharedString, mode| {
            choice(id, label, draft.branch_generator == mode).on_click(cx.listener(move |state, _, _, cx| {
                if state.draft.branch_generator != mode {
                    state.draft.branch_generator = mode;
                    state.draft_changed(cx);
                }
            }))
        };
        let custom = Generator::of(&self.state.base.agents, &self.state.base.branch.generator) == Generator::Custom;
        let helper = match draft.branch_generator {
            Generator::Off => "Start with Agent names a new branch by the first Ticket’s title.",
            Generator::Agent(_) => "Start with Agent asks this Agent to summarize the Tickets’ titles and descriptions in English.",
            Generator::Custom => "Edit this command in the settings file.",
        };
        let theme = self.cx.theme();
        let row = |id: &'static str, name: &'static str, text: String, problem: Option<String>| {
            v_flex()
                .gap_1()
                .child(
                    h_flex().gap_2().child(div().w(px(90.)).text_color(theme.muted_foreground).child(name)).child(
                        div()
                            .id(id)
                            .test_support()
                            .role(Role::Label)
                            .aria_label(text.clone())
                            .font_family(theme.mono_font_family.clone())
                            .when(problem.is_some(), |row| row.text_color(theme.danger))
                            .child(text),
                    ),
                )
                .when_some(problem, |row, problem| row.child(div().ml(px(98.)).text_color(theme.danger).child(problem)))
        };
        v_flex()
            .gap_3()
            .child(self.field("settings-branch-prefix", "Prefix", &draft.prefix, Presentation { mono: true, ..Presentation::default() }))
            .child(self.field(
                "settings-branch-separator",
                "Separator between tickets",
                &draft.separator,
                Presentation { mono: true, width: Some(64.), ..Presentation::default() },
            ))
            .child(self.field("settings-branch-slug-max", "Title length", &draft.slug_max, Presentation { width: Some(96.), ..Presentation::default() }))
            .child(
                v_flex()
                    .gap_1()
                    .child(muted("Named by", cx))
                    .child(
                        h_flex()
                            .gap_1()
                            .flex_wrap()
                            .child(toggle("settings-branch-generator-off".into(), "Title".into(), Generator::Off))
                            .children(self.state.base.agents.iter().enumerate().filter(|(_, agent)| !agent.oneshot.is_empty()).map(|(ix, agent)| {
                                toggle(SharedString::from(format!("settings-branch-generator-{}", agent.name)), agent.name.clone().into(), Generator::Agent(ix))
                            }))
                            .when(custom, |row| row.child(toggle("settings-branch-generator-custom".into(), "Custom".into(), Generator::Custom))),
                    )
                    .child(muted(helper, cx)),
            )
            .child(
                v_flex()
                    .text_size(ROW_META_FONT)
                    .gap_1()
                    .child(row("settings-branch-pattern", "Pattern", pattern, None))
                    .child(row("settings-branch-preview-one", "One ticket", one.clone(), one_problem.clone()))
                    .child(row("settings-branch-preview-two", "Two tickets", two.clone(), two_problem.clone())),
            )
            .into_any_element()
    }

    fn repos(&self) -> AnyElement {
        let cx = self.cx;
        let Some(repo) = self.state.draft.repos.get(self.state.repo) else {
            const COMMAND: &str = "hj-desk repo add <path>";
            return v_flex()
                .gap_2()
                .child("No repositories yet")
                .child(
                    h_flex().gap_2().child(div().font_family(cx.theme().mono_font_family.clone()).child(COMMAND)).child(
                        Button::new("settings-copy-repo-command")
                            .ghost()
                            .xsmall()
                            .icon(IconName::Copy)
                            .tooltip("Copy command")
                            .accessibility_label("Copy command")
                            .on_click(|_, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(COMMAND.into()));
                            }),
                    ),
                )
                .into_any_element();
        };
        let index = self.state.repo;
        let can_start = self.review.config.repos[index].server.as_ref().is_some_and(|server| !server.argv.is_empty());
        let read_only = repo.command.literal_argv.is_some();
        let source = &repo.source;
        let field_id = |name| SharedString::from(format!("settings-repos-{index}-{name}"));
        v_flex()
            .gap_3()
            .child(
                v_flex()
                    .gap_1()
                    .child(muted("Repository", cx))
                    .child(h_flex().gap_1().flex_wrap().children(self.state.draft.repos.iter().enumerate().map(|(ix, repo)| {
                        choice(SharedString::from(format!("settings-repo-{ix}")), repo.source.id.clone(), ix == index).on_click(cx.listener(
                            move |state, _, _, cx| {
                                state.repo = ix;
                                cx.notify();
                            },
                        ))
                    })))
                    .child(div().truncate().font_family(cx.theme().mono_font_family.clone()).child(muted(source.path.display().to_string(), cx)))
                    .child(muted(
                        format!("Tabs: {}", {
                            let tabs = self
                                .state
                                .base
                                .desks
                                .iter()
                                .filter(|desk| self.state.draft.desks.get(&desk.name).is_some_and(|draft| draft.repos.contains(&source.id)))
                                .map(|desk| desk.name.as_str())
                                .collect::<Vec<_>>();
                            if tabs.is_empty() { "none (hidden)".to_owned() } else { tabs.join(", ") }
                        }),
                        cx,
                    )),
            )
            .child(Checkbox::new(field_id("worktree")).label("Create a worktree by default").small().text_size(px(12.)).checked(repo.worktree).on_click(
                cx.listener(move |state, checked: &bool, _, cx| {
                    state.draft.repos[index].worktree = *checked;
                    state.draft_changed(cx);
                }),
            ))
            .child(
                Checkbox::new(field_id("start-server"))
                    .label("Start the dev server by default")
                    .small()
                    .text_size(px(12.))
                    .checked(can_start && repo.start_server)
                    .disabled(!can_start)
                    .when(!can_start, |check| check.tooltip("Set a server command first"))
                    .on_click(cx.listener(move |state, checked: &bool, _, cx| {
                        state.draft.repos[index].start_server = *checked;
                        state.draft_changed(cx);
                    })),
            )
            .child(self.field(
                field_id("server-command"),
                "Server command",
                &repo.command.input,
                Presentation {
                    mono: true,
                    readonly: read_only,
                    helper: if read_only { "Edit this command in the settings file." } else { "Placeholders: {port}, {branch}, {slug}, {keys}." },
                    ..Presentation::default()
                },
            ))
            .child(self.field(field_id("server-url"), "Server URL", &repo.url, Presentation { mono: true, ..Presentation::default() }))
            .child(self.field(field_id("server-port"), "Port", &repo.port, Presentation { width: Some(96.), ..Presentation::default() }))
            .child(self.field(field_id("base"), "Base branch", &repo.base, Presentation { mono: true, ..Presentation::default() }))
            .into_any_element()
    }

    fn connection_message(&self, target: Option<&ConnectionTarget>, id: SharedString) -> Option<impl IntoElement> {
        let message = self.state.connection_message.as_ref().filter(|message| message.target.as_ref() == target)?;
        let theme = self.cx.theme();
        Some(
            div()
                .id(id.clone())
                .accessibility_id(id)
                .test_support()
                .role(Role::Label)
                .aria_label(message.text.clone())
                .text_size(ROW_META_FONT)
                .text_color(if message.error { theme.danger } else { theme.success })
                .child(message.text.clone()),
        )
    }

    fn connection_card(&self, target: &ConnectionTarget) -> impl IntoElement + use<> {
        let cx = self.cx;
        let state = self.state;
        let theme = cx.theme();
        let service = target.service;
        let tracker_id = target.tracker.as_deref();
        let configured = tracker_id.and_then(|id| state.desk().tracker(id));
        let label = match (configured, tracker_id) {
            (Some(tracker), Some(id)) => format!("{} · {} ({id})", service.name(), tracker.site()),
            _ => service.name().to_owned(),
        };
        let current = state.connections.iter().find(|status| status.service == service && status.tracker_id.as_deref() == tracker_id);
        let (status, connected) = match current.map(|connection| (connection.state, connection.account.as_deref())) {
            Some((ConnectionState::Own, Some(account))) => (format!("Connected · {account}"), true),
            Some((ConnectionState::Own, None)) => ("Connected".into(), true),
            Some((ConnectionState::Shared, _)) => ("Using the shared token".into(), true),
            Some((ConnectionState::Off, _)) => ("Not connected".into(), false),
            None if tracker_id.is_some() && configured.is_none() => ("Not connected".into(), false),
            None => ("Checking connection…".into(), false),
        };
        let button = |suffix: &str, label: &'static str| {
            let id = target.element_id(suffix);
            Button::new(id.clone()).accessibility_id(id).desk_label(label).small().disabled(state.connection_busy())
        };
        let id = target.element_id("");
        let status_id = target.element_id("-status");
        let form = match &state.connection_edit {
            Some(ConnectionEdit::Connect(form)) if &form.target == target => Some(form),
            _ => None,
        };
        let confirm = matches!(&state.connection_edit, Some(ConnectionEdit::Disconnect(value)) if value == target);
        let cancel = |suffix: &str| button(suffix, "Cancel").ghost().on_click(cx.listener(|state, _, window, cx| state.cancel_connection_edit(window, cx)));
        let problem = tracker_id.filter(|_| configured.is_some()).and_then(|id| state.tracker_problem(state.desk(), id));
        let problem_id = if tracker_id == Some("jira") { "settings-connections-tracker-status".into() } else { target.element_id("-problem") };
        let retry_id = if tracker_id == Some("jira") { "settings-connections-tracker-retry".into() } else { target.element_id("-retry") };
        let open_target = target.clone();
        let disconnect_target = target.clone();
        v_flex()
            .id(id.clone())
            .accessibility_id(id)
            .test_support()
            .role(Role::Group)
            .aria_label(label.clone())
            .gap_2()
            .p_3()
            .rounded_md()
            .border_1()
            .border_color(theme.border)
            .child(
                h_flex()
                    .gap_2()
                    .justify_between()
                    .child(
                        v_flex().flex_1().min_w_0().gap_1().child(div().text_size(UI_FONT).font_medium().child(label)).child(
                            div()
                                .id(status_id.clone())
                                .accessibility_id(status_id)
                                .test_support()
                                .role(Role::Label)
                                .aria_label(status.clone())
                                .text_size(ROW_META_FONT)
                                .text_color(if connected { theme.success } else { theme.muted_foreground })
                                .child(status),
                        ),
                    )
                    .child(
                        h_flex()
                            .flex_shrink_0()
                            .gap_2()
                            .child(
                                self.reveal(
                                    target.element_id("-open"),
                                    button("-open", if connected { "Reconnect" } else { "Connect" })
                                        .when(connected, |button| button.outline())
                                        .when(!connected, |button| button.primary())
                                        .when_some(state.connection_buttons.get(target), |button, focus| button.track_focus(focus))
                                        .on_click(cx.listener(move |state, _, window, cx| state.open_connect(open_target.clone(), window, cx))),
                                ),
                            )
                            .when((connected || configured.is_some()) && service != Service::Github, |row| {
                                row.child(self.reveal(
                                    target.element_id("-disconnect"),
                                    button("-disconnect", "Disconnect").outline().on_click(cx.listener(move |state, _, _, cx| {
                                        if !state.connection_busy() {
                                            state.connection_edit = Some(ConnectionEdit::Disconnect(disconnect_target.clone()));
                                            state.connection_message = None;
                                            cx.notify();
                                        }
                                    })),
                                ))
                            }),
                    ),
            )
            .when_some(form, |card, form| {
                card.child(
                    v_flex()
                        .gap_2()
                        .children(form.fields.iter().map(|(field, input, _)| {
                            let (suffix, label, _) = connect_field(*field);
                            let label = if service == Service::Linear && *field == ConnectField::Token { "Personal API key" } else { label };
                            let id = target.element_id(suffix);
                            let control = Input::new(input)
                                .text_size(UI_FONT)
                                .id(id.clone())
                                .accessibility_id(id.clone())
                                .aria_label(label)
                                .disabled(state.connection_busy())
                                .when(*field == ConnectField::Token, |input| input.content_type(InputContentType::Password));
                            v_flex()
                                .gap_1()
                                .child(muted(label, cx))
                                .child(FocusReveal { focus: Some(input.read(cx).focus_handle(cx)), ..self.reveal(&id, control) })
                        }))
                        .child(if service == Service::Slack {
                            let hint = "Use a User Token (xoxp-) for Summary mentions and DMs. A Bot Token (xoxb-) can read deploy channels it can access.";
                            let id = target.element_id("-hint");
                            muted(hint, cx).id(id.clone()).accessibility_id(id).test_support().role(Role::Label).aria_label(hint).into_any_element()
                        } else {
                            muted(service.needs(), cx).into_any_element()
                        })
                        .child(
                            h_flex()
                                .gap_2()
                                .when_some(service.token_page(), |row, url| {
                                    row.child(self.reveal(
                                        target.element_id("-token-page"),
                                        button("-token-page", "Open token page").link().on_click(move |_, _, cx| cx.open_url(url)),
                                    ))
                                })
                                .child(div().flex_1())
                                .child(self.reveal(target.element_id("-cancel"), cancel("-cancel")))
                                .child(
                                    self.reveal(
                                        target.element_id("-submit"),
                                        button("-submit", "Connect")
                                            .primary()
                                            .loading(state.connection_task.is_some())
                                            .on_click(cx.listener(|state, _, window, cx| state.submit_connection_edit(window, cx))),
                                    ),
                                ),
                        ),
                )
            })
            .when(service == Service::Github, |card| {
                let hint = service.needs();
                let id = target.element_id("-hint");
                card.child(muted(hint, cx).id(id.clone()).accessibility_id(id).test_support().role(Role::Label).aria_label(hint))
            })
            .when(confirm, |card| {
                card.child(muted(format!("Disconnect {} from {}?", service.name(), state.desk().name), cx)).child(
                    h_flex().gap_2().justify_end().child(self.reveal(target.element_id("-disconnect-cancel"), cancel("-disconnect-cancel"))).child(
                        self.reveal(
                            target.element_id("-disconnect-confirm"),
                            button("-disconnect-confirm", "Confirm disconnect")
                                .danger()
                                .loading(state.connection_task.is_some())
                                .on_click(cx.listener(|state, _, window, cx| state.submit_connection_edit(window, cx))),
                        ),
                    ),
                )
            })
            .children(self.connection_message(Some(target), target.element_id("-message")))
            .when_some(problem, |card, reason| {
                card.child(
                    h_flex()
                        .gap_2()
                        .items_start()
                        .child(
                            div()
                                .id(problem_id)
                                .test_support()
                                .role(Role::Label)
                                .aria_label(reason.to_owned())
                                .text_size(ROW_META_FONT)
                                .text_color(theme.warning)
                                .child(reason.to_owned()),
                        )
                        .child(self.retry_statuses(retry_id, true)),
                )
            })
    }

    fn connections(&self) -> Vec<AnyElement> {
        let cx = self.cx;
        let desk = self.state.desk();
        let theme = cx.theme();
        let busy = self.state.connection_busy();
        let mut trackers: Vec<_> = desk.trackers.iter().map(|entry| ConnectionTarget::for_tracker(&entry.id, &entry.tracker)).collect();
        if trackers.is_empty() {
            trackers.push(ConnectionTarget::default_for(Service::Jira));
        }
        if let Some(ConnectionEdit::Connect(form)) = &self.state.connection_edit
            && form.target.tracker.is_some()
            && !trackers.contains(&form.target)
        {
            trackers.push(form.target.clone());
        }
        let removed_tracker = self
            .state
            .connection_message
            .as_ref()
            .and_then(|message| message.target.as_ref())
            .filter(|target| target.tracker.is_some() && !trackers.contains(target));
        let services = v_flex()
            .gap_2()
            .child(
                h_flex().gap_2().justify_between().child(div().text_size(UI_FONT).font_medium().child("Trackers")).child(
                    Button::new("settings-desk-rename")
                        .accessibility_id("settings-desk-rename")
                        .small()
                        .ghost()
                        .desk_label("Rename desk…")
                        .disabled(busy)
                        .on_click(cx.listener(|state, _, window, cx| state.open_rename(window, cx))),
                ),
            )
            .when_some(
                match &self.state.connection_edit {
                    Some(ConnectionEdit::Rename(input)) => Some(input),
                    _ => None,
                },
                |column, input| {
                    column
                        .child(muted("Desk name", cx))
                        .child(FocusReveal {
                            focus: Some(input.read(cx).focus_handle(cx)),
                            ..self.reveal(
                                "desk-name",
                                Input::new(input)
                                    .text_size(UI_FONT)
                                    .id("settings-desk-name")
                                    .accessibility_id("settings-desk-name")
                                    .aria_label("Desk name")
                                    .disabled(busy),
                            )
                        })
                        .child(
                            h_flex()
                                .gap_2()
                                .justify_end()
                                .child(
                                    Button::new("settings-desk-rename-cancel")
                                        .accessibility_id("settings-desk-rename-cancel")
                                        .small()
                                        .ghost()
                                        .desk_label("Cancel")
                                        .disabled(busy)
                                        .on_click(cx.listener(|state, _, window, cx| state.cancel_connection_edit(window, cx))),
                                )
                                .child(
                                    Button::new("settings-desk-rename-submit")
                                        .accessibility_id("settings-desk-rename-submit")
                                        .small()
                                        .primary()
                                        .desk_label("Rename")
                                        .disabled(busy)
                                        .on_click(cx.listener(|state, _, window, cx| state.submit_connection_edit(window, cx))),
                                ),
                        )
                },
            )
            .children(self.connection_message(None, "settings-desk-rename-message".into()))
            .child(h_flex().gap_2().children(
                [(Service::Jira, "settings-trackers-add-jira", "Add Jira"), (Service::Linear, "settings-trackers-add-linear", "Add Linear")].into_iter().map(
                    |(service, id, label)| {
                        Button::new(id)
                            .accessibility_id(id)
                            .small()
                            .outline()
                            .desk_label(label)
                            .disabled(busy)
                            .on_click(cx.listener(move |state, _, window, cx| state.add_tracker(service, window, cx)))
                    },
                ),
            ))
            .children(trackers.iter().map(|target| self.connection_card(target)))
            .when_some(removed_tracker, |section, target| section.children(self.connection_message(Some(target), target.element_id("-message"))))
            .when(!desk.projects.is_empty(), |section| {
                section.child(muted("Projects", cx)).children(desk.projects.iter().map(|project| {
                    let key = &project.key;
                    let id = format!("settings-project-{key}-tracker");
                    h_flex().gap_2().justify_between().child(div().text_size(UI_FONT).child(key.clone())).child(self.tracker_picker(
                        id,
                        format!("Tracker for {key}"),
                        &self.state.draft.projects[key].tracker,
                    ))
                }))
            })
            .children(
                Service::ALL
                    .into_iter()
                    .filter(|service| service.tracker_id().is_none())
                    .map(|service| self.connection_card(&ConnectionTarget::default_for(service))),
            );
        let repos = v_flex()
            .id("settings-connections-repos")
            .test_support()
            .track_focus(&self.state.connections_repos)
            .gap_2()
            .border_t_1()
            .border_color(theme.border)
            .pt_3()
            .child(div().text_size(UI_FONT).font_medium().child("Repositories"))
            .when(self.state.draft.repos.is_empty(), |section| section.child(muted("No repositories yet.", cx)))
            .children(self.state.draft.repos.iter().enumerate().map(|(ix, entry)| {
                let repo = &entry.source;
                let checked = self.state.desk_draft().repos.contains(&repo.id);
                let forge = repo.forge.as_ref().or_else(|| self.state.backend.forge_refs.get(&repo.id));
                self.reveal(
                    format!("repo-{}", repo.id),
                    h_flex()
                        .gap_2()
                        .h_8()
                        .child(
                            Checkbox::new(SharedString::from(format!("settings-connections-repo-{}", repo.id)))
                                .label(repo.id.clone())
                                .small()
                                .text_size(px(12.))
                                .checked(checked)
                                .on_click(cx.listener(move |state, checked: &bool, _, cx| {
                                    let id = state.draft.repos[ix].source.id.clone();
                                    let repos = &mut state.desk_draft_mut().repos;
                                    repos.retain(|listed| *listed != id);
                                    if *checked {
                                        repos.push(id);
                                    }
                                    state.draft_changed(cx);
                                })),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(ROW_META_FONT)
                                .text_color(theme.muted_foreground)
                                .font_family(theme.mono_font_family.clone())
                                .child(repo.path.display().to_string()),
                        )
                        .child(muted(forge.map_or_else(|| "No pull request host".into(), forge_label), cx))
                        .when_some(self.state.backend.forge_problems.get(&repo.id), |row, reason| {
                            row.child(div().max_w(px(200.)).truncate().text_size(ROW_META_FONT).text_color(theme.danger).child(reason.clone()))
                        }),
                )
            }))
            .child(self.repository_add(desk));
        vec![services.into_any_element(), repos.into_any_element()]
    }

    fn repository_add(&self, desk: &Desk) -> AnyElement {
        let cx = self.cx;
        let Some(form) = &self.state.repo_add else {
            return self
                .reveal(
                    "add-repo",
                    Button::new("settings-connections-repo-add")
                        .small()
                        .outline()
                        .desk_label("Add repository…")
                        .on_click(cx.listener(|state, _, window, cx| state.open_repo_add(window, cx))),
                )
                .into_any_element();
        };
        let forge = form.probe.as_ref().filter(|(path, _)| form.path.value(cx).trim() == *path).and_then(|(_, probe)| probe.as_ref().ok()).map(|(_, forge)| {
            forge.as_ref().map_or_else(|| "No pull request host found in origin. Pull requests stay off for this repository.".to_owned(), forge_label)
        });
        v_flex()
            .gap_2()
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(div().flex_1().child(self.field(
                        "settings-connections-repo-add-path",
                        "Folder",
                        &form.path,
                        Presentation { mono: true, helper: "A local git repository.", ..Presentation::default() },
                    )))
                    .child(
                        Button::new("settings-connections-repo-add-choose")
                            .outline()
                            .small()
                            .desk_label("Choose…")
                            .disabled(form.choosing.is_some())
                            .on_click(cx.listener(|state, _, window, cx| state.choose_repo(window, cx))),
                    ),
            )
            .child(self.field("settings-connections-repo-add-id", "Id", &form.id, Presentation { width: Some(160.), ..Presentation::default() }))
            .when_some(forge, |column, forge| column.child(div().id("settings-connections-repo-add-forge").test_support().child(muted(forge, cx))))
            .when_some(form.error.as_ref(), |column, error| {
                column.child(
                    div().id("settings-connections-repo-add-error").test_support().text_size(ROW_META_FONT).text_color(cx.theme().danger).child(error.clone()),
                )
            })
            .child(
                h_flex()
                    .gap_2()
                    .child(Button::new("settings-connections-repo-add-cancel").ghost().small().desk_label("Cancel").on_click(cx.listener(
                        |state, _, window, cx| {
                            state.repo_add = None;
                            state.connections_repos.focus(window, cx);
                            cx.notify();
                        },
                    )))
                    .child(
                        Button::new("settings-connections-repo-add-confirm")
                            .primary()
                            .small()
                            .desk_label(if desk.projects.is_empty() { "Add to all desks".into() } else { format!("Add to {}", desk.name) })
                            .loading(form.task.is_some())
                            .on_click(cx.listener(|state, _, window, cx| state.probe_repo(true, window, cx))),
                    ),
            )
            .into_any_element()
    }

    fn tracker_picker(&self, id: String, label: String, tracker: &TrackerPicker) -> FocusReveal {
        let cx = self.cx;
        let element = Select::new(&tracker.picker)
            .text_size(UI_FONT)
            .id(id.clone())
            .accessibility_label(label)
            .placeholder("No tracker")
            .small()
            .w(px(240.))
            .disabled(self.state.desk().trackers.is_empty() || self.state.connection_busy());
        FocusReveal { focus: Some(tracker.picker.read(cx).focus_handle(cx)), ..self.reveal(id, element) }
    }

    fn views(&self) -> AnyElement {
        let cx = self.cx;
        let index = self.state.view;
        let views = &self.state.desk_draft().views;
        let theme = cx.theme();
        let editor = views.get(index).map(|view| {
            let id = &self.desk_views()[index].id;
            let helper = match self.state.desk().tracker(view.tracker.id(cx)) {
                Some(Tracker::Jira { .. }) => "JQL. A query Jira rejects shows an error on the view’s tab.",
                Some(Tracker::Linear { .. }) => "Linear JSON IssueFilter. Use {} to match all issues.",
                None => "Connect a tracker to run the query.",
            };
            v_flex()
                .gap_3()
                .border_t_1()
                .border_color(theme.border)
                .pt_3()
                .child(
                    v_flex()
                        .gap_1()
                        .child(self.field(format!("settings-views-{index}-name"), "Name", &view.name, Presentation::default()))
                        .child(div().font_family(theme.mono_font_family.clone()).child(muted(format!("id: {id}"), cx))),
                )
                .child(v_flex().gap_1().child(muted("Tracker", cx)).child(self.tracker_picker(
                    format!("settings-views-{index}-tracker"),
                    "View tracker".into(),
                    &view.tracker,
                )))
                .child(self.field(
                    format!("settings-views-{index}-query"),
                    "Query",
                    &view.query,
                    Presentation { mono: true, helper, ..Presentation::default() },
                ))
                .child(
                    v_flex().gap_1().child(muted("Group by", cx)).child(
                        h_flex().gap_1().flex_wrap().children(
                            [
                                (GroupBy::Status, "Status"),
                                (GroupBy::Sprint, "Sprint"),
                                (GroupBy::Project, "Project"),
                                (GroupBy::Assignee, "Assignee"),
                                (GroupBy::None, "None"),
                            ]
                            .into_iter()
                            .map(|(group, label)| {
                                choice(
                                    SharedString::from(format!("settings-views-{index}-group-{}", label.to_ascii_lowercase())),
                                    label,
                                    group == view.group_by,
                                )
                                .on_click(cx.listener(move |state, _, _, cx| {
                                    if state.desk_draft().views[index].group_by != group {
                                        state.desk_draft_mut().views[index].group_by = group;
                                        state.draft_changed(cx);
                                    }
                                }))
                            }),
                        ),
                    ),
                )
                .into_any_element()
        });
        let rows =
            v_flex().w_full().max_h(px(168.)).overflow_y_scrollbar().children(views.iter().zip(self.desk_views()).enumerate().map(|(ix, (draft, value))| {
                let name = if value.name.is_empty() { "Unnamed view".into() } else { value.name.clone() };
                let ax_name = if name.trim().is_empty() { "Unnamed view" } else { &name };
                // The review assigns IDs to unsaved views from the current name and order.
                // Use the draft's existing field entity until a persistent ID is saved.
                let (key, label) = match &draft.saved {
                    Some(saved) => (saved.id.clone(), format!("{ax_name} ({})", saved.id)),
                    None => (format!("draft:{}", draft.name.id()), format!("{ax_name} (draft {})", ix + 1)),
                };
                let ax_id = |part| format!("settings-view-{part}-{key}");
                let move_by = |suffix, icon, delta: isize, disabled: bool| {
                    Button::new(SharedString::from(format!("settings-views-{ix}-{suffix}")))
                        .accessibility_id(ax_id(suffix))
                        .ghost()
                        .xsmall()
                        .icon(icon)
                        .tooltip(if delta < 0 { "Move view up" } else { "Move view down" })
                        .accessibility_label(format!("Move {label} {suffix}"))
                        .disabled(disabled)
                        .on_click(cx.listener(move |state, _, _, cx| {
                            cx.stop_propagation();
                            let to = ix.saturating_add_signed(delta);
                            state.desk_draft_mut().views.swap(ix, to);
                            if state.view == ix {
                                state.view = to;
                            } else if state.view == to {
                                state.view = ix;
                            }
                            state.draft_changed(cx);
                        }))
                };
                ListItem::new(SharedString::from(format!("settings-views-{ix}")))
                    .accessibility_id(ax_id("row"))
                    .h_7()
                    .py_0()
                    .text_size(UI_FONT)
                    .selected(ix == index)
                    .role(Role::ListItem)
                    .aria_selected(ix == index)
                    .accessibility_label(label.clone())
                    .child(
                        h_flex()
                            .gap_2()
                            .w_full()
                            .child(div().truncate().max_w(px(150.)).child(name.clone()))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(ROW_META_FONT)
                                    .text_color(theme.muted_foreground)
                                    .font_family(theme.mono_font_family.clone())
                                    .child(value.query.clone()),
                            )
                            .child(Tag::secondary().small().child(group_label(value.group_by)))
                            .child(move_by("up", IconName::ChevronUp, -1, ix == 0))
                            .child(move_by("down", IconName::ChevronDown, 1, ix + 1 == views.len()))
                            .child(
                                Button::new(SharedString::from(format!("settings-views-{ix}-remove")))
                                    .accessibility_id(ax_id("remove"))
                                    .ghost()
                                    .xsmall()
                                    .icon(IconName::Delete)
                                    .tooltip("Remove view")
                                    .accessibility_label(format!("Remove {label}"))
                                    .on_click(cx.listener(move |state, _, _, cx| {
                                        cx.stop_propagation();
                                        state.desk_draft_mut().views.remove(ix);
                                        state.view =
                                            if state.view > ix { state.view - 1 } else { state.view.min(state.desk_draft().views.len().saturating_sub(1)) };
                                        state.draft_changed(cx);
                                    })),
                            ),
                    )
                    .on_click(cx.listener(move |state, _, _, cx| {
                        state.view = ix;
                        cx.notify();
                    }))
            }));
        v_flex()
            .gap_3()
            .child(muted("You can also ask an agent to add a view. It runs hj-desk view add and the view appears here and as a tab.", cx))
            .child(
                h_flex().justify_between().child(muted(format!("Views ({})", views.len()), cx)).child(
                    Button::new("settings-views-add")
                        .accessibility_id("settings-views-add")
                        .desk_label("Add view")
                        .icon(IconName::Plus)
                        .outline()
                        .small()
                        .on_click(cx.listener(|state, _, window, cx| {
                            let view = ViewDraft::new(state.desk(), None, window, cx);
                            view.name.focus(cx).focus(window, cx);
                            state.view = state.desk_draft().views.len();
                            state.desk_draft_mut().views.push(view);
                            state.draft_changed(cx);
                        })),
                ),
            )
            .when(views.is_empty(), |section| section.child(muted("No views yet", cx)))
            .when(!views.is_empty(), |section| section.child(rows))
            .children(editor)
            .into_any_element()
    }

    fn sentence(&self, id: impl Into<SharedString>, text: &str, on: bool) -> AnyElement {
        let theme = self.cx.theme();
        div()
            .id(id.into())
            .test_support()
            .role(Role::Label)
            .aria_label(text.to_owned())
            .text_size(UI_FONT)
            .text_color(if on { theme.foreground } else { theme.muted_foreground })
            .child(text.to_owned())
            .into_any_element()
    }

    fn status_control(&self, id: SharedString, label: &str, draft: &StatusDraft) -> AnyElement {
        let workflow = self.state.workflow(self.state.project.as_deref().unwrap(), self.cx);
        if matches!(workflow, Workflow::Unavailable { .. }) {
            return self.field(id, "Status name", &draft.field, Presentation { width: Some(240.), ..Presentation::default() });
        }
        let cx = self.cx;
        let issue =
            self.review.issues.iter().find(|issue| self.visible(issue) && issue.field.as_ref().is_some_and(|(entity, _)| *entity == draft.picker.entity_id()));
        v_flex()
            .gap_1()
            .w(px(240.))
            .child(FocusReveal {
                focus: Some(draft.picker.read(cx).focus_handle(cx)),
                ..self.reveal(
                    &id,
                    Select::new(&draft.picker)
                        .text_size(UI_FONT)
                        .id(id.clone())
                        .small()
                        .w_full()
                        .placeholder("Pick a status")
                        .accessibility_label(label.to_owned())
                        .disabled(matches!(workflow, Workflow::Loading)),
                )
            })
            .when_some(issue, |column, issue| {
                column.child(
                    div()
                        .id(SharedString::from(format!("{id}-error")))
                        .test_support()
                        .role(Role::Label)
                        .aria_label(issue.reason.clone())
                        .text_size(ROW_META_FONT)
                        .text_color(cx.theme().danger)
                        .child(issue.reason.clone()),
                )
            })
            .into_any_element()
    }

    fn retry_statuses(&self, id: impl Into<SharedString>, all_projects: bool) -> FocusReveal {
        let id = id.into();
        let retrying = self
            .state
            .desk()
            .projects
            .iter()
            .any(|project| (all_projects || self.state.project.as_ref() == Some(&project.key)) && self.state.status_retry.contains(&project.key));
        self.reveal(
            id.clone(),
            Button::new(id)
                .ghost()
                .xsmall()
                .desk_label("Retry")
                .disabled(retrying)
                .on_click(self.cx.listener(move |state, _, window, cx| state.retry_statuses(all_projects, window, cx))),
        )
    }

    fn workflow_note(&self, key: &str) -> Option<AnyElement> {
        let cx = self.cx;
        match self.state.workflow(key, cx) {
            Workflow::Ready(_) => None,
            Workflow::Loading => {
                Some(h_flex().gap_2().child(Spinner::new().xsmall()).child(muted(format!("Loading {key}’s statuses…"), cx)).into_any_element())
            }
            Workflow::Unavailable { reason, retry } => Some(
                h_flex()
                    .gap_2()
                    .child(
                        div()
                            .id("settings-automation-statuses-problem")
                            .test_support()
                            .text_size(ROW_META_FONT)
                            .text_color(cx.theme().warning)
                            .child(format!("Could not read {key}’s statuses: {reason}. Type the status name.")),
                    )
                    .when(retry, |row| row.child(self.retry_statuses("settings-automation-statuses-retry", false)))
                    .into_any_element(),
            ),
        }
    }

    fn project_picker(&self) -> FocusReveal {
        FocusReveal {
            focus: Some(self.state.projects.read(self.cx).focus_handle(self.cx)),
            ..self.reveal(
                "automation-project",
                Select::new(&self.state.projects)
                    .text_size(UI_FONT)
                    .id("settings-automation-project")
                    .accessibility_label("Ticket project")
                    .small()
                    .w(px(240.)),
            )
        }
    }

    fn automation(&self) -> AnyElement {
        let cx = self.cx;
        let Some(key) = self.state.project.as_deref() else {
            return muted("This Desk has no ticket projects to automate.", cx).into_any_element();
        };
        let draft = self.state.project_draft();
        let step = |id: &str, title: &str, status: &StatusDraft, index: usize| {
            v_flex()
                .gap_2()
                .border_t_1()
                .border_color(cx.theme().border)
                .pt_3()
                .child(h_flex().items_start().gap_2().child(div().w(px(220.)).text_size(UI_FONT).child(title.to_owned())).child(self.status_control(
                    id.to_owned().into(),
                    title,
                    status,
                )))
                .child(self.sentence(format!("{id}-sentence"), &self.review.projects[key].status_sentences[index], !status.field.value(cx).trim().is_empty()))
        };
        v_flex()
            .gap_3()
            .when(self.state.desk().projects.len() > 1, |column| column.child(self.project_picker()))
            .child(muted(format!("{key} tickets move through {key}’s own statuses."), cx))
            .children(self.workflow_note(key))
            .child(step("settings-automation-on-start", "When I take a ticket", &draft.on_start, 0))
            .child(step("settings-automation-on-pr-opened", "When I open a pull request", &draft.on_pr_opened, 1))
            .into_any_element()
    }

    fn deploy_rules(&self) -> AnyElement {
        let cx = self.cx;
        let project = self.state.project.as_deref().map(|key| (key, self.state.project_draft()));
        let deploys =
            project.into_iter().flat_map(|(key, draft)| draft.deploys.iter().enumerate().map(move |(ix, rule)| (key, ix, rule))).map(|(key, ix, rule)| {
                let theme = cx.theme();
                let id = |key| SharedString::from(format!("settings-automation-deploys-{ix}-{key}"));
                let repo_button = |repo: Option<String>| {
                    let selected = repo == rule.repo;
                    let label = repo.clone().unwrap_or_else(|| "Any".into());
                    choice(id(label.clone()), label, selected).on_click(cx.listener(move |state, _, _, cx| {
                        if state.project_draft_mut().deploys[ix].repo != repo {
                            state.project_draft_mut().deploys[ix].repo.clone_from(&repo);
                            state.draft_changed(cx);
                        }
                    }))
                };
                let missing_repo = self.review.issues.iter().find(|issue| {
                    issue.project == self.state.project
                        && issue.section == Section::Automation
                        && issue.index == Some(ix)
                        && issue.field.is_none()
                        && self.visible(issue)
                });
                v_flex()
                    .gap_2()
                    .border_t_1()
                    .border_color(theme.border)
                    .pt_3()
                    .child(
                        self.reveal(
                            id("header".into()),
                            h_flex()
                                .gap_2()
                                .h_7()
                                .justify_between()
                                .child(Switch::new(id("enabled".into())).small().label(format!("Deploy rule {}", ix + 1)).checked(rule.enabled).on_click(
                                    cx.listener(move |state, checked: &bool, _, cx| {
                                        state.project_draft_mut().deploys[ix].enabled = *checked;
                                        state.draft_changed(cx);
                                    }),
                                ))
                                .child(
                                    Button::new(id("remove".into()))
                                        .ghost()
                                        .xsmall()
                                        .icon(IconName::Delete)
                                        .tooltip("Remove rule")
                                        .accessibility_label(format!("Remove deploy rule {}", ix + 1))
                                        .on_click(cx.listener(move |state, _, _, cx| {
                                            state.project_draft_mut().deploys.remove(ix);
                                            state.draft_changed(cx);
                                        })),
                                ),
                        ),
                    )
                    .child(
                        v_flex()
                            .pl_7()
                            .gap_3()
                            .child(self.sentence(id("sentence".into()), &self.review.projects[key].deploy_sentences[ix], rule.enabled))
                            .child(
                                v_flex()
                                    .gap_1()
                                    .child(muted("Repository", cx))
                                    .child(self.reveal(
                                        id("repository".into()),
                                        h_flex().flex_wrap().gap_1().child(repo_button(None)).children(
                                            self.review.config.repos.iter().filter(|repo| repo.in_project(key)).map(|repo| repo_button(Some(repo.id.clone()))),
                                        ),
                                    ))
                                    .when_some(missing_repo, |field, issue| {
                                        field.child(div().text_size(ROW_META_FONT).text_color(theme.danger).child(issue.reason.clone()))
                                    }),
                            )
                            .child(self.field(id("branch".into()), "Merged into", &rule.branch, Presentation { mono: true, ..Presentation::default() }))
                            .child(self.field(id("channel".into()), "Slack channel ID", &rule.channel, Presentation { mono: true, ..Presentation::default() }))
                            .child(self.field(
                                id("contains".into()),
                                "Message contains",
                                &rule.contains,
                                Presentation { helper: "Upper and lower case are treated the same.", ..Presentation::default() },
                            ))
                            .child(v_flex().gap_1().child(muted("Move tickets to", cx)).child(self.status_control(
                                id("status".into()),
                                "Move tickets to",
                                &rule.status,
                            ))),
                    )
            });
        v_flex()
            .gap_3()
            .border_t_1()
            .border_color(cx.theme().border)
            .pt_3()
            .child(div().text_size(UI_FONT).font_medium().child("Slack deploy rules"))
            .when_some(self.state.backend.slack_problems.get(&self.state.desk().name), |column, problem| {
                column.child(div().text_size(ROW_META_FONT).text_color(cx.theme().danger).child(problem.clone()))
            })
            .child(self.field(
                "settings-automation-poll-seconds",
                "Deploy check interval (seconds)",
                &self.state.draft.poll_seconds,
                Presentation {
                    width: Some(96.),
                    helper: "How often to check Slack for deploy messages. Minimum 10 seconds. Applies to every project.",
                    ..Presentation::default()
                },
            ))
            .children(deploys)
            .when(project.is_some(), |column| {
                column.child(
                    self.reveal(
                        "add-deploy",
                        SemanticButton(
                            Button::new("settings-automation-add-deploy")
                                .icon(IconName::Plus)
                                .desk_label("Add deploy rule")
                                .outline()
                                .small()
                                .on_click(cx.listener(|state, _, window, cx| state.add_deploy(window, cx))),
                        )
                        .on_a11y_action(AccessibleAction::Click, {
                            let editor = cx.entity().downgrade();
                            let press = move |_: Option<&_>, window: &mut Window, cx: &mut App| {
                                let _ = editor.update(cx, |state, cx| state.add_deploy(window, cx));
                            };
                            #[cfg(test)]
                            if let Some(probe) = cx.try_global::<tests::DeployPressProbe>() {
                                let press = press.clone();
                                probe.0.replace(Some(std::rc::Rc::new(move |window, cx| press(None, window, cx))));
                            }
                            press
                        })
                        .on_a11y_action(AccessibleAction::ScrollIntoView, {
                            let scroll = self.state.pane_scroll.clone();
                            move |_, window, _| {
                                scroll.scroll_to_bottom();
                                window.refresh();
                            }
                        }),
                    ),
                )
            })
            .into_any_element()
    }

    fn editors(&self) -> AnyElement {
        let cx = self.cx;
        let editors = &self.state.draft.editors;
        let checked = editors.iter().filter(|editor| editor.enabled).count();
        v_flex()
            .gap_3()
            .child(muted("Checked editors appear under Open with in every folder’s menu.", cx))
            .children(editors.iter().enumerate().map(|(index, editor)| {
                let last = editor.enabled && checked == 1;
                h_flex()
                    .gap_3()
                    .items_end()
                    .child(
                        div().w(px(136.)).pb_2().child(
                            Checkbox::new(SharedString::from(format!("settings-editors-{index}-enabled")))
                                .label(editor.name.clone())
                                .checked(editor.enabled)
                                .small()
                                .text_size(px(12.))
                                .disabled(last)
                                .when(last, |check| check.tooltip("Keep at least one editor"))
                                .on_click(cx.listener(move |state, checked: &bool, _, cx| {
                                    state.draft.editors[index].enabled = *checked;
                                    state.draft_changed(cx);
                                })),
                        ),
                    )
                    .child(self.field(
                        format!("settings-editors-{index}-app"),
                        "App name",
                        &editor.app,
                        Presentation { disabled: !editor.enabled, width: Some(240.), ..Presentation::default() },
                    ))
            }))
            .child(muted("The macOS app name, as open -a takes it.", cx))
            .into_any_element()
    }
}

impl Settings {
    fn status(&self, review: &Review, entity: &Entity<Self>, cx: &App) -> AnyElement {
        let theme = cx.theme();
        let disk_changed = self.problem.as_deref() == Some(DISK_CHANGED);
        if let Some(problem) = self.problem.as_ref().filter(|_| !disk_changed) {
            return div().text_size(ROW_META_FONT).text_color(theme.danger).child(problem.clone()).into_any_element();
        }
        if self.show_errors && !review.issues.is_empty() {
            let count = review.issues.len();
            return div()
                .text_size(ROW_META_FONT)
                .text_color(theme.danger)
                .child(format!("Fix {count} {} to save", if count == 1 { "field" } else { "fields" }))
                .into_any_element();
        }
        if review.dirty && (self.external_change || disk_changed) {
            let view = entity.downgrade();
            return h_flex()
                .min_w_0()
                .gap_2()
                .child(
                    div()
                        .id("settings-disk-changed")
                        .test_support()
                        .role(Role::Label)
                        .aria_label(DISK_CHANGED)
                        .flex_1()
                        .min_w_0()
                        .text_size(ROW_META_FONT)
                        .text_color(theme.warning)
                        .child(DISK_CHANGED),
                )
                .when(self.external_change, |status| {
                    status.child(Button::new("settings-reload").desk_label("Reload").ghost().small().flex_shrink_0().disabled(self.connection_busy()).on_click(
                        move |_, window, cx| {
                            let _ = view.update(cx, |state, cx| state.reload(state.latest.clone(), window, cx));
                        },
                    ))
                })
                .into_any_element();
        }
        if review.dirty { muted("Unsaved changes", cx).into_any_element() } else { div().into_any_element() }
    }
}

impl Render for Settings {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let review = self.review(cx);
        if self.invalid_desks != review.invalid_desks {
            let invalid = review.invalid_desks.clone();
            self.desks.update(cx, |picker, cx| picker.set_items(desk_picks(&self.base, &invalid), window, cx));
            self.invalid_desks = invalid;
        }
        let focused = window.focused(cx);
        let reveal_focus = std::mem::take(&mut self.reveal_focus) || focused != self.pane_focus;
        self.pane_focus = focused;
        let review = self.review(cx);
        let view = SettingsView { state: self, review, cx, reveal_focus };
        let theme = cx.theme();
        let nav_row = |section: Section| {
            let selected = self.section == section;
            let invalid =
                review.issues.iter().any(|issue| issue.section == section && (issue.desk.is_none() || issue.desk == self.desk) && view.visible(issue));
            let id = SharedString::from(format!("settings-nav-{}", section.id()));
            ListItem::new(id.clone())
                .accessibility_id(id)
                .h_7()
                .py_0()
                .text_size(UI_FONT)
                .selected(selected)
                // macOS exposes the ListItem click handler as AXPress; ListBoxOption only exposes selection.
                .role(Role::ListItem)
                .aria_selected(selected)
                .when(selected, |row| row.aria_active_descendant())
                .accessibility_label(if invalid { format!("{} (invalid)", section.title()) } else { section.title().to_owned() })
                .child(section.title())
                .when(invalid, |row| row.suffix(|_, cx| Icon::new(IconName::TriangleAlert).xsmall().text_color(cx.theme().danger)))
                .on_click(cx.listener(move |state, _, window, cx| {
                    state.show_section(section, window, cx);
                    state.nav.focus(window, cx);
                }))
        };
        let pane = match self.section {
            Section::Connections => view.connections(),
            Section::Commit => vec![view.commit()],
            Section::Branch => vec![view.branch()],
            Section::Repos => vec![view.repos()],
            Section::Views => vec![view.views()],
            Section::Automation => vec![view.automation(), view.deploy_rules()],
            Section::Editors => vec![view.editors()],
        };
        let path = self.path.display().to_string();
        h_flex()
            .id("settings-draft")
            .test_support()
            .min_h_0()
            .w_full()
            .items_stretch()
            .child(
                v_flex()
                    .id("settings-nav")
                    .accessibility_id("settings-nav")
                    .test_support()
                    .track_focus(&self.nav)
                    .tab_stop(true)
                    .key_context("SettingsNav")
                    .role(Role::List)
                    .aria_label("Settings sections")
                    .w(px(176.))
                    .flex_shrink_0()
                    .pr_2()
                    .border_r_1()
                    .border_color(theme.border)
                    .on_action(cx.listener(|state, _: &Previous, window, cx| state.step_nav(-1, window, cx)))
                    .on_action(cx.listener(|state, _: &Next, window, cx| state.step_nav(1, window, cx)))
                    .when(self.desk.is_some(), |nav| {
                        nav.child(
                            div().h_7().flex_shrink_0().child(
                                Select::new(&self.desks)
                                    .text_size(UI_FONT)
                                    .id("settings-desk")
                                    .accessibility_label("Desk")
                                    .disabled(self.connection_busy())
                                    .small()
                                    .w_full(),
                            ),
                        )
                        .children(Section::SCOPED.into_iter().map(&nav_row))
                        .child(muted("All desks", cx).id("settings-all-desks").test_support().role(Role::Label).aria_label("All desks").pt_3().px_2())
                    })
                    .children(Section::GLOBAL.into_iter().map(nav_row))
                    .child(div().flex_1())
                    .child(
                        h_flex()
                            .pt_2()
                            .gap_1()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(ROW_META_FONT)
                                    .text_color(theme.muted_foreground)
                                    .id("settings-file-path")
                                    .tooltip({
                                        let path = path.clone();
                                        move |window, cx| gpui_kit::component::tooltip::Tooltip::new(path.clone()).build(window, cx)
                                    })
                                    .child(if let Some((offset, _)) = path.char_indices().rev().nth(20) { format!("…{}", &path[offset..]) } else { path }),
                            )
                            .child(copy_button(self.path.clone())),
                    ),
            )
            .child(
                v_flex()
                    .id("settings-pane")
                    .accessibility_id("settings-pane")
                    .test_support()
                    .flex_1()
                    .min_w_0()
                    .min_h_0()
                    .p_4()
                    .gap_3()
                    .track_scroll(&self.pane_scroll)
                    .overflow_y_scroll()
                    .role(Role::ScrollView)
                    .aria_label("Settings content")
                    .on_a11y_action(AccessibleAction::ScrollUp, {
                        let scroll = self.pane_scroll.clone();
                        move |_, window, _| scroll_pane(&scroll, 1., window)
                    })
                    .on_a11y_action(AccessibleAction::ScrollDown, {
                        let scroll = self.pane_scroll.clone();
                        move |_, window, _| scroll_pane(&scroll, -1., window)
                    })
                    .vertical_scrollbar(&self.pane_scroll)
                    .child(div().text_size(UI_FONT).font_semibold().child(self.section.title()))
                    .children(pane),
            )
    }
}

#[cfg(test)]
#[path = "settings_tests.rs"]
mod tests;
