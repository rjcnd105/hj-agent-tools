//! Ask a Herdr Agent about one comment. The only dispatch capability is a local Runner.

use super::{
    DeskButtonLabel as _, HjDesk, ROW_META_FONT, dropdown_trigger,
    menus::Status,
    running_agents::{self, RunningAgent, Tier},
    tabular_numbers,
};
use crate::model::{Lane, TicketConnection};
use anyhow::{Context as _, ensure};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, IconName, Sizable as _, StyledExt as _, WindowExt as _,
    button::{Button, ButtonVariants as _},
    dialog::DialogFooter,
    h_flex,
    input::{InputEvent, Textarea, TextareaState},
    menu::{DropdownMenu as _, PopupMenu, PopupMenuItem},
    tooltip::Tooltip,
    v_flex,
};
use gpui_kit::{
    App, AppContext as _, Context, Entity, Focusable as _, InteractiveElement as _, IntoElement, ParentElement as _, Render, Role, SharedString,
    StatefulInteractiveElement as _, Styled, Subscription, TestSupportExt as _, WeakEntity, Window, div, prelude::FluentBuilder as _, px,
};
use hj_desk_core::{
    action::{self, CommentHerdrDestination, StartAgent, Target},
    feed::{FeedItem, FeedKind, FeedTarget},
    forge::{PrComment, PullRequest},
    herdr::{self, AgentSpec, CommentContext, PreparedCommentContext, TeamPreset, Terminal, TicketCommentRef},
    ticket::{Comment, Ticket, TicketKey, TrackerSource},
    workitem::WorkItem,
};
use std::{path::PathBuf, sync::Arc};

const TITLE: &str = "Ask agent in Herdr";
const ACTION: &str = "Ask in Herdr";
const ACTION_HELP: &str = "Ask agent in Herdr with thread up to this comment";
const FORM: &str = "comment-herdr-dialog";
const TARGET: &str = "comment-herdr-target";
const REQUEST: &str = "comment-herdr-request";
const SUBMIT: &str = "comment-herdr-submit";
const WIDTH: f32 = 480.;

#[derive(Clone)]
pub(super) enum CommentRow {
    Ticket { key: TicketKey, source: Option<TrackerSource>, id: String },
    Pr { repo: String, pr_id: u64, id: String },
}

impl CommentRow {
    fn open(&self, desk: &mut HjDesk, window: &mut Window, cx: &mut Context<HjDesk>) {
        match self {
            Self::Ticket { key, source, id } => desk.open_detail_ticket_comment_herdr(key, source.as_ref(), id, window, cx),
            Self::Pr { repo, pr_id, id } => desk.open_detail_pr_comment_herdr(repo, *pr_id, id, window, cx),
        }
    }
}

pub(super) fn row_button(owner: WeakEntity<HjDesk>, row: CommentRow) -> Button {
    let id: SharedString = match &row {
        CommentRow::Ticket { id, .. } => format!("detail-comment-herdr-{id}"),
        CommentRow::Pr { id, .. } => format!("detail-pr-comment-herdr-{id}"),
    }
    .into();
    Button::new(id.clone())
        .accessibility_id(id)
        .accessibility_label(ACTION_HELP)
        .small()
        .ghost()
        .icon(Icon::new(IconName::Bot).size_3p5())
        .tooltip(ACTION)
        .on_click(move |_, window, cx| {
            let _ = owner.update(cx, |desk, cx| row.open(desk, window, cx));
        })
}

pub(super) fn menu_item(f: impl Fn(&mut HjDesk, &mut Window, &mut Context<HjDesk>) + 'static, owner: WeakEntity<HjDesk>) -> PopupMenuItem {
    PopupMenuItem::new("Ask in Herdr…").icon(IconName::Bot).on_click(move |_, window, cx| {
        let _ = owner.update(cx, |desk, cx| f(desk, window, cx));
    })
}

