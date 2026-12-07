use super::{GROUPS, HjDesk};
use crate::desk::{
    DeskButtonLabel as _, ROW_META_FONT, UI_FONT, dropdown_trigger,
    settings::{self, Pick},
};
use crate::view_test::Preview;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, IconName, IndexPath, Sizable as _, StyledExt as _, WindowExt as _,
    button::{Button, ButtonVariants as _},
    dialog::DialogFooter,
    h_flex,
    input::{Input, InputEvent, InputState, Textarea, TextareaState},
    menu::{DropdownMenu as _, PopupMenuItem},
    select::{SearchableVec, Select, SelectState},
    v_flex,
};
use gpui_kit::{
    AnyElement, App, AppContext as _, Context, Entity, Focusable as _, InteractiveElement as _, IntoElement, ParentElement as _, Render, Role,
    StatefulInteractiveElement as _, Styled as _, Subscription, Task, TestSupportExt as _, WeakEntity, Window, div, prelude::FluentBuilder as _, px,
};
use hj_desk_core::{
    cli,
    config::{Config, Desk, DeskTracker, Tracker, View, unique_view_id},
    herdr::{self, AgentSpec, Terminal, ViewAgentLimit, ViewTask},
    ticket::GroupBy,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

#[derive(Default)]
pub(super) struct ViewUi {
    write: Option<Task<()>>,
    pending: BTreeMap<String, Pending>,
    launches: BTreeMap<String, Task<()>>,
}

struct Pending {
    text: String,
    existing: BTreeSet<String>,
    address: Option<String>,
    stopped: bool,
}

fn terminal_stopped(terminal: &Terminal) -> bool {
    terminal.state != "live" || matches!(terminal.status.as_deref(), Some("done" | "blocked"))
}

impl ViewUi {
    pub(super) fn writing(&self) -> bool {
        self.write.is_some()
    }

    fn agent_pending(&self, desk: &str) -> bool {
        self.pending.contains_key(desk) || self.launches.contains_key(desk)
    }

    pub(super) fn sync(&mut self, config: &Config) {
        self.pending.retain(|desk, pending| config.desk(desk).is_some_and(|desk| desk.views.iter().all(|view| pending.existing.contains(&view.id))));
    }
}

#[derive(Clone)]
enum NewView {
    Query { name: String, query: String, group: GroupBy },
    Watching,
}

#[derive(Clone)]
enum Change {
    Add { tracker: String, input: NewView },
    Edit { original: View, name: String, query: String, tracker: String, group: GroupBy },
    Rename { id: String, name: String },
    Move { id: String, delta: isize },
    Delete { id: String },
}

impl Change {
    fn apply(self, desk: &mut Desk) -> anyhow::Result<()> {
        let id = match self {
            Self::Add { tracker, input } => {
                anyhow::ensure!(desk.tracker(&tracker).is_some(), "This Tracker is no longer in the Desk");
                let view = match input {
                    NewView::Query { name, query, group } => {
                        let id = unique_view_id(&name, &desk.views);
                        View { id, name, tracker, query, group_by: group }
                    }
                    NewView::Watching => {
                        anyhow::ensure!(!has_watching_view(desk, &tracker), "This Tracker already has a Watching View");
                        desk.watching_view(&tracker)
                    }
                };
                desk.views.push(view);
                return Ok(());
            }
            Self::Edit { ref original, .. } => &original.id,
            Self::Rename { ref id, .. } | Self::Move { ref id, .. } | Self::Delete { ref id } => id,
        };
        let pos = desk.views.iter().position(|view| &view.id == id).ok_or_else(|| anyhow::anyhow!("This View no longer exists"))?;
        match self {
            Self::Edit { original, name, query, tracker, group } => {
                anyhow::ensure!(!name.trim().is_empty(), "A View name is required");
                anyhow::ensure!(!query.trim().is_empty(), "A View query is required");
                anyhow::ensure!(desk.tracker(&tracker).is_some(), "This Tracker is no longer in the Desk");
                let view = &mut desk.views[pos];
                anyhow::ensure!(*view == original, "This View changed on disk; reopen it to edit the latest settings");
                view.name = name;
                view.query = query;
                view.tracker = tracker;
                view.group_by = group;
            }
            Self::Rename { name, .. } => desk.views[pos].name = name,
            Self::Move { delta, .. } => {
                if let Some(other) = pos.checked_add_signed(delta).filter(|index| *index < desk.views.len()) {
                    desk.views.swap(pos, other);
                }
            }
            Self::Delete { .. } => {
                anyhow::ensure!(desk.views.len() > 1, "The last view cannot be deleted");
                desk.views.remove(pos);
            }
            Self::Add { .. } => unreachable!(),
        }
        Ok(())
    }
}

fn has_watching_view(desk: &Desk, tracker: &str) -> bool {
    let linear = matches!(desk.tracker(tracker), Some(Tracker::Linear { .. }));
    desk.views.iter().filter(|view| view.tracker == tracker).any(|view| {
        view.id == "watching"
            || if linear { serde_json::from_str(&view.query).is_ok_and(|filter| has_subscribers(&filter)) } else { has_jira_watcher(&view.query) }
    })
}

// Only a watcher equality in a positive clause can count as a Watching View.
fn has_jira_watcher(mut query: &str) -> bool {
    let mut at_clause_start = true;
    let mut negate_next = false;
    let mut depth = 0_usize;
    let mut negated_groups = Vec::new();
    while let Some(token) = next_jql_token(&mut query) {
        match token {
            "(" => {
                depth += 1;
                if negate_next {
                    negated_groups.push(depth);
                }
                at_clause_start = true;
            }
            ")" => {
                if negated_groups.last() == Some(&depth) {
                    negated_groups.pop();
                }
                depth = depth.saturating_sub(1);
                at_clause_start = false;
            }
            word if word.eq_ignore_ascii_case("and") || word.eq_ignore_ascii_case("or") => at_clause_start = true,
            word if at_clause_start && word.eq_ignore_ascii_case("not") => {
                negate_next = !negate_next;
                continue;
            }
            field => {
                let positive = negated_groups.len().is_multiple_of(2) != negate_next;
                let mut rest = query;
                if at_clause_start
                    && positive
                    && ["watcher", "\"watcher\"", "'watcher'"].iter().any(|name| field.eq_ignore_ascii_case(name))
                    && next_jql_token(&mut rest) == Some("=")
                    && next_jql_token(&mut rest).is_some_and(|name| name.eq_ignore_ascii_case("currentUser"))
                    && next_jql_token(&mut rest) == Some("(")
                    && next_jql_token(&mut rest) == Some(")")
                {
                    return true;
                }
                at_clause_start = false;
            }
        }
        negate_next = false;
    }
    false
}

// Quotes (including escaped delimiters) stay in one token, separate from JQL syntax.
fn next_jql_token<'a>(query: &mut &'a str) -> Option<&'a str> {
    let rest = query.trim_start();
    let first = *rest.as_bytes().first()?;
    let end = match first {
        quote @ (b'\'' | b'"') => {
            let mut escaped = false;
            rest.bytes()
                .enumerate()
                .skip(1)
                .find_map(|(index, byte)| {
                    let closes = !escaped && byte == quote;
                    escaped = !escaped && byte == b'\\';
                    closes.then_some(index + 1)
                })
                .unwrap_or(rest.len())
        }
        b'=' | b'(' | b')' => 1,
        _ => rest.find(|ch: char| ch.is_whitespace() || matches!(ch, '=' | '(' | ')' | '\'' | '"')).unwrap_or(rest.len()),
    };
    let (token, tail) = rest.split_at(end);
    *query = tail;
    Some(token)
}

