//! Start with Agent: choose where work runs before choosing how it is staffed.

#[cfg(test)]
mod tests;

use super::branch_picker::{BranchNames, BranchPicker};
use super::running_agents::{self, RunningAgent};
use super::*;
use anyhow::{Context as _, ensure};
use gpui_kit::component::{
    checkbox::Checkbox,
    input::{Textarea, TextareaState},
};
use hj_desk_core::action::{AutoWork, AutoWorkInput, AutoWorkLaunch, BranchStart, ExistingBranch, MAX_PARALLEL_STARTS, StartAgent};
use hj_desk_core::auto_work::{self, BranchSummaries, ExecutionChoice, WorkMode};
use hj_desk_core::herdr::{self, TeamPreset};
use hj_desk_core::run::{Output, Runner};
use hj_desk_core::workitem::BranchNaming;

const TITLE: &str = "Start with Agent";
const WIDTH: f32 = 540.;
const OVERLAY_FONT: gpui_kit::Pixels = px(12.);
/// How long Start waits for the Branch Naming generator before naming by title.
const NAMING_TIMEOUT: Duration = Duration::from_secs(45);

struct StartAutoForm {
    desk: WeakEntity<HjDesk>,
    tickets: Vec<Ticket>,
    repos: Vec<String>,
    agents: Vec<String>,
    running: Vec<RunningAgent>,
    existing: Option<String>,
    existing_edit: Option<String>,
    locked_branch: bool,
    input: AutoWorkInput,
    base: BranchPicker,
    prompt: Entity<TextareaState>,
    displayed: String,
    edits: Vec<Option<String>>,
    ticket_edits: Vec<Option<String>>,
    prompt_index: usize,
    presets: Option<Vec<TeamPreset>>,
    preview: Result<AutoWork, String>,
    submitted: bool,
    loader: Option<Task<()>>,
    /// The Branch Naming generator at work; a new branch waits for it.
    naming: Option<Task<()>>,
    /// Why the new branches are named by title after all.
    naming_note: Option<String>,
}

impl HjDesk {
    pub(super) fn open_auto_start_work(&mut self, tickets: Vec<Ticket>, window: &mut Window, cx: &mut Context<Self>) {
        if !tickets.is_empty() {
            self.open_start_with_agent(tickets, None, window, cx);
        }
    }

    /// Start with Agent on a branch picked in the Graph, Worktrees or Work. Its Repository and
    /// branch are fixed; the Tickets named in the branch, when loaded, give the prompt its context.
    pub(super) fn open_branch_start_work(&mut self, start: BranchStart, window: &mut Window, cx: &mut Context<Self>) {
        if self.snapshot.repo_env(&start.repo).is_none() {
            self.action_error(format!("{} is no longer in this Desk", start.repo), window, cx);
            return;
        }
        let views = self.summary_views();
        let tickets = TicketKey::find_all(&start.branch)
            .into_iter()
            .filter_map(|key| {
                let mut known = self.tickets.all().iter().chain(views.iter().flat_map(|(_, view)| view.tickets.iter()));
                known.find(|ticket| ticket.key == key).cloned()
            })
            .collect();
        self.open_start_with_agent(tickets, Some(start), window, cx);
    }

