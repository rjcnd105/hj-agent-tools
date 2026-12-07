//! Read-only parent navigation. The selected child and its composer never move.
use super::*;
use hj_desk_core::{config::Tracker, ticket::TicketParent};
use hj_desk_providers::http::Refused;

#[cfg(test)]
#[path = "parent_tests.rs"]
mod parent_tests;

const OPEN: &str = "detail-ticket-parent-open";
const BACK: &str = "detail-ticket-parent-back";
const BROWSER: &str = "detail-ticket-parent-browser";
const STATUS: &str = "detail-ticket-parent-status";
const CACHE_LIMIT: usize = 12;

#[derive(PartialEq, Eq, Clone)]
struct Key {
    connection: model::TicketConnection,
    ticket: TicketKey,
    generation: u64,
}

struct ReadThread {
    ticket: Ticket,
    comments: Vec<TicketComment>,
    images: Arc<[Attachment]>,
}

#[derive(Clone, Copy)]
enum Failure {
    Retry,
    Denied,
    Missing,
    Disconnected,
}

impl Failure {
    fn from_error(error: anyhow::Error) -> Self {
        match error.downcast_ref::<Refused>().map(|err| err.status) {
            Some(401 | 403) => Self::Denied,
            Some(404) => Self::Missing,
            _ => Self::Retry,
        }
    }
}

enum Reading {
    Loading,
    Ready(Arc<ReadThread>),
    Failed(Failure),
}

struct Active {
    child: Selection,
    relation: TicketParent,
    key: Key,
    reading: Reading,
    browser_url: Option<String>,
}

struct Flight {
    key: Key,
    child: Selection,
    navigation: u64,
    _task: Task<()>,
}

pub(super) struct ParentPane {
    generation: u64,
    navigation: u64,
    cache: VecDeque<(Key, Arc<ReadThread>)>,
    flights: Vec<Flight>,
    active: Option<Active>,
    scroll: ListState,
    open_focus: FocusHandle,
    back_focus: FocusHandle,
}

impl ParentPane {
    pub(super) fn new(cx: &mut App) -> Self {
        Self {
            generation: 0,
            navigation: 0,
            cache: VecDeque::new(),
            flights: Vec::new(),
            active: None,
            scroll: ListState::new(0, ListAlignment::Top, px(120.)),
            open_focus: cx.focus_handle(),
            back_focus: cx.focus_handle(),
        }
    }

    pub(super) fn leave(&mut self) -> bool {
        self.scroll.reset(0);
        self.active.take().is_some()
    }

    pub(super) fn is_open(&self) -> bool {
        self.active.is_some()
    }

    pub(super) fn selection_changed(&mut self) {
        self.navigation += 1;
        self.leave();
    }

    pub(super) fn invalidate(&mut self) -> bool {
        self.generation += 1;
        self.cache.clear();
        self.flights.clear();
        self.leave()
    }

    fn cached(&mut self, key: &Key) -> Option<Arc<ReadThread>> {
        let index = self.cache.iter().position(|(cached, _)| cached == key)?;
        let entry = self.cache.remove(index)?;
        let thread = entry.1.clone();
        self.cache.push_back(entry);
        Some(thread)
    }

    fn remember(&mut self, key: Key, thread: Arc<ReadThread>) {
        self.cache.retain(|(cached, _)| cached != &key);
        self.cache.push_back((key, thread));
        if self.cache.len() > CACHE_LIMIT {
            self.cache.pop_front();
        }
    }
}