fn has_subscribers(filter: &serde_json::Value) -> bool {
    filter.get("subscribers").is_some() || ["and", "or"].iter().any(|key| filter[*key].as_array().is_some_and(|parts| parts.iter().any(has_subscribers)))
}

fn edit_file(path: &Path, desk: &str, edit: Change) -> anyhow::Result<()> {
    let before = Config::load(path)?;
    let mut next = before.clone();
    let desk = next.desk_mut(desk).ok_or_else(|| anyhow::anyhow!("This Desk no longer exists"))?;
    edit.apply(desk)?;
    anyhow::ensure!(settings::persist_settings(path, &before, &before, &next)?, "Settings changed on disk; try again");
    Ok(())
}

struct AgentRequest {
    desk: String,
    agent: AgentSpec,
    tracker: DeskTracker,
    request: String,
}

#[derive(Clone)]
enum Open {
    Add,
    AddWatching(String),
    Edit(String),
    Ask,
    Rename(View),
    Move(String, isize),
    Delete(View),
}

impl HjDesk {
    pub(in crate::desk) fn sync_view_agent_settings(&mut self, config: &Config) {
        self.tickets.view_ui.sync(config);
    }

    pub(super) fn view_add_button(&self, cx: &Context<Self>) -> AnyElement {
        let Some(desk) = self.desk() else {
            return div().into_any_element();
        };
        let connected = !desk.trackers.is_empty();
        let can_ask = self.session.as_ref().is_some_and(|session| session.config.agents.iter().any(|agent| !agent.argv.is_empty()));
        let pending = self.tickets.view_ui.agent_pending(&desk.name);
        let owner = cx.entity().downgrade();
        let active = self.ticket_view();
        let tracker = active.map(|view| view.tracker.clone()).or_else(|| desk.trackers.first().map(|entry| entry.id.clone()));
        let active = active.map(|view| (view.id.clone(), view.name.clone()));
        let config = self.presentation_config().cloned();
        let desk = desk.name.clone();
        dropdown_trigger("tickets-view-add")
            .ghost()
            .xsmall()
            .w(px(24.))
            .h(px(24.))
            .icon(IconName::Plus)
            .accessibility_label("Add filter tab")
            .tooltip(if connected { "Add filter tab" } else { "Connect a tracker in Settings first" })
            .disabled(!connected || self.session.is_none() || self.group_save_pending() || self.tickets.view_ui.writing())
            .dropdown_menu(move |menu, _, _| {
                let menu = menu.item(view_item("Write a query…", owner.clone(), desk.clone(), Open::Add));
                let menu = if let Some(tracker) = &tracker {
                    let disabled = config.as_ref().and_then(|config| config.desk(&desk)).is_none_or(|desk| has_watching_view(desk, tracker));
                    menu.item(view_item(r#"Add "Watching" view"#, owner.clone(), desk.clone(), Open::AddWatching(tracker.clone())).disabled(disabled))
                } else {
                    menu
                };
                let menu = if let Some((id, name)) = &active {
                    menu.item(view_item(format!("Edit \"{name}\" query…"), owner.clone(), desk.clone(), Open::Edit(id.clone())))
                } else {
                    menu
                };
                menu.item(view_item("Make with an agent in Herdr…", owner.clone(), desk.clone(), Open::Ask).disabled(!can_ask || pending))
            })
            .into_any_element()
    }

    pub(super) fn view_tab_menu(&self, tabs: gpui_kit::component::tab::TabBar, cx: &Context<Self>) -> gpui_kit::component::tab::TabBar {
        let (Some(desk), Some(config)) = (self.desk(), self.presentation_config()) else { return tabs };
        let owner = cx.entity().downgrade();
        let desk = desk.name.clone();
        // Keep the painted tab order without copying the saved queries on every frame.
        let config = config.clone();
        let writing = self.session.is_none() || self.group_save_pending() || self.tickets.view_ui.writing();
        tabs.context_menu(move |ix, menu, _, _| {
            let Some(configured) = config.desk(&desk) else { return menu };
            let views = &configured.views;
            let Some(view) = views.get(ix) else { return menu };
            let item = |label, edit| view_item(label, owner.clone(), desk.clone(), edit);
            menu.item(item("Edit query…", Open::Edit(view.id.clone())).disabled(writing))
                .item(item("Rename…", Open::Rename(view.clone())).disabled(writing))
                .item(item("Move left", Open::Move(view.id.clone(), -1)).disabled(writing || ix == 0))
                .item(item("Move right", Open::Move(view.id.clone(), 1)).disabled(writing || ix + 1 == views.len()))
                .separator()
                .item(item("Delete view…", Open::Delete(view.clone())).danger().disabled(writing || views.len() == 1))
        })
    }

    fn open_view_form(&mut self, desk: &str, open: Open, window: &mut Window, cx: &mut Context<Self>) {
        let Some(session) = &self.session else { return };
        let Some(configured) = session.config.desk(desk) else { return };
        if self.group_save_pending() || self.tickets.view_ui.writing() {
            return;
        }
        let (title, width, submit_id, submit_label, body_id) = match open {
            Open::Add => ("Add a view", 420., "view-form-submit", "Add view", "view-form"),
            Open::AddWatching(tracker) => {
                self.edit_views(desk.to_owned(), Change::Add { tracker, input: NewView::Watching }, None, window, cx);
                return;
            }
            Open::Edit(_) => ("Edit view", 420., "view-form-submit", "Save", "view-form"),
            Open::Ask => ("Make with an agent in Herdr", 420., "view-ask-submit", "Ask agent", "view-ask"),
            Open::Rename(_) => ("Rename view", 360., "view-rename-submit", "Rename", "view-rename"),
            Open::Delete(_) => ("Delete view?", 360., "view-delete-submit", "Delete view", "view-delete"),
            Open::Move(id, delta) => {
                self.edit_views(desk.to_owned(), Change::Move { id, delta }, None, window, cx);
                return;
            }
        };
        if matches!(open, Open::Ask | Open::Add) && configured.trackers.is_empty() {
            return;
        }
        let owner = cx.entity().downgrade();
        let agents: Vec<_> = session.config.agents.iter().filter(|agent| !agent.argv.is_empty()).cloned().collect();
        if matches!(open, Open::Ask) && (agents.is_empty() || self.tickets.view_ui.agent_pending(desk)) {
            return;
        }
        let initial = if let Open::Edit(id) = &open {
            let Some(view) = configured.views.iter().find(|view| &view.id == id) else {
                self.action_error("This View no longer exists", window, cx);
                return;
            };
            Some(view)
        } else {
            None
        };
        let trackers = configured.trackers.clone();
        let tracker_id =
            initial.or_else(|| self.ticket_view().filter(|_| self.desk().is_some_and(|active| active.name == desk))).map(|view| view.tracker.as_str());
        let current = trackers.iter().position(|tracker| Some(tracker.id.as_str()) == tracker_id).unwrap_or(0);
        let desk = desk.to_owned();
        let form = cx.new(|cx| ViewForm::new(owner, desk, open, initial, trackers, current, agents, body_id, window, cx));
        let focus = match &form.read(cx).body {
            Body::Query { name, .. } | Body::Rename { name, .. } => Some(name.read(cx).focus_handle(cx)),
            Body::Ask { request, .. } => Some(request.read(cx).focus_handle(cx)),
            Body::Delete(_) => None,
        };
        window.open_dialog(cx, move |dialog, _, cx| {
            let saving = form.read(cx).saving;
            let submit = form.clone();
            let test = form.clone();
            let cancel = form.clone();
            let can_submit = form.read(cx).can_submit(cx);
            let can_test = form.read(cx).query(cx).is_some() && !saving;
            let cancel_id = if body_id == "view-ask" { "view-ask-cancel" } else { "view-form-cancel" };
            let submit_button = Button::new(submit_id)
                .accessibility_id(submit_id)
                .desk_label(submit_label)
                .when(body_id == "view-delete", |button| button.danger())
                .when(body_id != "view-delete", |button| button.primary())
                .disabled(!can_submit)
                .on_click(move |_, window, cx| submit.update(cx, |form, cx| form.submit(window, cx)));
            dialog
                .title(title)
                .w(px(width))
                .close_button(!saving)
                .overlay_closable(!saving)
                .child(form.clone())
                .footer(
                    DialogFooter::new()
                        .when(body_id == "view-form", |footer| {
                            footer.child(
                                Button::new("view-form-test")
                                    .accessibility_id("view-form-test")
                                    .desk_label("Test")
                                    .outline()
                                    .disabled(!can_test)
                                    .on_click(move |_, window, cx| test.update(cx, |form, cx| form.test(window, cx))),
                            )
                        })
                        .child(
                            Button::new(cancel_id)
                                .accessibility_id(cancel_id)
                                .desk_label("Cancel")
                                .outline()
                                .disabled(saving)
                                .on_click(|_, window, cx| window.close_dialog(cx)),
                        )
                        .child(submit_button),
                )
                .on_cancel(move |_, _, cx| !cancel.read(cx).saving)
        });
        if let Some(focus) = focus {
            focus.focus(window, cx);
        }
    }

    fn edit_views(&mut self, desk: String, edit: Change, form: Option<WeakEntity<ViewForm>>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = self.config_path.clone().filter(|_| !self.group_save_pending() && !self.tickets.view_ui.writing()) else {
            return finish_form(form, Err(anyhow::anyhow!("The settings file is busy")), window, cx);
        };
        let edited = if let Change::Edit { original, .. } = &edit { Some(original.id.clone()) } else { None };
        let apply_locally = edited.is_some() || matches!(edit, Change::Add { input: NewView::Watching, .. });
        self.tickets.view_ui.write = Some(cx.spawn_in(window, async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    edit_file(&path, &desk, edit)?;
                    Ok(apply_locally.then(|| (desk, edited, crate::desk::read_settings(&path))))
                })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.tickets.view_ui.write = None;
                let result = result.map(|edited| {
                    if let Some((desk, id, settings)) = edited {
                        // Settings reconciliation selects new Views and updates query generations.
                        this.config_changed(settings, window, cx);
                        if let Some(id) = id
                            && let Some(index) =
                                this.desk().filter(|active| active.name == desk).and_then(|desk| desk.views.iter().position(|view| view.id == id))
                        {
                            this.switch_ticket_view(index, window, cx);
                        }
                    }
                });
                if apply_locally && result.is_err() {
                    this.check_settings(window, cx);
                }
                if form.is_none()
                    && let Err(err) = &result
                {
                    this.action_error(err, window, cx);
                }
                finish_form(form, result, window, cx);
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn ask_for_view(&mut self, request: AgentRequest, form: WeakEntity<ViewForm>, window: &mut Window, cx: &mut Context<Self>) {
        let AgentRequest { desk, agent, tracker, request } = request;
        let parameters = self.session.as_ref().zip(self.config_path.clone()).and_then(|(session, path)| {
            let desk = session.config.desk(&desk)?;
            Some((session.backend.clone(), path, desk.views.iter().map(|view| view.id.clone()).collect()))
        });
        let Some((backend, config, existing)) = parameters.filter(|_| !self.tickets.view_ui.agent_pending(&desk)) else {
            return finish_form(Some(form), Err(anyhow::anyhow!("A View agent is already starting or this Desk is unavailable")), window, cx);
        };
        let text = request.clone();
        let key = desk.clone();
        let pending_key = key.clone();
        let launch = cx.spawn_in(window, async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    let exe = std::env::current_exe()?;
                    let task = ViewTask { exe: &exe, config: &config, desk: &desk, tracker: &tracker, request: &request };
                    herdr::start_view_agent(backend.runner.as_ref(), &agent, &backend.state_dir.join("views"), &task)
                })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.tickets.view_ui.launches.remove(&key);
                match result {
                    Ok(address) => {
                        if let Some(pending) = this.tickets.view_ui.pending.get_mut(&key) {
                            pending.stopped = this.snapshot.terminals.iter().find(|terminal| terminal.address == address).is_some_and(terminal_stopped);
                            pending.address = Some(address);
                        }
                        finish_form(Some(form), Ok(()), window, cx);
                    }
                    Err(error) => {
                        this.tickets.view_ui.pending.remove(&key);
                        finish_form(Some(form), Err(error), window, cx);
                    }
                }
                cx.notify();
            });
        });
        self.tickets.view_ui.pending.insert(pending_key.clone(), Pending { text, existing, address: None, stopped: false });
        self.tickets.view_ui.launches.insert(pending_key, launch);
        cx.notify();
    }

    pub(super) fn render_pending_view(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let desk = self.desk()?.name.clone();
        let pending = self.tickets.view_ui.pending.get(&desk)?;
        let text = if pending.stopped {
            "Agent stopped without a view".into()
        } else {
            format!("Making “{}” in Herdr", pending.text.split_whitespace().collect::<Vec<_>>().join(" "))
        };
        let theme = cx.theme();
        let address = pending.address.clone();
        let runner = self.session.as_ref().map(|session| session.backend.runner.clone());
        let stopped = pending.stopped;
        Some(
            h_flex()
                .id("tickets-view-pending")
                .test_support()
                .h_6()
                .px_3()
                .gap_1()
                .flex_none()
                .child(
                    div()
                        .id("tickets-view-pending-text")
                        .test_support()
                        .role(Role::Label)
                        .aria_label(text.clone())
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_ellipsis_middle()
                        .text_size(ROW_META_FONT)
                        .text_color(if stopped { theme.warning } else { theme.muted_foreground })
                        .child(text),
                )
                .child(
                    Button::new("tickets-view-agent")
                        .accessibility_id("tickets-view-agent")
                        .xsmall()
                        .ghost()
                        .desk_label("Go to agent")
                        .disabled(address.is_none())
                        .on_click(cx.listener(move |desk, _, window, cx| {
                            let Some((runner, address)) = runner.clone().zip(address.as_deref()) else { return };
                            let cmds = herdr::focus_cmds(address);
                            cx.spawn_in(window, async move |this, cx| {
                                if let Err(error) = cx.background_spawn(async move { cmds.iter().try_for_each(|cmd| runner.run(cmd)?.ok().map(drop)) }).await {
                                    let _ = this.update_in(cx, |desk, window, cx| desk.action_error(error, window, cx));
                                }
                            })
                            .detach();
                            let _ = desk;
                        })),
                )
                .when(stopped, |row| {
                    row.child(Button::new("tickets-view-pending-dismiss").xsmall().ghost().icon(IconName::Close).accessibility_label("Dismiss").on_click(
                        cx.listener(move |this, _, _, cx| {
                            this.tickets.view_ui.pending.remove(&desk);
                            cx.notify();
                        }),
                    ))
                })
                .into_any_element(),
        )
    }

    pub(in crate::desk) fn update_view_agents(&mut self, terminals: &[Terminal], cx: &mut Context<Self>) {
        let mut changed = false;
        for pending in self.tickets.view_ui.pending.values_mut().filter(|pending| !pending.stopped) {
            let Some(address) = &pending.address else { continue };
            let terminal = terminals.iter().find(|terminal| &terminal.address == address);
            let stopped = terminal.map_or_else(|| self.snapshot.terminals.iter().any(|terminal| &terminal.address == address), terminal_stopped);
            pending.stopped = stopped;
            changed |= stopped;
        }
        if changed {
            cx.notify();
        }
    }
}

