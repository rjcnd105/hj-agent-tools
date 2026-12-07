use super::*;
use crate::tests::{open_demo, wait_for_first_snapshot};
use gpui_kit::{AnyWindowHandle, TestAppContext, test::TestWindowExt as _};
use hj_desk_core::{
    config::DeskTracker,
    fixture::{self, demo_keys},
    ticket::{Status, TicketProvider},
};
use std::sync::atomic::{AtomicBool, AtomicU16, AtomicUsize, Ordering::Relaxed};

fn frame<T>(cx: &mut TestAppContext, handle: AnyWindowHandle, act: impl FnOnce(&mut Window, &mut App) -> T) -> T {
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        act(window, cx)
    })
    .unwrap()
}

fn select(cx: &mut TestAppContext, handle: AnyWindowHandle, desk: &Entity<HjDesk>, key: &str) {
    select_from(cx, handle, desk, key, None);
}

fn select_from(cx: &mut TestAppContext, handle: AnyWindowHandle, desk: &Entity<HjDesk>, key: &str, tracker: Option<&str>) {
    let key = TicketKey::parse(key).unwrap();
    let selected =
        if let Some(id) = tracker { Selection::TicketRow { key, source: TrackerSource::new(crate::demo::SHOP, id) } } else { Selection::Ticket(key) };
    frame(cx, handle, |window, cx| {
        desk.update(cx, |desk, cx| {
            desk.ui.selected = Some(selected);
            desk.ensure_detail(window, cx);
        })
    });
    cx.run_until_parked();
}

#[gpui_kit::test]
fn parent_relation_replaces_the_visible_detail_only_when_activated(cx: &mut TestAppContext) {
    let (handle, desk) = open_demo(cx);
    wait_for_first_snapshot(cx, &desk);
    select(cx, handle, &desk, demo_keys::RESET_MAIL);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let header = window.find("detail-header").bounds();
        let relation = window.find("detail-ticket-parent-open");
        assert_eq!(relation.bounds().top(), header.bottom());
        assert_eq!(relation.bounds().size.height, px(32.));
        assert!(relation.label().unwrap().starts_with(&format!("Open parent {}: ", demo_keys::DOCUMENT_KEY)));
        assert!(window.try_find("detail-ticket-parent-view").is_none());
        window.click("detail-ticket-parent-open", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.find("detail-ticket-parent-view");
        window.find("detail-ticket-parent-thread");
        let header = window.find("detail-header").bounds();
        let browser = window.find(BROWSER).bounds();
        let close = window.find("detail-close").bounds();
        assert_eq!(header.size.height, px(32.));
        assert_eq!(browser.size, size(px(24.), px(24.)));
        assert_eq!(close.size, browser.size);
        assert_eq!(close.left() - browser.right(), px(4.));
        assert_eq!(header.right() - close.right(), px(12.));
        assert!(window.try_find("detail-comment-input").is_none());
        assert!(window.try_find("detail-actions").is_none());
        assert_eq!(desk.read(cx).ui.selected.as_ref().unwrap().ticket_ref().unwrap().0.as_str(), demo_keys::RESET_MAIL);
        window.click("detail-ticket-parent-back", cx);
        window.render_frame(cx);
        window.find("detail-ticket-parent-open");
        window.find("detail-comment-input");
        assert!(window.try_find("detail-ticket-parent-view").is_none());
    })
    .unwrap();
    select(cx, handle, &desk, demo_keys::DOCUMENT_KEY);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("detail-ticket-parent-open").is_none());
    })
    .unwrap();
}

struct Probe {
    data: fixture::Tickets,
    tracker: Tracker,
    response: AtomicU16,
    fail_child: AtomicBool,
    child_reads: AtomicUsize,
    reads: AtomicUsize,
    transitions: AtomicUsize,
    writes: AtomicUsize,
    images: AtomicUsize,
    long_thread: bool,
}