fn browser_url(connection: &model::TicketConnection, key: &TicketKey, url: &str) -> Option<String> {
    let expected = connection.tracker.ticket_url(key)?;
    let rest = url.strip_prefix("https://").or_else(|| url.strip_prefix("http://"))?;
    let (authority, _) = rest.split_once('/')?;
    if authority.is_empty() || authority.contains('@') || url.contains('\\') || url.chars().any(char::is_whitespace) || url.chars().any(char::is_control) {
        return None;
    }
    let verified = url == expected
        || matches!(connection.tracker, Tracker::Linear { .. })
            && url
                .strip_prefix(&expected)
                .and_then(|suffix| suffix.strip_prefix('/'))
                .is_some_and(|slug| !slug.is_empty() && slug.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_')));
    verified.then(|| url.to_owned())
}

fn load(backend: &Backend, key: &Key) -> Result<Arc<ReadThread>, Failure> {
    let source = &key.connection.source;
    let tracker = backend.trackers.in_tracker(&source.desk, &source.id).map_err(|_| Failure::Disconnected)?;
    let (ticket, comments) = tracker.ticket_with_comments(&key.ticket).map_err(Failure::from_error)?;
    if ticket.key != key.ticket {
        return Err(Failure::Missing);
    }
    let images = body::collect_images(std::iter::once(&ticket.description).chain(comments.iter().map(|comment| &comment.body))).into();
    Ok(Arc::new(ReadThread { ticket, comments: comments.into_iter().map(TicketComment::from).collect(), images }))
}

impl HjDesk {
    pub(in super::super) fn parent_view_open(&self) -> bool {
        self.detail.parent.active.as_ref().is_some_and(|active| self.ui.selected.as_ref() == Some(&active.child))
    }

    pub(super) fn leave_parent_for_selection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let open = self.detail.parent.is_open();
        self.detail.parent.selection_changed();
        if open {
            self.restore_child_images(window);
            if self.detail.pane_focus.contains_focused(window, cx) && self.ui.selected.is_some() {
                self.detail.focus.focus(window, cx);
            }
        }
    }

    fn restore_child_images(&mut self, window: &mut Window) {
        self.detail.images.clear(window);
        if let Some(Ok(Content::Ticket(child))) = &self.detail.content {
            self.sync_ticket_images(&child.images.clone(), window);
        }
    }

    fn open_parent(&mut self, child: &Selection, relation: &TicketParent, window: &mut Window, cx: &mut Context<Self>) {
        if self.parent_view_open() {
            return;
        }
        let Some((current, connection)) = self.verified_parent_relation(child) else { return };
        if current != relation {
            return;
        }
        let key = Key { connection: connection.clone(), ticket: relation.key.clone(), generation: self.detail.parent.generation };
        let browser_url = browser_url(&key.connection, &key.ticket, &relation.url);
        self.detail.images.clear(window);
        self.detail.parent.active = Some(Active { child: child.clone(), relation: relation.clone(), key, reading: Reading::Loading, browser_url });
        self.detail.parent.back_focus.focus(window, cx);
        self.fetch_parent(window, cx);
    }

    fn back_from_parent(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.parent_view_open() {
            self.detail.parent.leave();
            self.restore_child_images(window);
            self.detail.parent.open_focus.focus(window, cx);
            cx.notify();
        }
    }

    fn fetch_parent(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let pane = &mut self.detail.parent;
        let Some(active) = &mut pane.active else { return };
        let Some(session) = &self.session else {
            active.reading = Reading::Failed(Failure::Disconnected);
            cx.notify();
            return;
        };
        let key = active.key.clone();
        active.reading = Reading::Loading;
        let child = active.child.clone();
        if let Some(thread) = pane.cached(&key) {
            self.present_parent(&key, Ok(thread), window);
        } else if let Some(flight) = pane.flights.iter_mut().find(|flight| flight.key == key) {
            // Back does not restart an in-progress read. An explicit open can join it.
            flight.child = child;
            flight.navigation = pane.navigation;
        } else if pane.flights.len() >= DETAIL_FLIGHT_LIMIT {
            self.present_parent(&key, Err(Failure::Retry), window);
        } else {
            let backend = session.backend.clone();
            let network = backend.clone();
            let request = key.clone();
            let task_key = key.clone();
            let task = cx.spawn_in(window, async move |owner, cx| {
                let result = cx.background_spawn(async move { load(&backend, &request) }).await;
                let _ = owner.update_in(cx, |desk, window, cx| {
                    let pane = &mut desk.detail.parent;
                    let key = task_key;
                    let Some(index) = pane.flights.iter().position(|flight| flight.key == key) else { return };
                    let flight = pane.flights.swap_remove(index);
                    if flight.navigation != pane.navigation
                        || desk.ui.selected.as_ref() != Some(&flight.child)
                        || key.generation != pane.generation
                        || desk.session_revision != desk.backend_revision
                        || desk.session.as_ref().is_none_or(|session| !Arc::ptr_eq(&session.backend, &network))
                    {
                        return;
                    }
                    if let Ok(thread) = &result {
                        pane.remember(key.clone(), thread.clone());
                    }
                    desk.present_parent(&key, result, window);
                    cx.notify();
                });
            });
            pane.flights.push(Flight { key, child, navigation: pane.navigation, _task: task });
        }
        cx.notify();
    }

    fn present_parent(&mut self, key: &Key, result: Result<Arc<ReadThread>, Failure>, window: &mut Window) {
        let pane = &mut self.detail.parent;
        let Some(active) = pane.active.as_mut().filter(|active| &active.key == key) else { return };
        let Some(session) = &self.session else { return };
        match result {
            Ok(thread) => {
                active.browser_url = browser_url(&key.connection, &key.ticket, &thread.ticket.url).or_else(|| active.browser_url.take());
                pane.scroll.reset_with_uniform_height(1 + thread.comments.len(), px(64.));
                self.detail.images.sync(key.connection.clone(), thread.images.clone(), &session.backend, window);
                active.reading = Reading::Ready(thread);
            }
            Err(reason) => {
                pane.cache.retain(|(cached, _)| cached != key);
                self.detail.images.clear(window);
                pane.scroll.reset(0);
                active.reading = Reading::Failed(reason);
            }
        }
    }

    fn verified_parent_relation(&self, child: &Selection) -> Option<(&TicketParent, &model::TicketConnection)> {
        if self.ui.selected.as_ref() != Some(child) || self.detail.selection.as_ref() != Some(child) || self.session_revision != self.backend_revision {
            return None;
        }
        // Cached Detail and View rows can paint a child while its live read is
        // pending or has failed. Neither can authorize a read on this backend.
        let Some(Ok(Content::Ticket(view))) = &self.detail.content else { return None };
        let (connection, origin) = view.parent_origin.as_ref()?;
        let session = self.session.as_ref()?;
        let (key, explicit) = child.ticket_ref()?;
        if key != &view.ticket.key
            || explicit.is_some_and(|source| source != &connection.source)
            || !std::ptr::eq(origin.as_ptr(), Arc::as_ptr(&session.backend))
        {
            return None;
        }
        Some((view.ticket.parent.as_ref()?, connection))
    }

    pub(super) fn parent_relation(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let child = self.detail.selection.as_ref()?;
        let (parent, _) = self.verified_parent_relation(child)?;
        let (child, parent) = (child.clone(), parent.clone());
        let generation = self.detail.parent.generation;
        let label = if parent.title.is_empty() { format!("Open parent {}", parent.key) } else { format!("Open parent {}: {}", parent.key, parent.title) };
        let key = format!("Parent · {}", parent.key);
        Some(
            div()
                .flex_none()
                .child(
                    Button::new(OPEN)
                        .accessibility_id(OPEN)
                        .accessibility_label(label.clone())
                        .tooltip(label)
                        .track_focus(&self.detail.parent.open_focus)
                        .ghost()
                        .rounded_none()
                        .w_full()
                        .h(PANE_HEADER_H)
                        .border_b_1()
                        .border_color(cx.theme().border)
                        .px_3()
                        .child(
                            h_flex()
                                .w_full()
                                .min_w_0()
                                .gap_2()
                                .text_size(UI_FONT)
                                .child(div().max_w_full().truncate().font_semibold().child(key))
                                .child(div().flex_1().min_w_0().truncate().text_color(cx.theme().muted_foreground).child(parent.title.clone()))
                                .child(Icon::new(IconName::ChevronRight).size(px(14.)).flex_none()),
                        )
                        .on_click(cx.listener(move |desk, _, window, cx| {
                            if desk.detail.parent.generation == generation {
                                desk.open_parent(&child, &parent, window, cx);
                            }
                        })),
                )
                .into_any_element(),
        )
    }

    pub(super) fn render_parent(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let active = self.detail.parent.active.as_ref().filter(|active| self.ui.selected.as_ref() == Some(&active.child))?;
        let parent = &active.relation.key;
        let child = active.child.ticket_ref()?.0;
        let browser = Button::new(BROWSER)
            .accessibility_id(BROWSER)
            .accessibility_label(if active.browser_url.is_some() { "Open parent in browser" } else { "Open parent in browser: no verified web URL" })
            .tooltip(if active.browser_url.is_some() { "Open parent in browser" } else { "No verified parent web URL" })
            .small()
            .ghost()
            .size_6()
            .px_0()
            .icon(Icon::new(IconName::ExternalLink).size(px(14.)))
            .disabled(active.browser_url.is_none())
            .on_click(cx.listener(|desk, _, _, cx| {
                if !desk.demo
                    && desk.parent_view_open()
                    && let Some(url) = desk.detail.parent.active.as_ref().and_then(|active| active.browser_url.as_deref())
                {
                    cx.open_url(url);
                }
            }));
        let header = h_flex()
            .id("detail-header")
            .test_support()
            .h(PANE_HEADER_H)
            .flex_none()
            .px_3()
            .gap_1()
            .border_b_1()
            .border_color(cx.theme().border)
            .child(
                div()
                    .id("detail-title")
                    .test_support()
                    .role(Role::Label)
                    .aria_label(format!("Parent · {parent}"))
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .font_semibold()
                    .text_size(UI_FONT)
                    .child(format!("Parent · {parent}")),
            )
            .child(browser)
            .child(detail_close(cx));
        let back_label = format!("Back to {child}");
        let back = Button::new(BACK)
            .accessibility_id(BACK)
            .accessibility_label(back_label.clone())
            .tooltip(back_label.clone())
            .track_focus(&self.detail.parent.back_focus)
            .ghost()
            .rounded_none()
            .w_full()
            .h(PANE_HEADER_H)
            .border_b_1()
            .border_color(cx.theme().border)
            .px_3()
            .child(
                h_flex()
                    .w_full()
                    .min_w_0()
                    .gap_1()
                    .text_size(UI_FONT)
                    .child(Icon::new(IconName::ArrowLeft).size(px(14.)))
                    .child(div().min_w_0().truncate().child(back_label)),
            )
            .on_click(cx.listener(|desk, _, window, cx| desk.back_from_parent(window, cx)));
        let content = match &active.reading {
            Reading::Ready(view) => self.render_parent_thread(view, cx),
            Reading::Loading | Reading::Failed(_) => self.render_parent_status(active, cx),
        };
        Some(
            detail_surface(&self.detail.pane_focus)
                .child(header)
                .child(div().flex_none().child(back))
                .child(
                    v_flex()
                        .id("detail-ticket-parent-view")
                        .accessibility_id("detail-ticket-parent-view")
                        .test_support()
                        .role(Role::Group)
                        .aria_label(format!("Parent {parent}, read only"))
                        .flex_1()
                        .min_h_0()
                        .min_w_0()
                        .child(content),
                )
                .into_any_element(),
        )
    }

    fn render_parent_status(&self, active: &Active, cx: &Context<Self>) -> AnyElement {
        let key = &active.relation.key;
        let (label, loading, retry) = match active.reading {
            Reading::Loading => (format!("Loading {key}…"), true, false),
            Reading::Failed(Failure::Retry) => (format!("Couldn’t load {key}"), false, true),
            Reading::Failed(Failure::Denied) => (format!("No access to {key}"), false, false),
            Reading::Failed(Failure::Missing) => (format!("Couldn’t find {key}"), false, false),
            Reading::Failed(Failure::Disconnected) => (format!("Connect the Tracker to load {key}"), false, false),
            Reading::Ready(_) => unreachable!(),
        };
        let scroll_focus = &self.detail.focus;
        h_flex()
            .track_focus(scroll_focus)
            .tab_index(0)
            .p_3()
            .gap_2()
            .min_w_0()
            .flex_wrap()
            .when(loading, |row| row.child(Spinner::new().xsmall().color(cx.theme().muted_foreground)))
            .child(
                div()
                    .id(STATUS)
                    .accessibility_id(STATUS)
                    .test_support()
                    .role(Role::Label)
                    .aria_label(label.clone())
                    .text_size(UI_FONT)
                    .text_color(cx.theme().muted_foreground)
                    .child(label),
            )
            .when(retry, |row| {
                row.child(Button::new("detail-ticket-parent-retry").accessibility_id("detail-ticket-parent-retry").small().outline().label("Retry").on_click(
                    cx.listener(|desk, _, window, cx| {
                        desk.detail.parent.back_focus.focus(window, cx);
                        desk.fetch_parent(window, cx);
                    }),
                ))
            })
            .into_any_element()
    }

    fn render_parent_thread(&self, view: &Arc<ReadThread>, cx: &Context<Self>) -> AnyElement {
        let scroll = &self.detail.parent.scroll;
        let document = body::Document::new(cx.weak_entity(), &self.detail.images);
        let viewport = document.clone();
        let view = view.clone();
        let now = self.snapshot_time();
        let thread = list(scroll.clone(), move |ix, _, cx| {
            if ix == 0 {
                return parent_summary(&view.ticket, view.comments.is_empty(), &document, cx);
            }
            let comment = &view.comments[ix - 1];
            div()
                .w_full()
                .px_3()
                .pb_2()
                .child(
                    comment_row(format!("detail-ticket-parent-comment-{}", comment.id), false, cx)
                        .child(
                            h_flex()
                                .min_w_0()
                                .gap_2()
                                .text_size(ROW_META_FONT)
                                .child(
                                    reading_text("detail-comment-author", comment.author.clone()).font_semibold().min_w_0().truncate().text_ellipsis_middle(),
                                )
                                .when_some(comment.created_at, |header, at| {
                                    header.child(reading_text("detail-comment-time", model::ago(now, at)).text_color(cx.theme().muted_foreground))
                                }),
                        )
                        .child(document.draw("detail-comment-body", &comment.body, None, cx)),
                )
                .into_any_element()
        })
        .size_full();
        Self::comment_viewport(
            div().on_children_prepainted(move |_, window, cx| viewport.finish_viewport(window, cx)),
            "detail-ticket-parent-thread",
            scroll,
            &self.detail.focus.clone().tab_stop(true),
            cx,
        )
        .child(thread)
        .child(Scrollbar::vertical(scroll))
        .into_any_element()
    }
}