pub(super) fn row_menu(popup: PopupMenu, owner: WeakEntity<HjDesk>, row: CommentRow) -> PopupMenu {
    popup.item(menu_item(move |desk, window, cx| row.open(desk, window, cx), owner))
}

pub(super) struct Thread {
    subject: Subject,
    label: String,
    prepared: PreparedCommentContext,
    // `Exact` has no ordinal in the recent PR window.
    pr_scope: Option<PrScope>,
}

#[derive(Clone, Copy)]
enum PrScope {
    Window,
    Exact,
}

fn by(author: &str) -> String {
    if author.is_empty() { "Comment".to_owned() } else { format!("Comment by {author}") }
}

fn pr_note(comment: &PrComment) -> String {
    comment.location.as_ref().map_or_else(|| by(&comment.author), |path| format!("Inline comment at {path}"))
}

impl Thread {
    fn ticket(ticket: &Ticket, source: Option<&TrackerSource>, comments: &[Comment], id: &str) -> Option<Self> {
        let target = comments.iter().position(|comment| comment.id == id)?;
        Some(Self::ticket_at(ticket, source, comments.len(), target, |index| (&comments[index]).into()))
    }

    pub(super) fn ticket_at<'a>(
        ticket: &Ticket,
        source: Option<&TrackerSource>,
        count: usize,
        target: usize,
        comment_at: impl Fn(usize) -> TicketCommentRef<'a>,
    ) -> Self {
        let label = format!("{} · {} · #{} of {count}", ticket.key, by(comment_at(target).author), target + 1);
        Self {
            subject: Subject::Ticket(ticket.key.clone(), source.cloned()),
            label,
            prepared: herdr::prepare_ticket_comment_context(ticket, count, target, comment_at),
            pr_scope: None,
        }
    }

    pub(super) fn pr<C: std::borrow::Borrow<PrComment>>(repo: &str, pr: &PullRequest, comments: &[C], id: &str) -> Option<Self> {
        let target = comments.iter().position(|comment| comment.borrow().id == id)?;
        let keys = TicketKey::find_all(&pr.source);
        Some(Self {
            subject: Subject::Pr(repo.to_owned(), pr.id, pr.source.clone()),
            label: format!("PR #{} · {} · #{} of {} loaded", pr.id, pr_note(comments[target].borrow()), target + 1, comments.len()),
            prepared: herdr::prepare_pr_comment_context(repo, pr, &keys, comments, target),
            pr_scope: Some(PrScope::Window),
        })
    }

    pub(super) fn pr_only(repo: &str, pr: &PullRequest, comment: &PrComment) -> Self {
        let keys = TicketKey::find_all(&pr.source);
        Self {
            subject: Subject::Pr(repo.to_owned(), pr.id, pr.source.clone()),
            label: format!("PR #{} · {}", pr.id, pr_note(comment)),
            prepared: herdr::prepare_pr_comment_only_context(repo, pr, &keys, comment),
            pr_scope: Some(PrScope::Exact),
        }
    }

    fn excerpt(item: &FeedItem) -> Option<Self> {
        let (subject, label) = match &item.target {
            FeedTarget::Ticket { key, source, .. } => (Subject::Ticket(key.clone(), Some(source.clone())), format!("{key} · {}", by(&item.author))),
            FeedTarget::PullRequest { repo, pr_id, source_branch, .. } => {
                (Subject::Pr(repo.clone(), *pr_id, source_branch.clone()), format!("PR #{pr_id} · {}", by(&item.author)))
            }
            FeedTarget::Slack { .. } => return None,
        };
        Some(Self { subject, label, prepared: herdr::prepare_comment_excerpt_context(item), pr_scope: None })
    }

    fn pr_window_note(&self) -> Option<&'static str> {
        self.pr_scope.map(|scope| match scope {
            PrScope::Window => herdr::PR_COMMENT_WINDOW_NOTE,
            PrScope::Exact => herdr::PR_COMMENT_ONLY_NOTE,
        })
    }
}