impl Probe {
    fn new(tracker: Tracker, long_thread: bool) -> Arc<Self> {
        Self::with_parent(tracker, long_thread, demo_keys::DOCUMENT_KEY)
    }

    fn with_parent(tracker: Tracker, long_thread: bool, parent: &str) -> Arc<Self> {
        Arc::new(Self {
            data: fixture::Tickets::demo().with_document().with_story_parent(demo_keys::RESET_MAIL, parent),
            tracker,
            response: AtomicU16::new(200),
            fail_child: AtomicBool::new(false),
            child_reads: AtomicUsize::new(0),
            reads: AtomicUsize::new(0),
            transitions: AtomicUsize::new(0),
            writes: AtomicUsize::new(0),
            images: AtomicUsize::new(0),
            long_thread,
        })
    }
}

impl TicketProvider for Probe {
    fn id(&self) -> &str {
        "fixture"
    }
    fn search(&self, query: &str) -> anyhow::Result<Vec<Ticket>> {
        self.data.search(query)
    }
    fn ticket(&self, key: &TicketKey) -> anyhow::Result<Ticket> {
        let mut ticket = self.data.ticket(key)?;
        ticket.url = self.tracker.ticket_url(key).unwrap();
        if let Some(parent) = &mut ticket.parent {
            parent.url = self.tracker.ticket_url(&parent.key).unwrap();
        }
        if key.as_str() == demo_keys::DOCUMENT_KEY {
            ticket.title = format!("Read from {}", self.tracker.name());
        }
        Ok(ticket)
    }
    fn comments(&self, key: &TicketKey) -> anyhow::Result<Vec<Comment>> {
        if self.long_thread && key.as_str() == demo_keys::RESET_MAIL {
            return Ok((0..48).map(fixture_comment).collect());
        }
        if key.as_str() == demo_keys::DOCUMENT_KEY {
            return Ok(if self.long_thread { (0..48).map(fixture_comment).collect() } else { Vec::new() });
        }
        self.data.comments(key)
    }
    fn ticket_with_comments(&self, key: &TicketKey) -> anyhow::Result<(Ticket, Vec<Comment>)> {
        if key.as_str() == demo_keys::RESET_MAIL {
            self.child_reads.fetch_add(1, Relaxed);
            anyhow::ensure!(!self.fail_child.load(Relaxed), "child refresh unavailable");
        }
        if key.as_str() == demo_keys::DOCUMENT_KEY {
            self.reads.fetch_add(1, Relaxed);
            let status = self.response.load(Relaxed);
            if status == 0 {
                anyhow::bail!("fixture network unavailable");
            }
            hj_desk_providers::http::parse_response("fixture", status, "{}")?;
        }
        Ok((self.ticket(key)?, self.comments(key)?))
    }
    fn attachment(&self, file: &Attachment) -> anyhow::Result<Vec<u8>> {
        self.images.fetch_add(1, Relaxed);
        self.data.attachment(file)
    }
    fn add_comment(&self, _: &TicketKey, _: &str) -> anyhow::Result<()> {
        self.writes.fetch_add(1, Relaxed);
        Ok(())
    }
    fn transitions(&self, key: &TicketKey) -> anyhow::Result<Vec<Transition>> {
        if key.as_str() == demo_keys::DOCUMENT_KEY {
            self.transitions.fetch_add(1, Relaxed);
            anyhow::bail!("Parent transitions must not determine read access");
        }
        self.data.transitions(key)
    }
    fn transition(&self, _: &TicketKey, _: &str) -> anyhow::Result<()> {
        self.writes.fetch_add(1, Relaxed);
        Ok(())
    }
    fn assign_to_me(&self, _: &TicketKey) -> anyhow::Result<()> {
        self.writes.fetch_add(1, Relaxed);
        Ok(())
    }
    fn statuses(&self, project: &str) -> anyhow::Result<Vec<Status>> {
        self.data.statuses(project)
    }
}