    fn open_start_with_agent(&mut self, tickets: Vec<Ticket>, branch: Option<BranchStart>, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(session), Some(desk)) = (&self.session, self.desk()) else { return };
        let env = self.snapshot.env(&session.config);
        let repos = match &branch {
            Some(start) => vec![start.repo.clone()],
            None => desk.repos.iter().filter(|id| self.snapshot.repo_env(id).is_some()).cloned().collect::<Vec<_>>(),
        };
        let matches = action::start_repos(&env, &tickets);
        let active = self.active_repository().filter(|repo| repos.contains(&repo.id));
        let repo = match &branch {
            Some(start) => self.snapshot.repo_env(&start.repo),
            None => active
                .filter(|repo| matches.iter().any(|candidate| candidate.id == repo.id))
                .or_else(|| matches.into_iter().find(|repo| repos.contains(&repo.id)))
                .or(active)
                .or_else(|| self.snapshot.repo_env(repos.first()?)),
        };
        let running = running_agents::for_tickets(&self.snapshot, &session.config, desk, tickets.iter().map(|ticket| (&ticket.key, ticket.source.as_ref())));
        if repo.is_none() && !running.iter().any(RunningAgent::can_send) {
            self.action_error("Add a Repository or open a running Agent in Herdr", window, cx);
            return;
        }
        let agents = session.config.agents.iter().filter(|agent| agent.name != "none").map(|agent| agent.name.clone()).collect();
        let base = StartAutoForm::base_picker(&self.snapshot, repo, window, cx);
        let preset_source = repo.map(|repo| (session.backend.runner.clone(), repo.path.clone()));
        let namer = (session.backend.clone(), session.config.branch.clone(), repo.map(|repo| repo.path.clone()));
        let (create_worktree, start_server) = launch_defaults(repo.and_then(|repo| session.config.repo(&repo.id)));
        let locked_branch = branch.is_some();
        let input = AutoWorkInput {
            desk: desk.name.clone(),
            repo: repo.map(|repo| repo.id.clone()).unwrap_or_default(),
            mode: if locked_branch { WorkMode::Branch } else { WorkMode::Combined },
            create_worktree,
            start_server,
            base: repo.map(|repo| repo.base.clone()).unwrap_or_default(),
            head: repo.and_then(RepoEnv::configured_worktree).and_then(|tree| tree.branch.clone()),
            available_presets: vec![],
            manual: None,
            edited_prompts: vec![],
            branch,
            summaries: BranchSummaries::default(),
        };
        let preview = action::plan_auto_work(&env, &tickets, &input).map_err(|error| error.to_string());
        let displayed = if repo.is_none() {
            auto_work::ticket_context(&tickets)
        } else {
            preview.as_ref().ok().and_then(|plan| plan.launches.first()).map_or_else(String::new, |launch| launch.ticket_context.clone())
        };
        let prompt = cx.new(|cx| TextareaState::new(window, cx).auto_grow(5, 5).default_value(displayed.clone()));
        let owner = cx.weak_entity();
        let ticket_edits = vec![None; tickets.len()];
        let form = cx.new(|_| StartAutoForm {
            desk: owner,
            tickets,
            repos,
            agents,
            running,
            existing: None,
            existing_edit: None,
            locked_branch,
            input,
            base,
            prompt,
            displayed,
            edits: vec![None],
            ticket_edits,
            prompt_index: 0,
            presets: None,
            preview,
            submitted: false,
            loader: None,
            naming: None,
            naming_note: None,
        });
        form.update(cx, |form, cx| {
            form.load_presets(preset_source, window, cx);
            form.name_branches(namer, window, cx);
        });
        let base_first = repo.is_some() && form.read(cx).input.mode != WorkMode::Branch;
        let focus = if base_first { form.read(cx).base.focus_handle(cx) } else { form.read(cx).prompt.read(cx).focus_handle(cx) };
        window.open_dialog(cx, move |dialog, _, cx| {
            let disabled = !form.read(cx).can_submit();
            let verb = if form.read(cx).existing_route() { "Send to Herdr" } else { "Start" };
            let submit = form.clone();
            let confirm = form.clone();
            dialog
                .title(TITLE)
                .w(px(WIDTH))
                .child(form.clone())
                .footer(
                    DialogFooter::new()
                        .child(
                            Button::new("start-auto-cancel")
                                .accessibility_id("start-auto-cancel")
                                .outline()
                                .desk_label("Cancel")
                                .on_click(|_, window, cx| window.close_dialog(cx)),
                        )
                        .child(Button::new("start-auto-submit").accessibility_id("start-auto-submit").primary().desk_label(verb).disabled(disabled).on_click(
                            move |_, window, cx| {
                                if submit.update(cx, |form, cx| form.submit(window, cx)) {
                                    window.close_dialog(cx);
                                }
                            },
                        )),
                )
                .on_ok(move |_, window, cx| confirm.update(cx, |form, cx| form.submit(window, cx)))
        });
        focus.focus(window, cx);
    }
}

impl StartAutoForm {
    fn base_picker(snapshot: &model::Snapshot, repo: Option<&RepoEnv>, window: &mut Window, cx: &mut App) -> BranchPicker {
        let branches = repo.and_then(|repo| snapshot.repos.iter().find(|entry| entry.id == repo.id)).map_or(&[][..], |entry| &entry.branches);
        BranchPicker::for_field(branches, BranchNames::Refs(action::BranchScope::All), repo.map_or("", |repo| &repo.base), window, cx)
    }

    fn existing_route(&self) -> bool {
        self.existing.is_some() || self.repos.is_empty()
    }

    fn load_presets(&mut self, source: Option<(Arc<dyn Runner>, PathBuf)>, window: &mut Window, cx: &mut Context<Self>) {
        self.loader = None;
        self.presets = None;
        self.input.available_presets.clear();
        if matches!(self.input.manual, Some(ExecutionChoice::TeamPreset(_))) {
            self.input.manual = None;
        }
        let Some((runner, path)) = source else {
            self.presets = Some(vec![]);
            return;
        };
        self.loader = Some(cx.spawn_in(window, async move |form, cx| {
            let presets = cx.background_spawn(async move { herdr::team_presets(runner.as_ref(), &path).unwrap_or_default() }).await;
            let _ = form.update_in(cx, |form, window, cx| {
                form.store_edit(cx);
                form.input.available_presets = presets.iter().map(|preset| preset.id.clone()).collect();
                form.presets = Some(presets);
                form.update_preview(window, cx);
            });
        }));
    }