fn parent_summary(ticket: &Ticket, no_comments: bool, document: &body::Document, cx: &App) -> AnyElement {
    let muted = cx.theme().muted_foreground;
    let status = &ticket.status;
    let dot = match status.category {
        StatusCategory::Todo => muted,
        StatusCategory::InProgress => cx.theme().info,
        StatusCategory::Done => cx.theme().success,
    };
    v_flex()
        .w_full()
        .min_w_0()
        .p_3()
        .gap_4()
        .child(
            v_flex().gap_2().child(reading_text("detail-ticket-parent-title", ticket.title.clone()).text_size(UI_FONT).font_semibold()).child(
                h_flex()
                    .gap_2()
                    .flex_wrap()
                    .text_size(ROW_META_FONT)
                    .text_color(muted)
                    .when(!ticket.kind.is_empty(), |row| row.child(reading_text("detail-ticket-parent-kind", ticket.kind.clone())))
                    .child(
                        h_flex()
                            .gap_1()
                            .child(div().size_1p5().flex_none().rounded_full().bg(dot))
                            .child(reading_text("detail-ticket-parent-kind-status", status.name.clone()).text_color(cx.theme().foreground)),
                    )
                    .child(reading_text("detail-ticket-parent-read-only", "Read-only")),
            ),
        )
        .child(v_flex().gap_1().child(section_label("Description", cx)).child(document.draw(
            "detail-ticket-parent-description",
            &ticket.description,
            Some("No description"),
            cx,
        )))
        .child(
            v_flex().gap_1().child(section_label("Comments", cx)).when(no_comments, |section| {
                section.child(reading_text("detail-ticket-parent-no-comments", "No comments").text_size(UI_FONT).text_color(muted))
            }),
        )
        .into_any_element()
}