fn fixture_comment(index: usize) -> Comment {
    Comment {
        id: index.to_string(),
        author: "QA".into(),
        author_id: None,
        created: "2026-12-01T15:20:00.000+0900".into(),
        body: format!("Fixture comment {index}").into(),
    }
}

fn open_probe(cx: &mut TestAppContext, long_thread: bool) -> (AnyWindowHandle, Entity<HjDesk>, Arc<Probe>, Arc<Probe>) {
    let (mut config, mut backend) = crate::demo::build().unwrap();
    let shop = config.desks.iter_mut().find(|desk| desk.name == crate::demo::SHOP).unwrap();
    let jira = Probe::new(shop.tracker("jira").unwrap().clone(), long_thread);
    let linear = Probe::new(Tracker::Linear { workspace: "another-account".into() }, long_thread);
    shop.trackers.push(DeskTracker::new("linear", linear.tracker.clone()));
    let reconnect = backend.reconnect.clone();
    let (a, b) = (jira.clone(), linear.clone());
    backend.reconnect = Arc::new(move |config| {
        let mut backend = reconnect(config);
        backend.trackers.connect_tracker(crate::demo::SHOP, "jira", Ok(a.clone()));
        backend.trackers.connect_tracker(crate::demo::SHOP, "linear", Ok(b.clone()));
        backend
    });
    let (window, desk) = super::super::super::cache_tests::open_with(cx, config, backend, Duration::ZERO);
    wait_for_first_snapshot(cx, &desk);
    (window, desk, jira, linear)
}

#[gpui_kit::test]
fn parent_reads_lazily_deduplicates_and_isolates_tracker_connections(cx: &mut TestAppContext) {
    let (handle, desk, jira, linear) = open_probe(cx, false);
    cx.run_until_parked();
    frame(cx, handle, |window, cx| {
        let key = TicketKey::parse(demo_keys::RESET_MAIL).unwrap();
        desk.update(cx, |desk, cx| {
            assert!(desk.tickets.all().iter().any(|row| row.key == key && row.parent.is_some()));
            desk.ui.selected = Some(Selection::Ticket(key));
            desk.ensure_detail(window, cx);
        });
        window.render_frame(cx);
        assert!(window.try_find(OPEN).is_none(), "a View result is not a verified child Detail");
    });
    cx.run_until_parked();
    assert_eq!((jira.reads.load(Relaxed), jira.images.load(Relaxed), linear.reads.load(Relaxed)), (0, 0, 0));
    frame(cx, handle, |window, cx| {
        window.click(OPEN, cx);
        window.render_frame(cx);
        assert_eq!(window.find(STATUS).label(), Some("Loading ABC-1…"));
        assert_eq!(window.find(BROWSER).label(), Some("Open parent in browser"));
        window.click(BACK, cx);
        window.render_frame(cx);
        window.click(OPEN, cx);
        assert_eq!(desk.read(cx).detail.parent.flights.len(), 1);
    });
    cx.run_until_parked();
    frame(cx, handle, |window, cx| {
        assert_eq!(window.find("detail-ticket-parent-title").label(), Some("Read from Jira"));
        assert_eq!(window.find("detail-ticket-parent-no-comments").label(), Some("No comments"));
        assert!(window.try_find(STATUS).is_none());
        let detail = &desk.read(cx).detail;
        assert_eq!(detail.parent.cache.len(), 1);
        assert!(detail.cache.iter().all(|(selection, _, _)| selection.ticket_ref().is_none_or(|(key, _)| key.as_str() != demo_keys::DOCUMENT_KEY)));
        window.click(BACK, cx);
        window.render_frame(cx);
        window.click(OPEN, cx);
    });
    cx.run_until_parked();
    assert_eq!((jira.reads.load(Relaxed), jira.transitions.load(Relaxed)), (1, 0));
    select_from(cx, handle, &desk, demo_keys::RESET_MAIL, Some("linear"));
    frame(cx, handle, |window, cx| window.click(OPEN, cx));
    cx.run_until_parked();
    frame(cx, handle, |window, cx| {
        assert_eq!(window.find("detail-ticket-parent-title").label(), Some("Read from Linear"));
        let active = desk.read(cx).detail.parent.active.as_ref().unwrap();
        assert_eq!(active.browser_url.as_deref(), Some("https://linear.app/another-account/issue/ABC-1"));
    });
    assert_eq!((jira.reads.load(Relaxed), linear.reads.load(Relaxed), linear.transitions.load(Relaxed)), (1, 1, 0));
}