    /// Asks the Branch Naming generator to summarize the Tickets, reading the descriptions the
    /// Snapshot lacks from their Trackers. Without an answer the branches keep their titles.
    fn name_branches(&mut self, (backend, naming, cwd): (Arc<Backend>, BranchNaming, Option<PathBuf>), window: &mut Window, cx: &mut Context<Self>) {
        let BranchNaming { generator, slug_max: max, .. } = naming;
        let Some(namer) = generator.first().cloned().filter(|_| self.input.branch.is_none() && !self.repos.is_empty() && !self.tickets.is_empty()) else {
            return;
        };
        let mut tickets = self.tickets.clone();
        self.naming = Some(cx.spawn_in(window, async move |form, cx| {
            let work = cx.background_spawn(async move {
                for ticket in tickets.iter_mut().filter(|ticket| ticket.description.is_empty()).take(MAX_PARALLEL_STARTS) {
                    if let Ok(full) = backend.trackers.for_ticket(&ticket.key, ticket.source.as_ref()).and_then(|tracker| tracker.ticket(&ticket.key)) {
                        ticket.description = full.description;
                    }
                }
                let cmd = auto_work::branch_summary_cmd(&generator, &tickets, max).context("no Branch Naming generator")?;
                let cmd = match cwd {
                    Some(dir) => cmd.cwd(dir),
                    None => cmd,
                };
                backend.runner.run(&cmd).and_then(Output::ok).map(|output| BranchSummaries::parse(&output, &tickets, max))
            });
            let timeout = cx.background_executor().timer(NAMING_TIMEOUT);
            let result = smol::future::or(async { Some(work.await) }, async {
                timeout.await;
                None
            })
            .await;
            let _ = form.update_in(cx, |form, window, cx| {
                let (summaries, note) = match result {
                    Some(Ok(summaries)) if summaries != BranchSummaries::default() => (summaries, None),
                    Some(Ok(_)) => (BranchSummaries::default(), Some(format!("{namer} gave no branch summary · Named by title"))),
                    Some(Err(error)) => {
                        let reason = format!("{error:#}");
                        (
                            BranchSummaries::default(),
                            Some(format!("{namer} could not name the branch: {} · Named by title", reason.lines().next().unwrap_or_default())),
                        )
                    }
                    None => (BranchSummaries::default(), Some(format!("{namer} took too long to name the branch · Named by title"))),
                };
                form.naming = None;
                form.naming_note = note;
                form.store_edit(cx);
                form.input.summaries = summaries;
                form.update_preview(window, cx);
            });
        }));
    }

    /// A new branch is named only once the generator answers.
    fn naming_branches(&self) -> bool {
        self.naming.is_some() && matches!(self.input.mode, WorkMode::Combined | WorkMode::Parallel)
    }

    fn edit_slots(&mut self) -> &mut [Option<String>] {
        if self.input.mode == WorkMode::Parallel { &mut self.ticket_edits } else { &mut self.edits }
    }

    fn store_edit(&mut self, cx: &App) {
        let value = self.prompt.read(cx).value();
        if value.as_str() != self.displayed {
            if self.existing_route() {
                self.existing_edit = Some(value.to_string());
            } else {
                let index = self.prompt_index;
                self.edit_slots()[index] = Some(value.to_string());
            }
        }
    }

    fn launch_input(&self) -> AutoWorkInput {
        let mut input = self.input.clone();
        // The stored choice belongs to One branch, even after visiting the other modes.
        input.create_worktree = input.mode.creates_worktree(input.create_worktree);
        input
    }

    fn update_preview(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.preview = self.desk.upgrade().ok_or_else(|| "Desk is no longer available".to_owned()).and_then(|owner| {
            let desk = owner.read(cx);
            let session = desk.session.as_ref().ok_or_else(|| "Settings are not loaded".to_owned())?;
            action::plan_auto_work(&desk.snapshot.env(&session.config), &self.tickets, &self.launch_input()).map_err(|error| error.to_string())
        });
        let value = if self.existing_route() {
            self.existing_edit.clone().unwrap_or_else(|| auto_work::ticket_context(&self.tickets))
        } else {
            let index = self.prompt_index;
            self.edit_slots()[index]
                .clone()
                .or_else(|| self.preview.as_ref().ok()?.launches.get(index).map(|launch| launch.ticket_context.clone()))
                .unwrap_or_default()
        };
        if self.prompt.read(cx).value() != value {
            self.prompt.update(cx, |state, cx| state.set_value(value.clone(), window, cx));
        }
        self.displayed = value;
        cx.notify();
    }

    fn selected_agent(&self) -> Option<&RunningAgent> {
        let address = self.existing.as_deref()?;
        self.running.iter().find(|agent| agent.terminal.address == address && agent.can_send())
    }

    fn existing_conflict(&self) -> Option<&ExistingBranch> {
        (!self.existing_route() && !self.naming_branches()).then(|| self.preview.as_ref().ok().and_then(AutoWork::blocking_existing_branch)).flatten()
    }

    fn use_existing_branch(&mut self, branch: String, window: &mut Window, cx: &mut Context<Self>) {
        self.store_edit(cx);
        self.input.mode = WorkMode::Branch;
        self.input.branch = Some(BranchStart { repo: self.input.repo.clone(), branch, from: None });
        self.prompt_index = 0;
        self.update_preview(window, cx);
    }