fn view_item(label: impl Into<gpui_kit::SharedString>, owner: WeakEntity<HjDesk>, desk: String, open: Open) -> PopupMenuItem {
    PopupMenuItem::new(label).on_click(move |_, window, cx| {
        let (owner, desk, open) = (owner.clone(), desk.clone(), open.clone());
        window.defer(cx, move |window, cx| {
            let _ = owner.update(cx, |owner, cx| owner.open_view_form(&desk, open, window, cx));
        });
    })
}

fn finish_form(form: Option<WeakEntity<ViewForm>>, result: anyhow::Result<()>, window: &mut Window, cx: &mut App) {
    let Some(form) = form else { return };
    match result {
        Ok(()) => {
            if form.upgrade().is_some() {
                window.close_dialog(cx);
            }
        }
        Err(err) => {
            let _ = form.update(cx, |form, cx| {
                form.saving = false;
                form.error = Some(format!("{err:#}"));
                cx.notify();
            });
        }
    }
}

type Picker = Entity<SelectState<SearchableVec<Pick>>>;

enum Body {
    Query { original: Option<View>, name: Entity<InputState>, query: Entity<TextareaState>, group: Picker, tracker: Picker },
    Ask { request: Entity<TextareaState>, agent: Picker, tracker: Picker },
    Rename { id: String, name: Entity<InputState> },
    Delete(View),
}