#[gpui_kit::test]
fn parent_back_preserves_draft_and_scroll_and_restores_keyboard_focus(cx: &mut TestAppContext) {
    let (handle, desk, jira, _) = open_probe(cx, true);
    select(cx, handle, &desk, demo_keys::RESET_MAIL);
    let (anchor, input, attachment) = frame(cx, handle, |window, cx| {
        let (input, attachment) = desk.update(cx, |desk, cx| {
            let input = desk.detail.comment.clone().unwrap();
            input.update(cx, |input, cx| {
                input.replace_range_with_token(0..0, InlineToken::new("qa-1", "@QA"), window, cx).unwrap();
                input.insert(" Please check", window, cx);
            });
            let attachment = QueuedCommentFile {
                path: PathBuf::from("capture.png"),
                file: Attachment { id: None, name: "capture.png".into(), mime: "image/png".into(), size: Some(123), browser_url: None },
            };
            desk.detail.comment_draft.attachments.push(attachment.clone());
            desk.detail.thread_scroll.scroll_to(ListOffset { item_ix: 16, offset_in_item: px(12.) });
            desk.detail.parent.open_focus.focus(window, cx);
            cx.notify();
            (input, attachment)
        });
        window.render_frame(cx);
        let anchor = desk.read(cx).detail.thread_scroll.logical_scroll_top();
        assert_eq!(anchor.item_ix, 16);
        window.press("enter", cx);
        (anchor, input, attachment)
    });
    cx.run_until_parked();
    frame(cx, handle, |window, cx| {
        let back = desk.read(cx).detail.parent.back_focus.clone();
        assert!(back.is_focused(window));
        window.press("shift-tab", cx);
        assert!(!back.is_focused(window));
        window.press("tab", cx);
        assert!(back.is_focused(window));
        window.press("cmd-k", cx);
        assert!(window.try_find("desk-palette").is_none());
        window.press("tab", cx);
        assert!(desk.read(cx).detail.focus.is_focused(window));
        window.press("end", cx);
        window.render_frame(cx);
        assert!(window.try_find("detail-ticket-parent-comment-47").is_some_and(|row| row.visible()));
        assert!(window.find(BACK).visible() && window.find(BROWSER).visible() && window.find("detail-close").visible());
        assert!(window.try_find("detail-comment-input").is_none());
        assert!(window.try_find("detail-ticket-status-chip").is_none());
        window.press("home", cx);
        window.render_frame(cx);
        assert!(window.find("detail-ticket-parent-title").visible());
        back.focus(window, cx);
        window.press("space", cx);
        window.render_frame(cx);
        let detail = &desk.read(cx).detail;
        assert!(detail.parent.open_focus.is_focused(window));
        let restored = detail.thread_scroll.logical_scroll_top();
        assert_eq!((restored.item_ix, restored.offset_in_item), (anchor.item_ix, anchor.offset_in_item));
        assert_eq!(detail.comment.as_ref(), Some(&input));
        assert_eq!(input.read(cx).value(), "@QA Please check");
        assert_eq!(input.read(cx).tokens()[0].token().id().as_str(), "qa-1");
        assert!(detail.comment_draft.attachments == [attachment]);
    });
    assert_eq!((jira.transitions.load(Relaxed), jira.writes.load(Relaxed)), (0, 0));
}