    fn can_submit(&self) -> bool {
        !self.submitted
            && if self.existing_route() {
                self.selected_agent().is_some()
            } else {
                self.preview.is_ok()
                    && self.existing_conflict().is_none()
                    && !self.naming_branches()
                    && (self.presets.is_some() || matches!(self.input.manual, Some(ExecutionChoice::SingleAgent(_))))
            }
    }

    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.can_submit() {
            return false;
        }
        let Some(desk) = self.desk.upgrade() else { return true };
        if let Some(agent) = self.selected_agent() {
            let terminal = agent.terminal.clone();
            let prompt = auto_work::existing_agent_prompt(&self.prompt.read(cx).value(), &self.tickets);
            let Some(backend) = desk.read(cx).session.as_ref().map(|session| session.backend.clone()) else { return false };
            self.submitted = true;
            window.defer(cx, move |window, cx| {
                desk.update(cx, |desk, cx| {
                    desk.enqueue_local_task(
                        (Target::Agent { terminal: terminal.clone() }, model::Lane::Free),
                        ("herdr.ticket-handoff", "Send to Herdr"),
                        move |desk| {
                            const CHANGED: &str = "That Agent changed. Reopen Start with Agent to choose a destination.";
                            ensure!(desk.session.as_ref().is_some_and(|session| Arc::ptr_eq(&session.backend, &backend)), CHANGED);
                            let terminal = running_agents::current_target(&desk.snapshot, &terminal).context(CHANGED)?.clone();
                            Ok(move || {
                                action::send_to_running_agent(backend.runner.as_ref(), &terminal, &prompt)?;
                                Ok(format!("Sent Ticket context to {}", running_agents::name(&terminal)))
                            })
                        },
                        |desk, result, window, cx| match result {
                            Ok(note) => desk.menus.message = Some(menus::Status::Note(note.into())),
                            Err(error) => desk.action_error(error, window, cx),
                        },
                        window,
                        cx,
                    );
                });
            });
            return true;
        }
        self.store_edit(cx);
        let mut input = self.launch_input();
        input.base = self.base.value(cx).to_owned();
        input.edited_prompts = self.edit_slots().to_vec();
        let Ok(request) = serde_json::to_string(&input) else { return false };
        self.submitted = true;
        let target = Target::Tickets { tickets: self.tickets.clone() };
        window.defer(cx, move |window, cx| {
            desk.update(cx, |desk, cx| {
                desk.invoke_with(target, action::START_AUTO, action::Answers::from([("request".into(), request)]), None, window, cx);
            });
        });
        true
    }

    fn change_repo(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.input.repo == id {
            return;
        }
        let Some(owner) = self.desk.upgrade() else { return };
        let desk = owner.read(cx);
        let snapshot = desk.snapshot.clone();
        let Some(repo) = snapshot.repo_env(id) else { return };
        let source = desk.session.as_ref().map(|session| (session.backend.runner.clone(), repo.path.clone()));
        let (create_worktree, start_server) = launch_defaults(desk.session.as_ref().and_then(|session| session.config.repo(id)));
        let (head, base) = (repo.configured_worktree().and_then(|tree| tree.branch.clone()), repo.base.clone());
        let picker = Self::base_picker(&snapshot, Some(repo), window, cx);
        self.store_edit(cx);
        self.input.repo = id.into();
        self.input.head = head;
        self.input.base = base;
        self.input.create_worktree = create_worktree;
        self.input.start_server = start_server;
        self.input.branch = None;
        if self.input.mode == WorkMode::Branch {
            self.input.mode = WorkMode::Combined;
        }
        self.base = picker;
        self.load_presets(source, window, cx);
        self.update_preview(window, cx);
    }

    fn launch_options(&self, cx: &Context<Self>) -> impl IntoElement {
        let mode = self.input.mode;
        let mut worktree = mode.creates_worktree(self.input.create_worktree);
        let worktree_reason = match mode {
            WorkMode::Combined => None,
            WorkMode::CurrentBranch => Some("Uses the current branch’s checkout"),
            WorkMode::Parallel => Some("Parallel branches require separate worktrees"),
            WorkMode::Branch => {
                worktree = self.preview.as_ref().ok().and_then(|plan| plan.launches.first()).is_some_and(|launch| launch.item.worktree.is_none());
                Some(if worktree { "This branch gets its own worktree" } else { "Uses this branch’s worktree" })
            }
        };
        let has_server = self.desk.upgrade().is_some_and(|desk| desk.read(cx).snapshot.repo_env(&self.input.repo).is_some_and(|repo| repo.server.is_some()));
        let server_reason = (!has_server).then_some("No local dev server is configured for this repository");
        let server_label = if mode == WorkMode::Parallel { "Start a local dev server for each branch" } else { "Start local dev server" };
        v_flex()
            .gap_1()
            .child(
                h_flex()
                    .flex_wrap()
                    .gap_2()
                    .items_center()
                    .child(launch_checkbox("start-auto-worktree", "Create worktree", worktree, worktree_reason).on_change(cx.listener(
                        |form, value: &bool, window, cx| {
                            form.store_edit(cx);
                            form.input.create_worktree = *value;
                            form.update_preview(window, cx);
                        },
                    )))
                    .child(launch_checkbox("start-auto-server", server_label, has_server && self.input.start_server, server_reason).on_change(cx.listener(
                        |form, value: &bool, window, cx| {
                            form.store_edit(cx);
                            form.input.start_server = *value;
                            form.update_preview(window, cx);
                        },
                    ))),
            )
            .when(mode == WorkMode::Combined && !worktree, |group| {
                group.child(
                    label_line("start-auto-checkout-note", "Switch the existing checkout to the new branch".into()).text_color(cx.theme().muted_foreground),
                )
            })
    }

    fn modes(&self, cx: &Context<Self>) -> impl IntoElement {
        let parallel_problem = match self.tickets.len() {
            0 | 1 => Some("Select at least two tickets to start parallel branches".to_owned()),
            n if n > MAX_PARALLEL_STARTS => Some(format!("Select at most {MAX_PARALLEL_STARTS} tickets for parallel branches")),
            _ => None,
        };
        let current_problem = self.input.head.is_none().then(|| "Repository has no current branch".to_owned());
        let parallel = if self.tickets.len() > 1 { format!("Parallel · {} branches", self.tickets.len()) } else { "Parallel".to_owned() };
        group("start-auto-mode", "Work mode")
            .gap_1()
            .flex_wrap()
            .children(
                [
                    (WorkMode::Combined, "start-auto-mode-combined", "One branch".into(), None),
                    (WorkMode::CurrentBranch, "start-auto-mode-current", "Current branch".into(), current_problem),
                    (WorkMode::Parallel, "start-auto-mode-parallel", parallel, parallel_problem),
                ]
                .into_iter()
                .map(|(mode, id, label, reason)| {
                    let selected = self.input.mode == mode;
                    choice_button(id, label, selected).disabled(reason.is_some()).when_some(reason, |button, reason| button.tooltip(reason)).on_click(
                        cx.listener(move |form, _, window, cx| {
                            if form.input.mode != mode {
                                form.store_edit(cx);
                                form.input.mode = mode;
                                form.input.branch = None;
                                form.prompt_index = 0;
                                form.update_preview(window, cx);
                            }
                        }),
                    )
                }),
            )
            .when(self.input.mode == WorkMode::Branch, |row| row.child(choice_button("start-auto-mode-existing", "Existing branch".into(), true)))
    }

    fn existing_branch_callout(&self, conflict: &ExistingBranch, cx: &Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let where_note = if conflict.has_worktree { "Checked out in worktree" } else { "Local branch" };
        let agents_note = match conflict.running_agents {
            0 => String::new(),
            1 => " · 1 running agent".into(),
            n => format!(" · {n} running agents"),
        };
        let note = format!("Branch already exists · {where_note}{agents_note}");
        let branch = conflict.branch.clone();
        let sendable = conflict
            .sendable_agent
            .as_deref()
            .and_then(|address| self.running.iter().find(|agent| agent.terminal.address == address && agent.can_send()))
            .map(|agent| (agent.terminal.address.clone(), format!("Send to {}", running_agents::name(&agent.terminal))));
        v_flex()
            .id("start-auto-existing-branch")
            .accessibility_id("start-auto-existing-branch")
            .test_support()
            .role(Role::Group)
            .aria_label(note.clone())
            .gap_2()
            .p_2()
            .rounded(theme.radius)
            .border_1()
            .border_color(theme.warning)
            .bg(theme.secondary)
            .child(label_line("start-auto-existing-branch-note", note).text_color(theme.foreground))
            .child(
                h_flex()
                    .gap_2()
                    .flex_wrap()
                    .child(
                        Button::new("start-auto-use-existing-branch")
                            .accessibility_id("start-auto-use-existing-branch")
                            .small()
                            .primary()
                            .desk_label("Use existing branch")
                            .on_click(cx.listener(move |form, _, window, cx| form.use_existing_branch(branch.clone(), window, cx))),
                    )
                    .when_some(sendable, |row, (address, label)| {
                        row.child(
                            Button::new("start-auto-send-existing-branch")
                                .accessibility_id("start-auto-send-existing-branch")
                                .small()
                                .outline()
                                .desk_label(label)
                                .on_click(cx.listener(move |form, _, window, cx| {
                                    form.store_edit(cx);
                                    form.existing = Some(address.clone());
                                    form.update_preview(window, cx);
                                })),
                        )
                    }),
            )
    }

    fn repo_picker(&self, cx: &Context<Self>) -> impl IntoElement {
        let owner = cx.entity().downgrade();
        dropdown("start-auto-repo", self.input.repo.clone(), format!("Repository {}", self.input.repo)).dropdown_menu(move |mut menu, _, cx| {
            let Some(form) = owner.upgrade() else { return menu };
            let form = form.read(cx);
            for id in &form.repos {
                let repo = id.clone();
                let owner = owner.clone();
                menu = menu.item(PopupMenuItem::new(id.clone()).checked(form.input.repo == *id).on_click(move |_, window, cx| {
                    let _ = owner.update(cx, |form, cx| form.change_repo(&repo, window, cx));
                }));
            }
            menu
        })
    }

    fn team_picker(&self, cx: &Context<Self>) -> impl IntoElement {
        let team = match &self.input.manual {
            Some(ExecutionChoice::TeamPreset(id)) => Some(id.as_str()),
            _ => None,
        };
        let label = match (team, self.presets.as_deref()) {
            (Some(id), _) => format!("Team: {id}"),
            (_, None) => "Loading teams…".into(),
            (_, Some([])) => "No teams installed".into(),
            _ => "Team: Select…".into(),
        };
        let button = dropdown("start-auto-team", label.clone(), label).w(px(164.)).toggled(team.is_some());
        let Some(presets) = self.presets.as_deref().filter(|presets| !presets.is_empty()) else {
            return button.disabled(true).into_any_element();
        };
        let options = presets.iter().map(|preset| preset.id.clone()).collect::<Vec<_>>();
        let owner = cx.entity().downgrade();
        let selected = team.map(str::to_owned);
        let button = if team.is_some() { button.primary() } else { button };
        button
            .dropdown_menu(move |mut menu, _, _| {
                menu = menu.max_h(px(200.)).scrollable(true);
                for id in &options {
                    let team = id.clone();
                    let owner = owner.clone();
                    menu = menu.item(PopupMenuItem::new(id.clone()).checked(selected.as_ref() == Some(id)).on_click(move |_, window, cx| {
                        let _ = owner.update(cx, |form, cx| {
                            form.store_edit(cx);
                            form.input.manual = Some(ExecutionChoice::TeamPreset(team.clone()));
                            form.update_preview(window, cx);
                        });
                    }));
                }
                menu
            })
            .into_any_element()
    }

    fn existing_picker(&self, cx: &Context<Self>) -> impl IntoElement {
        let label = self.selected_agent().map_or_else(|| "Existing agent".into(), RunningAgent::label);
        let owner = cx.weak_entity();
        dropdown_trigger("start-auto-existing-agent")
            .small()
            .outline()
            .max_w(px(240.))
            .dropdown_caret(true)
            .icon(Icon::new(IconName::Bot).size_3p5())
            .accessibility_label(label.clone())
            .child(div().min_w_0().truncate().text_ellipsis_middle().child(label))
            .dropdown_menu(move |menu, _, cx| {
                let Some(form) = owner.upgrade() else { return menu };
                let form = form.read(cx);
                let owner = owner.clone();
                running_agents::append_menu(menu, &form.running, form.existing.as_deref(), move |address, window, cx| {
                    let _ = owner.update(cx, |form, cx| {
                        form.store_edit(cx);
                        form.existing = Some(address.to_owned());
                        form.update_preview(window, cx);
                    });
                })
            })
    }

    fn sizing(&self, cx: &Context<Self>) -> impl IntoElement {
        group("start-auto-sizing", "Agent or team sizing")
            .gap_1()
            .flex_wrap()
            .items_center()
            .child(choice_button("start-auto-sizing-auto", "Auto".into(), self.input.manual.is_none()).on_click(cx.listener(|form, _, window, cx| {
                form.store_edit(cx);
                form.input.manual = None;
                form.update_preview(window, cx);
            })))
            .children(self.agents.iter().map(|agent| {
                let choice = ExecutionChoice::SingleAgent(agent.clone());
                let selected = self.input.manual.as_ref() == Some(&choice);
                choice_button(format!("start-auto-agent-{agent}"), agent.clone(), selected).on_click(cx.listener(move |form, _, window, cx| {
                    form.store_edit(cx);
                    form.input.manual = Some(choice.clone());
                    form.update_preview(window, cx);
                }))
            }))
            .child(self.team_picker(cx))
            .when(!self.running.is_empty(), |row| row.child(self.existing_picker(cx)))
    }

    fn context_picker(&self, cx: &Context<Self>) -> impl IntoElement {
        let ticket = &self.tickets[self.prompt_index];
        let owner = cx.entity().downgrade();
        dropdown("start-auto-prompt-ticket", ticket.key.to_string(), format!("Prompt for {}", ticket.key)).dropdown_menu(move |mut menu, _, cx| {
            let Some(form) = owner.upgrade() else { return menu };
            let form = form.read(cx);
            for (idx, ticket) in form.tickets.iter().enumerate() {
                let owner = owner.clone();
                menu = menu.item(PopupMenuItem::new(ticket.key.to_string()).checked(idx == form.prompt_index).on_click(move |_, window, cx| {
                    let _ = owner.update(cx, |form, cx| {
                        form.store_edit(cx);
                        form.prompt_index = idx;
                        form.update_preview(window, cx);
                    });
                }));
            }
            menu
        })
    }
}