struct ViewForm {
    owner: WeakEntity<HjDesk>,
    desk: String,
    id: &'static str,
    body: Body,
    trackers: Vec<DeskTracker>,
    agents: Vec<AgentSpec>,
    preview: Option<(String, String, Preview)>,
    error: Option<String>,
    saving: bool,
    test_task: Option<Task<()>>,
    _listeners: Vec<Subscription>,
}

impl ViewForm {
    #[allow(clippy::too_many_arguments, reason = "The form owns its initial choices and focused controls")]
    fn new(
        owner: WeakEntity<HjDesk>,
        desk: String,
        open: Open,
        initial: Option<&View>,
        trackers: Vec<DeskTracker>,
        current: usize,
        agents: Vec<AgentSpec>,
        id: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let make_picker = |picks: Vec<Pick>, selected, window: &mut Window, cx: &mut Context<Self>| -> Picker {
            cx.new(|cx| SelectState::new(SearchableVec::new(picks), Some(IndexPath::new(selected)), window, cx))
        };
        let tracker_picker = |window: &mut Window, cx: &mut Context<Self>| {
            make_picker(
                trackers.iter().map(|entry| Pick::named(format!("{} · {}", entry.tracker.name(), entry.id), entry.id.clone())).collect(),
                current,
                window,
                cx,
            )
        };
        let body = match open {
            Open::Add | Open::Edit(_) => Body::Query {
                original: initial.cloned(),
                name: cx.new(|cx| InputState::new(window, cx).placeholder("e.g. My open bugs").default_value(initial.map_or("", |view| &view.name))),
                query: cx.new(|cx| TextareaState::new(window, cx).auto_grow(4, 4).default_value(initial.map_or("", |view| &view.query))),
                group: make_picker(
                    GROUPS.map(|(_, key, label)| Pick::named(label, key)).into(),
                    initial.and_then(|view| GROUPS.iter().position(|(group, ..)| *group == view.group_by)).unwrap_or(0),
                    window,
                    cx,
                ),
                tracker: tracker_picker(window, cx),
            },
            Open::Ask => Body::Ask {
                request: cx.new(|cx| TextareaState::new(window, cx).auto_grow(3, 3).placeholder("e.g. Open bugs assigned to me this sprint")),
                agent: make_picker(agents.iter().map(|agent| Pick::plain(agent.name.clone())).collect(), 0, window, cx),
                tracker: tracker_picker(window, cx),
            },
            Open::Rename(view) => Body::Rename { id: view.id, name: cx.new(|cx| InputState::new(window, cx).default_value(view.name)) },
            Open::Delete(view) => Body::Delete(view),
            Open::Move(..) | Open::AddWatching(_) => unreachable!(),
        };
        let mut listeners = Vec::new();
        let text_changed = |form: &mut Self, _: Entity<InputState>, input: &InputEvent, cx: &mut Context<Self>| {
            if matches!(input, InputEvent::Change) {
                form.error = None;
                cx.notify();
            }
        };
        match &body {
            Body::Query { name, query, tracker, .. } => {
                listeners.push(cx.subscribe(name, text_changed));
                listeners.push(cx.observe(query, |_, _, cx| cx.notify()));
                listeners.push(cx.observe(tracker, |_, _, cx| cx.notify()));
            }
            Body::Ask { request, agent, .. } => {
                listeners.push(cx.observe(request, |_, _, cx| cx.notify()));
                listeners.push(cx.observe(agent, |_, _, cx| cx.notify()));
            }
            Body::Rename { name, .. } => listeners.push(cx.subscribe(name, text_changed)),
            Body::Delete(_) => {}
        }
        Self { owner, desk, id, body, trackers, agents, preview: None, error: None, saving: false, test_task: None, _listeners: listeners }
    }