#[derive(Clone)]
enum Subject {
    Ticket(TicketKey, Option<TrackerSource>),
    Pr(String, u64, String),
}

impl Subject {
    fn links(&self, item: &WorkItem) -> bool {
        match self {
            Self::Ticket(key, _) => item.tickets.contains(key),
            Self::Pr(repo, id, branch) => &item.repo == repo && (item.prs.iter().any(|pr| pr.id == *id) || (!branch.is_empty() && &item.branch == branch)),
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
struct LaunchPath {
    repo: String,
    repository: PathBuf,
    branch: Option<String>,
    cwd: PathBuf,
}

impl LaunchPath {
    fn label(&self) -> String {
        self.branch.as_ref().map_or_else(|| self.repo.clone(), |branch| format!("{} · {branch}", self.repo))
    }
}

struct Destinations {
    launch: Option<LaunchPath>,
    terminals: Vec<RunningAgent>,
}

impl HjDesk {
    fn comment_destinations(&self, subject: &Subject, desk: &str) -> Option<Destinations> {
        let config = self.presentation_config()?;
        let desk = config.desk(desk)?;
        let terminals = match subject {
            Subject::Ticket(key, source) => running_agents::for_tickets(&self.snapshot, config, desk, [(key, source.as_ref())]),
            Subject::Pr(repo, id, branch) => running_agents::for_pr(&self.snapshot, desk, repo, *id, branch),
        };
        if let Subject::Ticket(key, source) = subject
            && !running_agents::may_link_ticket(desk, key, source.as_ref())
        {
            return Some(Destinations { launch: None, terminals });
        }
        let active = self.active_repos.get(&desk.name);
        let repo_rank = |id: &str| (active.is_none_or(|active| active != id), desk.repos.iter().position(|repo| repo == id));
        let mut items: Vec<_> = self.snapshot.items.iter().filter(|item| desk.repos.contains(&item.repo) && subject.links(item)).collect();
        items.sort_by_key(|item| repo_rank(&item.repo));
        let launch = items.iter().find_map(|item| {
            let repository = config.repo(&item.repo)?.path.clone();
            let cwd = item.worktree_path()?.clone();
            Some(LaunchPath { repo: item.repo.clone(), repository, branch: Some(item.branch.clone()), cwd })
        });
        let launch = launch.or_else(|| {
            let repo = match subject {
                Subject::Ticket(key, _) => {
                    desk.repos.iter().filter_map(|id| config.repo(id)).filter(|repo| repo.in_project(key.project())).min_by_key(|repo| repo_rank(&repo.id))
                }
                Subject::Pr(id, ..) => desk.repos.contains(id).then(|| config.repo(id)).flatten(),
            }?;
            Some(LaunchPath { repo: repo.id.clone(), repository: repo.path.clone(), branch: None, cwd: repo.path.clone() })
        });
        Some(Destinations { launch, terminals })
    }

    pub(super) fn ask_summary_comment_in_herdr(&mut self, item: FeedItem, window: &mut Window, cx: &mut Context<Self>) {
        let cached = match &item.target {
            FeedTarget::Ticket { key, source, comment_id: Some(id) } => self
                .presentation_config()
                .and_then(|config| TicketConnection::from_source(config, source.clone()))
                .and_then(|connection| self.snapshot.ticket_detail_ref(key, &connection))
                .and_then(|detail| Thread::ticket(&detail.ticket, Some(source), &detail.comments, id)),
            FeedTarget::PullRequest { repo, pr_id, comment_id: Some(id), .. } => self.detail_pr_comment_thread(repo, *pr_id, id),
            _ => return,
        };
        let desk = item.desk.clone();
        match cached {
            Some(thread) => self.open_comment_herdr(thread, desk, None, window, cx),
            None => {
                if let Some(thread) = Thread::excerpt(&item) {
                    self.open_comment_herdr(thread, desk, Some(item), window, cx);
                }
            }
        }
    }

    pub(super) fn open_comment_herdr(&mut self, thread: Thread, desk_name: String, fetch: Option<FeedItem>, window: &mut Window, cx: &mut Context<Self>) {
        if window.has_active_dialog(cx) {
            return;
        }
        let Some(session) = self.session.as_ref() else {
            self.menus.message = Some(Status::Note("Wait for HjDesk to connect before sending to Herdr".into()));
            cx.notify();
            return;
        };
        let Some(Destinations { launch, terminals }) = self.comment_destinations(&thread.subject, &desk_name) else { return };
        let runner = session.backend.runner.clone();
        let backend = session.backend.clone();
        let snapshot = self.snapshot.clone();
        let agents = session.config.agents.clone();
        let preferred = session.config.last_start_agent.as_deref().and_then(|name| agents.iter().position(|agent| agent.name == name)).unwrap_or(0);
        let destination = terminals
            .iter()
            .find(|agent| agent.tier == Tier::Linked && agent.can_send())
            .map_or(Destination::New, |agent| Destination::Running(agent.terminal.address.clone()));
        let listing_path = launch.as_ref().map(|path| path.cwd.clone());
        let loading = fetch.is_some();
        let desk = cx.weak_entity();
        let form = cx.new(|cx: &mut Context<AskComment>| {
            let input =
                cx.new(|cx| TextareaState::new(window, cx).auto_grow(2, 5).placeholder("Optional instruction (e.g. fix this feedback, explain this comment…)"));
            let subscription = cx.subscribe_in(&input, window, |form, _, event: &InputEvent, window, cx| match event {
                InputEvent::Change => {
                    form.context = form.thread.prepared.with_request(&form.input.read(cx).value());
                    cx.notify();
                }
                InputEvent::PressEnter { secondary: true, .. } => {
                    cx.stop_propagation();
                    form.submit(window, cx);
                }
                _ => {}
            });
            AskComment {
                desk,
                desk_name,
                context: thread.prepared.with_request(""),
                thread,
                loading,
                launch,
                terminals,
                destination,
                agents,
                new_agent: NewAgent::Single(preferred),
                teams: None,
                input,
                sending: false,
                problem: None,
                _subscription: subscription,
            }
        });
        if let Some(path) = listing_path {
            form.update(cx, |_, cx| {
                cx.spawn(async move |form, cx| {
                    let teams = cx.background_spawn(async move { herdr::team_presets(runner.as_ref(), &path).unwrap_or_default() }).await;
                    let _ = form.update(cx, |form, cx| {
                        form.teams = Some(teams);
                        cx.notify();
                    });
                })
                .detach();
            });
        }
        if let Some(item) = fetch {
            form.update(cx, |_, cx| {
                cx.spawn(async move |form, cx| {
                    let thread = cx
                        .background_spawn(async move {
                            match item.target {
                                FeedTarget::Ticket { key, source, comment_id: Some(id) } => {
                                    let provider = backend.trackers.for_ticket(&key, Some(&source)).ok()?;
                                    let (ticket, comments) = provider.ticket_with_comments(&key).ok()?;
                                    Thread::ticket(&ticket, Some(&source), &comments, &id)
                                }
                                FeedTarget::PullRequest { repo, pr_id, comment_id: Some(id), .. } => {
                                    let forge = backend.forges.get(&repo)?;
                                    let loaded;
                                    let pr = if let Some(pr) = snapshot.pull_request(&repo, pr_id) {
                                        pr
                                    } else {
                                        loaded = forge.pull_requests().ok()?.into_iter().find(|pr| pr.id == pr_id)?;
                                        &loaded
                                    };
                                    let comments = forge.pr_comments(pr_id).unwrap_or_default();
                                    Thread::pr(&repo, pr, &comments, &id).or_else(|| {
                                        let inline = matches!(item.kind, FeedKind::PrComment { inline: true });
                                        let comment = forge.pr_comment(pr_id, &id, inline).ok().flatten()?;
                                        (comment.id == id).then(|| Thread::pr_only(&repo, pr, &comment))
                                    })
                                }
                                _ => None,
                            }
                        })
                        .await;
                    let _ = form.update(cx, |form, cx| {
                        form.loading = false;
                        if let Some(thread) = thread {
                            form.context = thread.prepared.with_request(&form.input.read(cx).value());
                            form.thread = thread;
                        }
                        cx.notify();
                    });
                })
                .detach();
            });
        }
        show_form(form, window, cx);
    }
}

#[derive(Clone, PartialEq, Eq)]
enum Destination {
    Running(String),
    New,
}

enum NewAgent {
    Single(usize),
    Team(String),
}

struct AskComment {
    desk: WeakEntity<HjDesk>,
    desk_name: String,
    thread: Thread,
    context: CommentContext,
    loading: bool,
    launch: Option<LaunchPath>,
    terminals: Vec<RunningAgent>,
    destination: Destination,
    agents: Vec<AgentSpec>,
    new_agent: NewAgent,
    teams: Option<Vec<TeamPreset>>,
    input: Entity<TextareaState>,
    sending: bool,
    problem: Option<String>,
    _subscription: Subscription,
}

fn show_form(form: Entity<AskComment>, window: &mut Window, cx: &mut App) {
    let focus = form.read(cx).input.read(cx).focus_handle(cx);
    window.open_dialog(cx, move |dialog, _, cx| {
        let state = form.read(cx);
        let disabled = state.blocked();
        let running = state.destination != Destination::New;
        let sending = state.sending;
        let submit = form.clone();
        let confirm = form.clone();
        let cancel = form.clone();
        dialog
            .title(TITLE)
            .w(px(WIDTH))
            .overlay_closable(false)
            .close_button(false)
            .child(form.clone())
            .footer(
                DialogFooter::new()
                    .child(
                        Button::new("comment-herdr-cancel").outline().desk_label("Cancel").disabled(sending).on_click(|_, window, cx| window.close_dialog(cx)),
                    )
                    .child(
                        Button::new(SUBMIT)
                            .accessibility_id(SUBMIT)
                            .primary()
                            .desk_label(if running { "Send to Herdr" } else { "Start in Herdr" })
                            .loading(sending)
                            .disabled(disabled.is_some())
                            .when_some(disabled, |button, reason| button.tooltip(reason))
                            .on_click(move |_, window, cx| submit.update(cx, |form, cx| form.submit(window, cx))),
                    ),
            )
            .on_ok(move |_, window, cx| {
                confirm.update(cx, |form, cx| form.submit(window, cx));
                false
            })
            .on_cancel(move |_, _, cx| !cancel.read(cx).sending)
    });
    focus.focus(window, cx);
}

fn elided(text: String) -> gpui_kit::Div {
    div().min_w_0().truncate().text_ellipsis_middle().child(text)
}

fn field(label: &'static str) -> gpui_kit::Div {
    div().font_medium().text_size(ROW_META_FONT).child(label)
}

impl AskComment {
    fn blocked(&self) -> Option<&'static str> {
        if self.loading {
            Some("Loading the comment thread")
        } else if self.sending {
            Some("Sending to Herdr…")
        } else if self.destination == Destination::New && self.launch.is_none() {
            Some("No matching Repository in this Desk")
        } else if self.destination == Destination::New && matches!(self.new_agent, NewAgent::Single(i) if i >= self.agents.len()) {
            Some("Configure an Agent or select a Team")
        } else {
            None
        }
    }

    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.blocked().is_some() {
            return;
        }
        let Some(desk) = self.desk.upgrade() else { return };
        let Some(backend) = desk.read(cx).session.as_ref().map(|session| session.backend.clone()) else { return };
        let subject = self.thread.subject.clone();
        let desk_name = self.desk_name.clone();
        let (target, lane, selected) = match &self.destination {
            Destination::Running(address) => {
                let Some(agent) = self.terminals.iter().find(|agent| &agent.terminal.address == address) else { return };
                (Target::Agent { terminal: agent.terminal.clone() }, Lane::Free, SelectedDestination::Running(agent.terminal.clone()))
            }
            Destination::New => {
                let Some(path) = self.launch.clone() else { return };
                let agent = match &self.new_agent {
                    NewAgent::Single(i) => {
                        let Some(agent) = self.agents.get(*i) else { return };
                        StartAgent::Single(agent.clone())
                    }
                    NewAgent::Team(id) => StartAgent::Preset(id.clone()),
                };
                (Target::Repo { repo: path.repo.clone() }, Lane::Repo(path.repo.clone()), SelectedDestination::New { agent, path })
            }
        };
        let context = self.thread.prepared.with_request(&self.input.read(cx).value());
        let form = cx.weak_entity();
        self.sending = true;
        self.problem = None;
        cx.notify();
        desk.update(cx, |desk, cx| {
            desk.enqueue_local_task(
                super::menus::LocalAction::new(target, lane, "herdr.comment", "Ask in Herdr"),
                move |desk, _| {
                    const CHANGED: &str = "That destination changed. Reopen the dialog to choose it again.";
                    ensure!(desk.session.as_ref().is_some_and(|session| Arc::ptr_eq(&session.backend, &backend)), CHANGED);
                    let dispatch = match selected {
                        SelectedDestination::Running(terminal) => {
                            Dispatch::Running(running_agents::current_target(&desk.snapshot, &terminal).context(CHANGED)?.clone())
                        }
                        SelectedDestination::New { agent, path } => {
                            let current = desk.comment_destinations(&subject, &desk_name).context(CHANGED)?;
                            ensure!(current.launch.as_ref() == Some(&path), CHANGED);
                            let item = path.branch.as_ref().and_then(|branch| desk.snapshot.item(&path.repo, branch)).cloned().map(Box::new);
                            Dispatch::New { agent, path, item }
                        }
                    };
                    Ok(move || dispatch.send(backend.runner.as_ref(), &context))
                },
                move |desk, result, window, cx| match result {
                    Ok(note) => {
                        desk.menus.message = Some(Status::Note(note.into()));
                        let _ = form.update(cx, |_, cx| window.close_dialog(cx));
                    }
                    Err(error) => {
                        let _ = form.update(cx, |form, cx| {
                            form.sending = false;
                            form.problem = Some(error.to_string());
                            cx.notify();
                        });
                    }
                },
                window,
                cx,
            );
        });
    }

    fn destination_picker(&self, cx: &Context<Self>) -> impl IntoElement {
        let label = match &self.destination {
            Destination::Running(address) => self
                .terminals
                .iter()
                .find(|agent| &agent.terminal.address == address)
                .map_or_else(|| "Running agent".into(), |agent| format!("Send to running agent: {}", agent.label())),
            Destination::New if self.launch.is_none() && self.terminals.iter().any(RunningAgent::can_send) => "Choose a running agent".into(),
            Destination::New => "Start new agent".into(),
        };
        let owner = cx.weak_entity();
        let button = dropdown_trigger(TARGET)
            .outline()
            .w_full()
            .icon(Icon::new(IconName::Bot).size_3p5())
            .dropdown_caret(true)
            .accessibility_label(label.clone())
            .child(elided(label))
            .disabled(self.sending);
        button.dropdown_menu(move |mut popup, _, cx| {
            let Some(form) = owner.upgrade() else { return popup };
            let form = form.read(cx);
            let selected = match &form.destination {
                Destination::Running(address) => Some(address.as_str()),
                Destination::New => None,
            };
            if !form.terminals.is_empty() {
                let owner = owner.clone();
                popup = running_agents::append_menu(popup, &form.terminals, selected, move |address, _, cx| {
                    let _ = owner.update(cx, |form, cx| {
                        form.destination = Destination::Running(address.to_owned());
                        form.problem = None;
                        cx.notify();
                    });
                })
                .separator();
            }
            let owner = owner.clone();
            popup.item(
                PopupMenuItem::new("Start new agent")
                    .checked(form.launch.is_some() && form.destination == Destination::New)
                    .disabled(form.launch.is_none())
                    .on_click(move |_, _, cx| {
                        let _ = owner.update(cx, |form, cx| {
                            form.destination = Destination::New;
                            form.problem = None;
                            cx.notify();
                        });
                    }),
            )
        })
    }

    fn team_picker(&self, cx: &Context<Self>) -> impl IntoElement {
        let active = match &self.new_agent {
            NewAgent::Team(id) => Some(id.as_str()),
            _ => None,
        };
        let label = format!(
            "Team: {}",
            active.map_or_else(
                || match self.teams.as_deref() {
                    None => "Loading…",
                    Some([]) => "None available",
                    Some(_) => "Select…",
                },
                |id| self.teams.iter().flatten().find(|team| team.id == id).and_then(|team| team.name.as_deref()).unwrap_or(id),
            )
        );
        let owner = cx.weak_entity();
        let available = self.teams.as_ref().is_some_and(|teams| !teams.is_empty());
        dropdown_trigger("comment-herdr-team")
            .small()
            .when(active.is_some(), Button::primary)
            .when(active.is_none(), Button::outline)
            .toggled(active.is_some())
            .dropdown_caret(true)
            .max_w(px(208.))
            .accessibility_label(label.clone())
            .child(elided(label))
            .disabled(self.sending || !available)
            .when(!available, |button| button.tooltip("No Team preset is available yet"))
            .dropdown_menu(move |mut popup, _, cx| {
                let Some(form) = owner.upgrade() else { return popup };
                let form = form.read(cx);
                popup = popup.max_w(px(280.)).max_h(px(200.)).scrollable(true);
                for team in form.teams.iter().flatten() {
                    let id = team.id.clone();
                    let name = team.name.as_deref().unwrap_or(&id);
                    let checked = matches!(&form.new_agent, NewAgent::Team(selected) if selected == &id);
                    let owner = owner.clone();
                    popup = popup.item(PopupMenuItem::new(name.to_owned()).checked(checked).on_click(move |_, _, cx| {
                        let _ = owner.update(cx, |form, cx| {
                            form.new_agent = NewAgent::Team(id.clone());
                            form.problem = None;
                            cx.notify();
                        });
                    }));
                }
                popup
            })
    }

    fn range_label(&self) -> String {
        if self.loading {
            return "Loading comment thread…".to_owned();
        }
        let mut label = if let Some(range) = &self.context.included {
            let count =
                if range.start() == range.end() { format!("comment #{}", range.start()) } else { format!("comments #{}–#{}", range.start(), range.end()) };
            let omitted = if *range.start() > 1 { " · Earlier comments omitted" } else { "" };
            format!("Description + {count}{omitted}")
        } else if matches!(self.thread.pr_scope, Some(PrScope::Exact)) {
            "Description + selected comment".to_owned()
        } else {
            "Comment excerpt only · Thread unavailable".to_owned()
        };
        if self.context.clipped {
            label.push_str(" · Long text shortened");
        }
        label
    }
}

enum SelectedDestination {
    Running(Terminal),
    New { agent: StartAgent, path: LaunchPath },
}

enum Dispatch {
    Running(Terminal),
    New { agent: StartAgent, path: LaunchPath, item: Option<Box<WorkItem>> },
}

impl Dispatch {
    fn send(self, runner: &dyn hj_desk_core::run::Runner, context: &CommentContext) -> anyhow::Result<String> {
        let (destination, mut note) = match &self {
            Self::Running(terminal) => (CommentHerdrDestination::Running(terminal), format!("Sent comment context to {}", running_agents::name(terminal))),
            Self::New { agent, path, item } => (
                CommentHerdrDestination::New { agent, repository: &path.repository, item: item.as_deref() },
                format!("Started {} in Herdr with comment context", agent.name()),
            ),
        };
        if !action::dispatch_comment_herdr(runner, destination, context)?.is_empty() {
            note.push_str(" · Could not link every Agent");
        }
        Ok(note)
    }
}

impl Render for AskComment {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let context = self.thread.label.clone();
        let range = self.range_label();
        v_flex()
            .id(FORM)
            .accessibility_id(FORM)
            .test_support()
            .role(Role::Group)
            .aria_label(TITLE)
            .gap_3()
            .min_w_0()
            .text_size(px(12.))
            .child(
                v_flex()
                    .gap_1()
                    .p_3()
                    .rounded(cx.theme().radius)
                    .border_1()
                    .border_color(cx.theme().border)
                    .min_w_0()
                    .font_features(tabular_numbers())
                    .child(
                        div()
                            .id("comment-herdr-context")
                            .test_support()
                            .role(Role::Label)
                            .aria_label(context.clone())
                            .font_semibold()
                            .child(elided(context.clone()))
                            .tooltip(move |window, cx| Tooltip::new(context.clone()).build(window, cx)),
                    )
                    .child(
                        div()
                            .id("comment-herdr-range")
                            .accessibility_id("comment-herdr-range")
                            .test_support()
                            .role(Role::Label)
                            .aria_label(range.clone())
                            .text_color(muted)
                            .text_size(ROW_META_FONT)
                            .child(range),
                    )
                    .when_some(self.thread.pr_window_note(), |banner, note| {
                        banner.child(
                            div()
                                .id("comment-herdr-window-note")
                                .accessibility_id("comment-herdr-window-note")
                                .test_support()
                                .role(Role::Label)
                                .aria_label(note)
                                .text_color(muted)
                                .text_size(ROW_META_FONT)
                                .child(note),
                        )
                    }),
            )
            .child(
                v_flex()
                    .gap_1()
                    .text_color(muted)
                    .child(field("Destination"))
                    .child(self.destination_picker(cx))
                    .when(self.destination == Destination::New && self.launch.is_some(), |section| {
                        section
                            .child(
                                h_flex()
                                    .flex_wrap()
                                    .gap_1()
                                    .pt_1()
                                    .children(self.agents.iter().enumerate().map(|(i, agent)| {
                                        let active = matches!(self.new_agent, NewAgent::Single(selected) if selected == i);
                                        Button::new(("comment-herdr-agent", i))
                                            .small()
                                            .when(active, Button::primary)
                                            .when(!active, Button::outline)
                                            .toggled(active)
                                            .desk_label(agent.name.clone())
                                            .disabled(self.sending)
                                            .on_click(cx.listener(move |form, _, _, cx| {
                                                form.new_agent = NewAgent::Single(i);
                                                form.problem = None;
                                                cx.notify();
                                            }))
                                    }))
                                    .child(self.team_picker(cx)),
                            )
                            .when_some(self.launch.as_ref(), |section, launch| {
                                let label = format!("Starts in {}", launch.label());
                                section.child(
                                    div()
                                        .id("comment-herdr-launch-path")
                                        .min_w_0()
                                        .truncate()
                                        .text_ellipsis_middle()
                                        .text_size(ROW_META_FONT)
                                        .child(label.clone())
                                        .tooltip(move |window, cx| Tooltip::new(label.clone()).build(window, cx)),
                                )
                            })
                    })
                    .when(self.destination == Destination::New && self.launch.is_none(), |section| {
                        section.child(div().text_size(ROW_META_FONT).child("No matching Repository in this Desk"))
                    }),
            )
            .child(
                v_flex().gap_1().text_color(muted).child(field("Request · Optional")).child(
                    div()
                        .id(REQUEST)
                        .test_support()
                        .child(Textarea::new(&self.input).accessibility_id(REQUEST).aria_label("Optional instruction").disabled(self.sending)),
                ),
            )
            .when_some(self.problem.clone(), |body, problem| {
                body.child(div().id("comment-herdr-problem").text_color(cx.theme().danger).role(Role::Label).aria_label(problem.clone()).child(problem))
            })
    }
}

#[cfg(test)]
mod tests;