impl Render for StartAutoForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let launches = self.preview.as_ref().map_or(&[][..], |plan| &plan.launches);
        let existing = self.existing_route();
        let parallel = !existing && self.input.mode == WorkMode::Parallel;
        let current = !existing && self.input.mode == WorkMode::CurrentBranch;
        let picked = self.input.branch.as_ref().filter(|_| self.input.mode == WorkMode::Branch);
        let auto = self.input.manual.is_none();
        let recommendation = if existing {
            "Use the Agent’s checkout · No new branch or Worktree".into()
        } else if auto && self.presets.is_none() {
            "Checking installed teams…".into()
        } else if parallel {
            let teams = launches.iter().filter(|launch| matches!(launch.agent, StartAgent::Preset(_))).count();
            let agents = launches.len() - teams;
            format!("{} → {agents} single agent{} · {teams} team{}", if auto { "Auto" } else { "Manual" }, plural_suffix(agents), plural_suffix(teams))
        } else {
            launches.first().map_or_else(String::new, |launch| {
                let rationale = launch.rationale.split_once(" — ").map_or(launch.rationale.as_str(), |(short, _)| short);
                format!("{} → {} · {rationale}", if auto { "Auto" } else { "Manual" }, agent_label(launch))
            })
        };
        let subtitle = match (picked, self.tickets.len()) {
            (Some(start), 0) => start.branch.clone(),
            (Some(start), _) => format!("{} · {}", start.branch, self.tickets.iter().map(|ticket| ticket.key.as_str()).collect::<Vec<_>>().join(", ")),
            (None, 1) => self.tickets[0].key.to_string(),
            (None, count) => format!("{count} tickets selected"),
        };
        let muted = theme.muted_foreground;
        v_flex()
            .id("start-auto-dialog")
            .accessibility_id("start-auto-dialog")
            .test_support()
            .role(Role::Group)
            .aria_label(TITLE)
            .w_full()
            .gap_3()
            .text_size(OVERLAY_FONT)
            .child(div().text_color(muted).child(subtitle))
            .when(!existing && !self.locked_branch, |form| form.child(v_flex().gap_1().child(field_label("Work mode", cx)).child(self.modes(cx))))
            .when(!existing, |form| {
                form.child(
                    h_flex()
                        .items_start()
                        .gap_2()
                        .child(v_flex().flex_1().min_w_0().gap_1().child(field_label("Repository", cx)).map(|column| {
                            if self.locked_branch
                                && let Some(start) = picked
                            {
                                column.child(div().h_6().flex().items_center().child(start.repo.clone()))
                            } else {
                                column.child(self.repo_picker(cx))
                            }
                        }))
                        .when_some(picked, |row, start| {
                            row.child(
                                v_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .gap_1()
                                    .child(field_label("Branch", cx))
                                    .child(div().h_6().flex().items_center().child(branch_text(&start.branch, cx))),
                            )
                        })
                        .when(current, |row| {
                            row.child(
                                v_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .gap_1()
                                    .child(field_label("Current branch", cx))
                                    .child(div().h_6().flex().items_center().child(branch_text(self.input.head.as_deref().unwrap_or("Detached HEAD"), cx))),
                            )
                        })
                        .when(!current && picked.is_none(), |row| {
                            row.child(v_flex().flex_1().min_w_0().gap_1().child(field_label("Base", cx)).child(div().h_6().child(self.base.control(
                                "start-auto-base",
                                "Base branch",
                                false,
                                cx,
                            ))))
                        }),
                )
            })
            .when(!existing, |form| form.child(self.launch_options(cx)))
            .when(current, |form| {
                form.child(
                    label_line(
                        "start-auto-commit-note",
                        if self.tickets.len() > 1 {
                            "Parallel work → scoped [KEY] commits on the current branch".into()
                        } else {
                            "No new branch or worktree · Commit as [KEY] <summary>".into()
                        },
                    )
                    .text_color(muted),
                )
            })
            .when(!existing && self.naming_branches(), |form| {
                form.child(label_line("start-auto-naming", "Naming the branch from the Tickets…".into()).text_color(muted))
            })
            .when(!existing && !current && picked.is_none() && !launches.is_empty() && !self.naming_branches(), |form| {
                form.child(
                    v_flex()
                        .id("start-auto-branches")
                        .accessibility_id("start-auto-branches")
                        .test_support()
                        .role(Role::Group)
                        .aria_label("New branches")
                        .gap_1()
                        .max_h(px(72.))
                        .overflow_y_scroll()
                        .children(launches.iter().map(|launch| {
                            let label = format!("{} · {} · {}", launch.item.branch, agent_label(launch), launch.rationale);
                            h_flex()
                                .id(SharedString::from(launch.item.branch.clone()))
                                .gap_2()
                                .min_w_0()
                                .flex_none()
                                .tooltip(move |window, cx| Tooltip::new(label.clone()).build(window, cx))
                                .child(branch_text(&launch.item.branch, cx).flex_1())
                                .when(parallel && launch.existing.is_some(), |row| {
                                    row.child(div().flex_none().text_size(ROW_META_FONT).text_color(theme.warning).child("Already exists"))
                                })
                                .when(parallel, |row| {
                                    row.child(div().flex_none().max_w(px(144.)).truncate().text_ellipsis_middle().text_color(muted).child(agent_label(launch)))
                                })
                        })),
                )
            })
            .when_some(self.existing_conflict().cloned(), |form, conflict| form.child(self.existing_branch_callout(&conflict, cx)))
            .when_some(self.naming_note.clone().filter(|_| !existing && !current && picked.is_none()), |form, note| {
                form.child(label_line("start-auto-naming-note", note).text_color(muted))
            })
            .child(
                v_flex()
                    .gap_1()
                    .child(field_label(if existing { "Send to running agent" } else { "Agent or team" }, cx))
                    .when(!existing, |section| section.child(self.sizing(cx)))
                    .when(existing, |section| {
                        section.child(h_flex().gap_2().child(self.existing_picker(cx)).when(!self.repos.is_empty(), |row| {
                            row.child(
                                Button::new("start-auto-back-to-new")
                                    .accessibility_id("start-auto-back-to-new")
                                    .small()
                                    .ghost()
                                    .desk_label("Start new agent")
                                    .on_click(cx.listener(|form, _, window, cx| {
                                        form.store_edit(cx);
                                        form.existing = None;
                                        form.update_preview(window, cx);
                                    })),
                            )
                        }))
                    })
                    .child(label_line("start-auto-recommendation", recommendation).px_2().py_1().bg(theme.secondary).rounded(theme.radius).text_color(muted)),
            )
            .child(
                v_flex()
                    .gap_1()
                    .child(
                        h_flex()
                            .h_6()
                            .gap_2()
                            .child(field_label("Prompt", cx))
                            .when(parallel, |row| row.child(self.context_picker(cx)))
                            .child(div().flex_1())
                            .child(div().text_size(ROW_META_FONT).text_color(muted).child(if existing {
                                "Checkout and commit rules are added at send"
                            } else {
                                "Work mode rules are added at launch"
                            })),
                    )
                    .child(
                        div()
                            .id("start-auto-prompt")
                            .test_support()
                            .child(Textarea::new(&self.prompt).accessibility_id("start-auto-prompt").aria_label("Prompt").text_size(OVERLAY_FONT)),
                    ),
            )
            .when_some(self.preview.as_ref().err().filter(|_| !existing), |form, error| {
                form.child(label_line("start-auto-error", error.clone()).text_color(theme.danger))
            })
    }
}