    fn tracker<'a>(&'a self, picker: &'a Picker, cx: &'a App) -> Option<&'a DeskTracker> {
        let id = picker.read(cx).selected_value()?;
        self.trackers.iter().find(|tracker| tracker.id == id.as_ref())
    }

    fn agent<'a>(&'a self, picker: &'a Picker, cx: &'a App) -> Option<&'a AgentSpec> {
        let name = picker.read(cx).selected_value()?;
        self.agents.iter().find(|agent| agent.name == name.as_ref())
    }

    fn query(&self, cx: &App) -> Option<(String, String)> {
        let Body::Query { query, tracker, .. } = &self.body else { return None };
        let text = query.read(cx).value().trim().to_owned();
        (!text.is_empty()).then_some((self.tracker(tracker, cx)?.id.clone(), text))
    }

    fn can_submit(&self, cx: &App) -> bool {
        if self.saving {
            return false;
        }
        match &self.body {
            Body::Query { name, .. } => !name.read(cx).value().trim().is_empty() && self.query(cx).is_some(),
            Body::Ask { request, agent, tracker } => {
                !request.read(cx).value().trim().is_empty() && self.agent(agent, cx).is_some() && self.tracker(tracker, cx).is_some()
            }
            Body::Rename { name, .. } => !name.read(cx).value().trim().is_empty(),
            Body::Delete(_) => true,
        }
    }

    fn test(&mut self, window: &Window, cx: &mut Context<Self>) {
        let Some((tracker, query)) = self.query(cx).filter(|_| !self.saving) else { return };
        let Some(backend) = self.owner.upgrade().and_then(|owner| owner.read(cx).session.as_ref()).map(|session| session.backend.clone()) else { return };
        let desk = self.desk.clone();
        self.preview = None;
        self.error = None;
        self.saving = true;
        self.test_task = Some(cx.spawn_in(window, async move |this, cx| {
            let key = (tracker.clone(), query.clone());
            let result = cx.background_spawn(async move { backend.trackers.search(&desk, &tracker, &query).map(Preview::from_search) }).await;
            let _ = this.update_in(cx, |this, _, cx| {
                this.saving = false;
                this.test_task = None;
                match result {
                    Ok(preview) => this.preview = Some((key.0, key.1, preview)),
                    Err(error) => this.error = Some(format!("{error:#}")),
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_submit(cx) {
            return;
        }
        let form = cx.entity().downgrade();
        let edit = match &self.body {
            Body::Query { original, name, group, .. } => {
                let (tracker, query) = self.query(cx).unwrap();
                let group = group.read(cx).selected_value().and_then(|value| cli::parse_group(value).ok()).unwrap_or(GroupBy::Status);
                let name = name.read(cx).value().trim().to_owned();
                match original {
                    Some(original) => Change::Edit { original: original.clone(), name, query, tracker, group },
                    None => Change::Add { tracker, input: NewView::Query { name, query, group } },
                }
            }
            Body::Ask { request, tracker, agent } => {
                let tracker = self.tracker(tracker, cx).unwrap().clone();
                let agent = self.agent(agent, cx).unwrap().clone();
                let request = request.read(cx).value().trim().to_owned();
                self.saving = true;
                self.error = None;
                let (owner, desk) = (self.owner.clone(), self.desk.clone());
                window.defer(cx, move |window, cx| {
                    let _ = owner.update(cx, |owner, cx| owner.ask_for_view(AgentRequest { desk, agent, tracker, request }, form, window, cx));
                });
                cx.notify();
                return;
            }
            Body::Rename { id, name } => Change::Rename { id: id.clone(), name: name.read(cx).value().trim().to_owned() },
            Body::Delete(view) => Change::Delete { id: view.id.clone() },
        };
        self.saving = true;
        self.error = None;
        let (owner, desk) = (self.owner.clone(), self.desk.clone());
        window.defer(cx, move |window, cx| {
            let _ = owner.update(cx, |owner, cx| owner.edit_views(desk, edit, Some(form), window, cx));
        });
        cx.notify();
    }
}

impl Render for ViewForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let form_label = match &self.body {
            Body::Query { .. } => "View query",
            Body::Ask { .. } => "Ask for a view",
            Body::Rename { .. } => "Rename view",
            Body::Delete(_) => "Delete view",
        };
        let mut body = v_flex().id(self.id).accessibility_id(self.id).test_support().role(Role::Group).aria_label(form_label).gap_3().text_size(UI_FONT);
        let muted = cx.theme().muted_foreground;
        let field = |label: &'static str, input: AnyElement| {
            v_flex().gap_1().child(div().text_size(ROW_META_FONT).font_medium().text_color(muted).child(label)).child(input)
        };
        let picker =
            |id, label, choices: &Picker| field(label, Select::new(choices).id(id).accessibility_label(label).disabled(self.saving).into_any_element());
        match &self.body {
            Body::Query { name, query, group, tracker, .. } => {
                let language =
                    if self.tracker(tracker, cx).is_some_and(|entry| matches!(entry.tracker, Tracker::Linear { .. })) { "Issue filter (JSON)" } else { "JQL" };
                body = body
                    .child(field(
                        "Name",
                        Input::new(name).id("view-field-name").accessibility_id("view-field-name").aria_label("Name").disabled(self.saving).into_any_element(),
                    ))
                    .when(self.trackers.len() > 1, |body| body.child(picker("view-field-tracker", "Tracker", tracker)))
                    .child(field(
                        language,
                        div()
                            .id("view-query-field")
                            .test_support()
                            .child(Textarea::new(query).accessibility_id("view-field-query").aria_label(language).disabled(self.saving))
                            .into_any_element(),
                    ))
                    .child(picker("view-field-group", "Group by", group));
                if self.test_task.is_some() {
                    body = body.child(div().id("view-test-progress").test_support().text_color(muted).child("Testing query…"));
                }
                if let Some((tracker, query, result)) = &self.preview
                    && self.query(cx).as_ref().is_some_and(|(t, q)| t == tracker && q == query)
                {
                    let label = result.count_label();
                    body = body.child(
                        v_flex()
                            .gap_1()
                            .child(div().id("view-test-count").test_support().role(Role::Label).aria_label(label.clone()).font_semibold().child(label))
                            .children(result.rows.iter().enumerate().map(|(index, (key, title))| {
                                h_flex()
                                    .id(("view-test-row", index))
                                    .role(Role::Label)
                                    .aria_label(format!("{key}: {title}"))
                                    .gap_2()
                                    .child(div().text_color(muted).child(key.to_string()))
                                    .child(div().flex_1().min_w_0().truncate().child(title.clone()))
                            })),
                    );
                }
            }
            Body::Ask { request, agent, tracker } => {
                body = body
                    .child(field(
                        "What should this view show?",
                        div()
                            .id("view-ask-field")
                            .test_support()
                            .child(Textarea::new(request).accessibility_id("view-ask-text").aria_label("What should this view show?").disabled(self.saving))
                            .into_any_element(),
                    ))
                    .when(self.agents.len() > 1, |body| body.child(picker("view-ask-agent", "Agent", agent)))
                    .when(self.trackers.len() > 1, |body| body.child(picker("view-ask-tracker", "Tracker", tracker)));
                if let Some(agent) = self.agent(agent, cx) {
                    let limit = match agent.view_limit {
                        ViewAgentLimit::Claude => "Tool limit: View test and Create-only View commands. Read-only shell commands are also allowed.",
                        ViewAgentLimit::BashOnly => "Tool limit: Bash only, no MCP. The task text limits commands to View test and Create-only View.",
                        ViewAgentLimit::TaskOnly => "Task text only: this agent does not enforce a tool limit.",
                    };
                    let label = format!("{} · {limit}", agent.name);
                    body = body.child(div().id("view-ask-policy").test_support().role(Role::Label).aria_label(label.clone()).text_color(muted).child(label));
                }
            }
            Body::Rename { name, .. } => {
                body = body.child(field(
                    "Name",
                    Input::new(name).id("view-rename-name").accessibility_id("view-rename-name").aria_label("Name").disabled(self.saving).into_any_element(),
                ))
            }
            Body::Delete(view) => body = body.child(format!("Delete the view {}? Its tickets stay in the tracker.", view.name)),
        }
        if let Some(error) = &self.error {
            body = body.child(
                div()
                    .id(if self.id == "view-ask" { "view-ask-error" } else { "view-form-error" })
                    .test_support()
                    .role(Role::Label)
                    .aria_label(error.clone())
                    .text_color(cx.theme().danger)
                    .child(error.clone()),
            );
        }
        body
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn watching_preset_rejects_existing_queries_on_the_target_tracker_only() {
        let mut desk = Desk {
            trackers: vec![
                DeskTracker::new("jira", Tracker::jira("example.atlassian.net", "demo@example.test")),
                DeskTracker::new("linear", Tracker::Linear { workspace: "demo".into() }),
            ],
            ..Default::default()
        };
        let add = |tracker: &str| Change::Add { tracker: tracker.into(), input: NewView::Watching };
        desk.views.push(View {
            id: "custom".into(),
            name: "Custom".into(),
            query: "project = ABC AND (WATCHER=CurrentUser ( ))".into(),
            tracker: "jira".into(),
            group_by: GroupBy::None,
        });
        assert!(add("jira").apply(&mut desk).is_err());
        add("linear").apply(&mut desk).unwrap();
        assert_eq!(desk.views[1].tracker, "linear");
        assert!(add("linear").apply(&mut desk).is_err());
        desk.views[1].id = "subscribed".into();
        desk.views[1].query = r#"{"and":[{"subscribers":{"some":{"isMe":{"eq":true}}}},{"team":{"key":{"eq":"ABC"}}}]}"#.into();
        assert!(add("linear").apply(&mut desk).is_err());
        assert_eq!(desk.views.len(), 2);
    }

    #[test]
    fn watching_guard_matches_only_positive_jira_field_clauses() {
        let mut desk = Desk { trackers: vec![DeskTracker::new("jira", Tracker::jira("example.atlassian.net", "demo@example.test"))], ..Default::default() };
        let mut custom = desk.watching_view("jira");
        custom.id = "custom".into();
        desk.views.push(custom);
        let cases = [
            (r#"summary ~ "watcher = currentUser()""#, false),
            (r#""watcher" = currentUser()"#, true),
            ("project = ABC AND (WATCHER=CurrentUser ( ))", true),
            (r#"summary ~ "escaped \"quote\" and watcher = currentUser()""#, false),
            (r#"summary ~ 'escaped \'quote\' and watcher = currentUser()'"#, false),
            (r#"summary ~ "trailing backslash \\" AND "WATCHER" = CurrentUser ( )"#, true),
            (r#"summary ~ "escaped \"quote\"" OR ('watcher'=currentUser())"#, true),
            ("watcher != currentUser()", false),
            (r#"watcher = "currentUser()""#, false),
            ("NOT watcher = currentUser()", false),
            ("NOT (watcher = currentUser())", false),
            ("project = ABC AND NOT (watcher = currentUser())", false),
            (r#"NOT (project = ABC OR ("watcher" = currentUser()))"#, false),
            (r#"NOT (watcher = currentUser()) OR "watcher" = currentUser()"#, true),
            ("NOT (NOT (watcher = currentUser()))", true),
            ("NOT (NOT (status = Done) OR watcher = currentUser())", false),
            ("project NOT IN (ABC) AND watcher = currentUser()", true),
        ];
        let mismatches: Vec<_> = cases
            .into_iter()
            .filter_map(|(query, expected)| {
                desk.views[0].query = query.into();
                let actual = has_watching_view(&desk, "jira");
                (actual != expected).then_some((query, expected, actual))
            })
            .collect();
        assert!(mismatches.is_empty(), "(query, expected, actual): {mismatches:?}");
    }

    #[test]
    fn view_edit_updates_in_place_and_rejects_invalid_edits_before_mutating() {
        let tracker = |id: &str| DeskTracker { id: id.into(), tracker: Tracker::Linear { workspace: id.into() }, read_only: false };
        let views = ["mine", "sprint", "later"].map(|id| View {
            id: id.into(),
            name: id.into(),
            query: "old filter".into(),
            tracker: "first".into(),
            group_by: GroupBy::Status,
        });
        let mut desk = Desk { trackers: vec![tracker("first"), tracker("second")], views: views.to_vec(), ..Desk::default() };
        let edit = |id: &str, name: &str, query: &str, tracker: &str| Change::Edit {
            original: View { id: id.into(), ..views[1].clone() },
            name: name.into(),
            query: query.into(),
            tracker: tracker.into(),
            group: GroupBy::Assignee,
        };
        for invalid in [
            edit("gone", "New name", "new filter", "second"),
            edit("sprint", " ", "new filter", "second"),
            edit("sprint", "New name", " ", "second"),
            edit("sprint", "New name", "new filter", "gone"),
        ] {
            assert!(invalid.apply(&mut desk).is_err());
            assert_eq!(desk.views, views);
        }
        edit("sprint", "New name", "new filter", "second").apply(&mut desk).unwrap();
        assert_eq!(desk.views[0], views[0]);
        assert_eq!(desk.views[2], views[2]);
        assert_eq!(
            desk.views[1],
            View { id: "sprint".into(), name: "New name".into(), query: "new filter".into(), tracker: "second".into(), group_by: GroupBy::Assignee }
        );
    }
}