#[gpui_kit::test]
fn parent_network_errors_retry_but_403_and_404_remove_the_reading_surface(cx: &mut TestAppContext) {
    let (handle, desk, jira, _) = open_probe(cx, false);
    select(cx, handle, &desk, demo_keys::RESET_MAIL);
    jira.response.store(0, Relaxed);
    frame(cx, handle, |window, cx| window.click(OPEN, cx));
    cx.run_until_parked();
    jira.response.store(200, Relaxed);
    frame(cx, handle, |window, cx| {
        assert_eq!(window.find(STATUS).label(), Some("Couldn’t load ABC-1"));
        window.click("detail-ticket-parent-retry", cx);
    });
    cx.run_until_parked();
    frame(cx, handle, |window, _| assert!(window.find("detail-ticket-parent-title").visible()));
    for (status, label) in [(403, "No access to ABC-1"), (404, "Couldn’t find ABC-1")] {
        jira.response.store(status, Relaxed);
        frame(cx, handle, |window, cx| {
            desk.update(cx, |desk, cx| {
                desk.detail.invalidate_parent_source(window, cx);
                cx.notify();
            });
            window.render_frame(cx);
            window.click(OPEN, cx);
        });
        cx.run_until_parked();
        frame(cx, handle, |window, cx| {
            assert_eq!(window.find(STATUS).label(), Some(label));
            assert!(window.try_find("detail-ticket-parent-retry").is_none());
            assert!(window.try_find("detail-ticket-parent-thread").is_none());
            assert!(desk.read(cx).detail.parent.cache.is_empty());
            assert_eq!(desk.read(cx).detail.images.targets().count(), 0);
        });
    }
    assert_eq!(jira.reads.load(Relaxed), 4);
}

#[gpui_kit::test]
fn parent_late_reads_do_not_publish_after_selection_close_or_connection_change(cx: &mut TestAppContext) {
    let (handle, desk, _, _) = open_probe(cx, false);
    for leave in ["different-ticket", "close", "connection"] {
        select(cx, handle, &desk, demo_keys::RESET_MAIL);
        frame(cx, handle, |window, cx| {
            window.click(OPEN, cx);
            window.render_frame(cx);
            assert_eq!(window.find(STATUS).label(), Some("Loading ABC-1…"));
            match leave {
                "different-ticket" => desk.update(cx, |desk, cx| {
                    desk.ui.selected = Some(Selection::Ticket(TicketKey::parse(demo_keys::LOGIN).unwrap()));
                    desk.ensure_detail(window, cx);
                }),
                "close" => window.click("detail-close", cx),
                _ => desk.update(cx, |desk, cx| {
                    desk.invalidate_backend_settings(window, cx);
                    cx.notify();
                }),
            }
        });
        cx.run_until_parked();
        frame(cx, handle, |window, cx| {
            let pane = &desk.read(cx).detail.parent;
            assert!(pane.active.is_none() && pane.cache.is_empty() && pane.flights.is_empty());
            assert!(!pane.back_focus.is_focused(window));
            assert!(window.try_find("detail-ticket-parent-view").is_none());
            assert_eq!(desk.read(cx).ui.selected.is_none(), leave == "close");
        });
    }
}