fn launch_defaults(repo: Option<&hj_desk_core::config::Repo>) -> (bool, bool) {
    (repo.is_none_or(|repo| repo.worktree), repo.is_some_and(|repo| repo.start_server && repo.server.is_some()))
}

fn launch_checkbox(id: &'static str, label: &'static str, checked: bool, disabled: Option<&'static str>) -> Checkbox {
    Checkbox::new(id)
        .accessibility_id(id)
        .label(label)
        .small()
        .text_size(OVERLAY_FONT)
        .flex_none()
        .checked(checked)
        .disabled(disabled.is_some())
        .when_some(disabled, |checkbox, reason| checkbox.aria_description(reason).tooltip(reason))
}

fn plural_suffix(count: usize) -> &'static str {
    if count == 1 { "" } else { "s" }
}

fn agent_label(launch: &AutoWorkLaunch) -> String {
    match &launch.agent {
        StartAgent::Single(agent) => format!("Single agent ({})", agent.name),
        StartAgent::Preset(id) => format!("Team: {id}"),
    }
}

fn group(id: &'static str, label: &'static str) -> gpui_kit::base::ObservedElement<gpui_kit::Stateful<gpui_kit::Div>> {
    h_flex().id(id).accessibility_id(id).test_support().role(Role::Group).aria_label(label)
}

fn choice_button(id: impl Into<gpui_kit::ElementId>, label: String, selected: bool) -> Button {
    let id = id.into();
    let button = Button::new(id.clone()).accessibility_id(id.to_string()).small().desk_label(label).toggled(selected);
    if selected { button.primary() } else { button.outline() }
}

fn dropdown(id: &'static str, label: String, accessible: String) -> Button {
    dropdown_trigger(id)
        .accessibility_id(id)
        .small()
        .outline()
        .dropdown_caret(true)
        .accessibility_label(accessible)
        .child(div().min_w_0().truncate().text_ellipsis_middle().child(label))
}

fn field_label(label: &'static str, cx: &App) -> gpui_kit::Div {
    div().text_size(ROW_META_FONT).font_medium().text_color(cx.theme().muted_foreground).child(label)
}

fn label_line(id: &'static str, text: String) -> gpui_kit::base::ObservedElement<gpui_kit::Stateful<gpui_kit::Div>> {
    div().id(id).accessibility_id(id).test_support().role(Role::Label).aria_label(text.clone()).min_w_0().truncate().child(text)
}

fn branch_text(branch: &str, cx: &App) -> gpui_kit::Div {
    div().min_w_0().truncate().text_ellipsis_middle().font_family(cx.theme().mono_font_family.clone()).child(branch.to_owned())
}