#[gpui_kit::test]
fn parent_relation_waits_for_the_child_from_a_replacement_account_with_the_same_tracker_id(cx: &mut TestAppContext) {
    let (config, mut backend) = crate::demo::build().unwrap();
    let old = config.desk(crate::demo::SHOP).unwrap().tracker("jira").unwrap().clone();
    let old = Probe::new(old, false);
    let next = Probe::with_parent(Tracker::jira(old.tracker.site(), "replacement@example.test"), false, demo_keys::LOGIN);
    next.fail_child.store(true, Relaxed);
    let mut replacement = config.clone();
    let shop = replacement.desks.iter_mut().find(|desk| desk.name == crate::demo::SHOP).unwrap();
    shop.trackers.iter_mut().find(|entry| entry.id == "jira").unwrap().tracker = next.tracker.clone();
    let reconnect = backend.reconnect.clone();
    let reconnect_b = reconnect.clone();
    let account_b = next.clone();
    backend.reconnect = Arc::new(move |config| {
        let mut backend = reconnect(config);
        backend.trackers.connect_tracker(crate::demo::SHOP, "jira", Ok(old.clone()));
        let (reconnect_b, account_b) = (reconnect_b.clone(), account_b.clone());
        backend.reconnect = Arc::new(move |config| {
            let mut backend = reconnect_b(config);
            backend.trackers.connect_tracker(crate::demo::SHOP, "jira", Ok(account_b.clone()));
            backend
        });
        backend
    });
    let (handle, desk) = super::super::super::cache_tests::open_with(cx, config, backend, Duration::ZERO);
    wait_for_first_snapshot(cx, &desk);
    select(cx, handle, &desk, demo_keys::RESET_MAIL);
    frame(cx, handle, |window, cx| {
        assert!(window.find(OPEN).label().unwrap().starts_with(&format!("Open parent {}: ", demo_keys::DOCUMENT_KEY)));
        desk.update(cx, |desk, cx| desk.config_changed(Ok(Arc::new(replacement)), window, cx));
    });
    cx.run_until_parked();
    frame(cx, handle, |window, cx| {
        let state = desk.read(cx);
        assert_eq!(state.desk().unwrap().tracker("jira"), Some(&next.tracker));
        assert!(next.child_reads.load(Relaxed) > 0, "account B's child refresh must reach its provider");
        let Some(Ok(Content::Ticket(child))) = &state.detail.content else { panic!("failed child refresh must keep previous detail") };
        assert_eq!(child.ticket.parent.as_ref().unwrap().key.as_str(), demo_keys::DOCUMENT_KEY);
        assert!(window.try_find(OPEN).is_none(), "old account's retained child offered a parent read on the replacement account");
        assert_eq!(next.reads.load(Relaxed), 0);
        next.fail_child.store(false, Relaxed);
        desk.update(cx, |desk, cx| desk.reload_detail(window, cx));
    });
    cx.run_until_parked();
    frame(cx, handle, |window, cx| {
        assert!(window.find(OPEN).label().unwrap().starts_with(&format!("Open parent {}: ", demo_keys::LOGIN)));
        window.click(OPEN, cx);
    });
    cx.run_until_parked();
    frame(cx, handle, |window, cx| {
        window.find("detail-ticket-parent-thread");
        assert_eq!(desk.read(cx).detail.parent.active.as_ref().unwrap().relation.key.as_str(), demo_keys::LOGIN);
        assert_eq!(next.reads.load(Relaxed), 0, "the replacement connection must never read the previous parent");
    });
}

#[test]
fn parent_browser_url_requires_the_same_tracker_and_ticket() {
    let key = TicketKey::parse("PARENT-42").unwrap();
    for (tracker, good, foreign, wrong_key) in [
        (
            Tracker::jira("one.atlassian.net", "fixture@example.test"),
            "https://one.atlassian.net/browse/PARENT-42",
            "https://two.atlassian.net/browse/PARENT-42",
            "https://one.atlassian.net/browse/PARENT-420",
        ),
        (
            Tracker::Linear { workspace: "one".into() },
            "https://linear.app/one/issue/PARENT-42/reset-mail",
            "https://linear.app/two/issue/PARENT-42",
            "https://linear.app/one/issue/PARENT-420/reset-mail",
        ),
    ] {
        let connection = model::TicketConnection { source: TrackerSource::new("Desk", "fixture"), tracker };
        assert_eq!(browser_url(&connection, &key, good).as_deref(), Some(good));
        for url in ["", "javascript:alert(1)", "https://linear.app@foreign.test/one/issue/PARENT-42", foreign, wrong_key] {
            assert!(browser_url(&connection, &key, url).is_none());
        }
    }
}
