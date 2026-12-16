use super::*;
use crate::{
    demo::{MAIL, PAGING, SHOP},
    tests::{open_demo, wait_for_first_snapshot},
};
use gpui_kit::{
    AnyWindowHandle, TestAppContext,
    test::{TestEventExt as _, TestWindowExt as _},
};
use hj_desk_core::ticket::TicketKey;

fn open(cx: &mut TestAppContext) -> (AnyWindowHandle, Entity<HjDesk>) {
    let (handle, desk) = open_demo(cx);
    wait_for_first_snapshot(cx, &desk);
    (handle, desk)
}

fn ticket(key: &str) -> Selection {
    Selection::Ticket(TicketKey::parse(key).unwrap())
}

fn mail() -> Selection {
    Selection::InRepo { repo: "shop".into(), kind: SelectionKind::Local, name: MAIL.into() }
}

fn select(cx: &mut TestAppContext, handle: AnyWindowHandle, desk: &Entity<HjDesk>, selection: Selection) {
    cx.update_window(handle, |_, window, cx| {
        desk.update(cx, |this, cx| {
            this.ui.selected = Some(selection);
            this.reload_detail(window, cx);
        });
    })
    .unwrap();
    cx.run_until_parked();
}

#[test]
fn jira_summary_reuses_live_detail_author_ids() {
    use crate::model::feed::{FeedRefresh, FeedRequest, load_feed};
    use hj_desk_core::{feed::FeedTarget, ticket::TrackerSource};
    use hj_desk_providers::{
        http::{Http, Request},
        jira::Jira,
    };
    use serde_json::{Value, json};

    struct Viewer;
    impl Http for Viewer {
        fn send(&self, request: &Request) -> anyhow::Result<Value> {
            if request.url.ends_with("/search/jql") {
                return Ok(json!({"issues":[]}));
            }
            assert!(request.url.ends_with("/myself"), "unexpected Jira request: {}", request.url);
            Ok(json!({"accountId":"viewer"}))
        }
    }

    let (mut config, mut backend) = crate::demo::build().unwrap();
    config.summary.include_assigned_tickets = true;
    let source = TrackerSource::new(SHOP, "jira");
    let connection = model::TicketConnection::from_source(&config, source.clone()).unwrap();
    backend.trackers.connect_tracker(
        SHOP,
        "jira",
        Ok(Arc::new(Jira::new(Arc::new(Viewer), "https://example.atlassian.net", "demo@example.test", "demo", None))),
    );
    let now = 1_800_000_000;
    let ticket = Ticket { updated: time::iso_utc(now), comment_count: 2, ..hj_desk_core::fixture::ticket("ABC-136", "Ticket with thread", "할 일", None) };
    let comments = [("mine", "viewer"), ("other", "someone-else")].map(|(id, author)| Comment {
        id: id.into(),
        author: "Same name".into(),
        author_id: Some(author.into()),
        created: time::iso_utc(now),
        body: id.into(),
    });
    let mut snapshot = Snapshot::default();
    // The production Detail load installs a TicketView and saves its as_detail() output.
    let view = TicketView::new(TicketDetail { ticket: ticket.clone(), transitions: Vec::new(), comments: comments.to_vec() }, &snapshot);
    assert!(snapshot.remember_ticket_detail(connection.clone(), view.as_detail()));
    let tickets = std::collections::BTreeMap::from([(source, vec![ticket.clone()])]);
    let feed = load_feed(
        &config,
        &backend,
        FeedRequest { active_desk: SHOP, tickets: &tickets, snapshot: &snapshot, previous: &FeedRefresh::default(), only: None, now },
    );
    let ids = feed
        .items
        .iter()
        .filter_map(|item| match &item.target {
            FeedTarget::Ticket { comment_id: Some(id), .. } => Some(id.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(ids, ["other"]);
    assert_eq!(snapshot.ticket_detail(&ticket.key, &connection).unwrap().comments, comments);
}

#[gpui_kit::test]
fn detail_uses_the_tickets_own_workflow_even_from_another_desk(cx: &mut TestAppContext) {
    let (handle, desk) = open(cx);
    // A branch visible in Shop can mention a PAY ticket.
    cx.update_window(handle, |_, window, cx| {
        desk.update(cx, |desk, cx| {
            let snapshot = Arc::make_mut(&mut desk.snapshot);
            let branch = snapshot.items.iter_mut().find(|item| item.repo == "shop" && item.branch == MAIL).unwrap();
            branch.tickets.push(TicketKey::parse("PAY-22").unwrap());
            desk.rebuild(window, cx);
        });
        window.click(format!("work-item-shop-{MAIL}"), cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| window.click("detail-linked-ticket-PAY-22", cx)).unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("detail-title").label(), Some("PAY-22"));
        window.click("detail-actions", cx);
        let status = window.within("popup-menu").find_by_label("Status").bounds().center();
        window.pointer_move(status, None, cx);
        let menu = window.within("submenu");
        for label in ["Move to 할 일", "Move to QA", "Move to 완료"] {
            menu.find_by_label(label);
        }
        for label in ["Move to 진행 중", "Move to 리뷰 중", "Move to dev 반영"] {
            assert!(menu.try_find_by_label(label).is_none());
        }
        window.press("escape", cx);
    })
    .unwrap();
    cx.read(|cx| {
        let desk = desk.read(cx);
        assert_eq!(desk.desk().unwrap().name, SHOP);
        let target = desk.ticket_target().expect("PAY ticket loads while Shop is active");
        // Narrow the cached PAY workflow without changing the fixture's issue
        // transitions. This catches dropping the snapshot workflow check.
        let Target::Ticket { ticket, transitions } = target else { unreachable!() };
        let mut snapshot = (*desk.snapshot).clone();
        snapshot.statuses.get_mut("PAY").unwrap().retain(|status| status.name == "QA");
        let detail = TicketView::new(TicketDetail { ticket, transitions, comments: Vec::new() }, &snapshot);
        assert_eq!(detail.transitions.iter().map(|t| t.to.name.as_str()).collect::<Vec<_>>(), ["QA"]);
    });
    select(cx, handle, &desk, ticket("OTHER-1"));
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("detail-problem").label(), Some("No desk lists project OTHER: add it to a desk in Settings"));
        assert!(window.try_find("detail-actions").is_none());
    })
    .unwrap();
}

#[gpui_kit::test]
fn ticket_status_chip_opens_available_transitions_and_changes_status(cx: &mut TestAppContext) {
    let (handle, desk) = super::super::tickets::open_work_start_fixture(cx);
    select(cx, handle, &desk, ticket("ABC-1"));
    let (current, transitions) = cx.read(|cx| {
        let Target::Ticket { ticket, transitions } = desk.read(cx).ticket_target().unwrap() else { unreachable!() };
        (ticket.status.name, transitions)
    });
    let destination = transitions.iter().find(|transition| transition.to.name == "완료").unwrap();
    let frame = |cx: &mut TestAppContext, run: &mut dyn FnMut(&mut Window, &mut App)| {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            run(window, cx);
        })
        .unwrap();
    };
    frame(cx, &mut |window, cx| {
        let chip = window.find("detail-ticket-status-chip");
        assert_eq!(window.find("detail-ticket-status").label(), Some(current.as_str()));
        window.click("detail-ticket-status-chip", cx);
        assert!(window.try_find("popup-menu").is_some(), "clicking a changeable status must open the menu");
        assert_eq!(chip.role(), Some(Role::Button));
        assert_eq!(chip.label(), Some(format!("Status: {current}, change status").as_str()));
        assert!(window.find("popup-menu").bounds().top() >= chip.bounds().bottom());
        let menu = window.within("popup-menu");
        let active = menu.find_by_label(&current);
        assert_eq!(active.checked(), Some(true));
        assert_eq!(active.disabled(), Some(true));
        assert_eq!(menu.find_all_by_role(Role::MenuItem).len(), transitions.len() + 1);
        for transition in &transitions {
            assert_ne!(menu.find_by_label(&transition.to.name).disabled(), Some(true));
        }
        window.press("escape", cx);
    });
    // PopupMenu emits DismissEvent; DropdownMenu clears its menu after this App update.
    frame(cx, &mut |window, cx| {
        assert!(window.try_find("popup-menu").is_none());
        assert!(desk.read(cx).menus.last_request.is_none());
        assert!(desk.read(cx).detail.ticket_status_focus.is_focused(window));
        window.press("space", cx);
        assert!(window.try_find("popup-menu").is_some());
        window.press("escape", cx);
    });
    frame(cx, &mut |window, cx| {
        assert!(desk.read(cx).detail.ticket_status_focus.is_focused(window));
        window.press("enter", cx);
        let mut menu = window.within("popup-menu");
        let item = menu.find_by_label(&destination.to.name).path().last().unwrap().clone();
        menu.click(item, cx);
        assert_eq!(desk.read(cx).menus.last_request.as_ref().unwrap().id, format!("ticket.transition:{}", destination.id));
    });
    cx.run_until_parked();
    frame(cx, &mut |window, _| {
        assert_eq!(window.find("detail-ticket-status").label(), Some(destination.to.name.as_str()));
        assert!(window.try_find("popup-menu").is_none());
    });
}

#[gpui_kit::test]
fn ticket_status_chip_is_static_when_workflow_offers_no_transition(cx: &mut TestAppContext) {
    let (handle, desk) = open(cx);
    desk.update(cx, |desk, _| {
        Arc::make_mut(&mut desk.snapshot).statuses.insert("ABC".into(), Vec::new());
    });
    select(cx, handle, &desk, ticket("ABC-136"));
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("detail-ticket-status").label(), Some("진행 중"));
        assert_ne!(window.find("detail-ticket-status-chip").role(), Some(Role::Button));
        window.click("detail-ticket-status-chip", cx);
        assert!(window.try_find("popup-menu").is_none());
        assert!(!desk.read(cx).detail.ticket_status_focus.is_focused(window));
    })
    .unwrap();
}

fn assert_static_ticket_status(window: &mut Window, desk: &Entity<HjDesk>, status: &str, cx: &mut App) {
    assert_eq!(window.find("detail-ticket-status").label(), Some(status));
    window.click("detail-ticket-status-chip", cx);
    assert!(window.try_find("popup-menu").is_none(), "a Tracker that cannot accept writes must not expose transition choices");
    assert_ne!(window.find("detail-ticket-status-chip").role(), Some(Role::Button));
    assert!(desk.read(cx).menus.last_request.is_none());
}

#[gpui_kit::test]
fn ticket_status_chip_is_static_until_the_saved_tickets_tracker_connects(cx: &mut TestAppContext) {
    use std::time::Duration;

    let (config, backend) = crate::demo::build().unwrap();
    let key = TicketKey::parse("ABC-136").unwrap();
    let source = TrackerSource::new(SHOP, "jira");
    let mut detail = model::load_ticket_detail(&backend, &key, Some(&source)).unwrap();
    detail.ticket.source = None;
    detail.ticket.description = "Saved status with a nonempty workflow".into();
    let mut snapshot = model::load(&config, &backend, model::Prs::Fetch);
    let connection = model::TicketConnection::from_source(&config, source.clone()).unwrap();
    assert!(snapshot.remember_ticket_detail(connection, detail));
    model::save_cache(&backend.state_dir, &config, config.desk(SHOP).unwrap(), &snapshot, None).unwrap();
    let delay = Duration::from_secs(10);
    let (handle, desk) = super::super::cache_tests::open_with(cx, config, backend, delay);
    cx.run_until_parked();
    select(cx, handle, &desk, Selection::TicketRow { key, source });
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let this = desk.read(cx);
        assert!(this.session.is_none());
        assert!(matches!(this.ticket_target(), Some(Target::Ticket { transitions, .. }) if !transitions.is_empty()));
        window.within("detail-ticket-description").find_by_label("Saved status with a nonempty workflow");
        assert_static_ticket_status(window, &desk, "진행 중", cx);
    })
    .unwrap();

    cx.executor().advance_clock(delay);
    wait_for_first_snapshot(cx, &desk);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("detail-ticket-status-chip").role(), Some(Role::Button));
        window.click("detail-ticket-status-chip", cx);
        window.within("popup-menu").find_by_label("완료");
        assert!(desk.read(cx).menus.last_request.is_none());
    })
    .unwrap();
}

#[gpui_kit::test]
fn ticket_status_chip_is_static_for_a_read_only_source_with_transitions(cx: &mut TestAppContext) {
    use hj_desk_core::{
        fixture,
        ticket::{ReadOnlyTicketProvider, TicketProvider},
    };

    let (config, mut backend) = crate::demo::build().unwrap();
    let archived = fixture::ticket("ABC-136", "Archived ticket from a separate Tracker", "할 일", None);
    let key = archived.key.clone();
    let archive = Arc::new(fixture::Tickets::new(vec![archived]));
    let provider = Arc::new(ReadOnlyTicketProvider::new(archive.clone(), "Shop/archive"));
    let reconnect = backend.reconnect.clone();
    backend.reconnect = Arc::new(move |config| {
        let mut backend = reconnect(config);
        backend.trackers.connect_tracker(SHOP, "archive", Ok(provider.clone()));
        backend
    });
    let (handle, desk) = super::super::cache_tests::open_with(cx, config, backend, std::time::Duration::ZERO);
    wait_for_first_snapshot(cx, &desk);
    let source = TrackerSource::new(SHOP, "archive");
    select(cx, handle, &desk, Selection::TicketRow { key: key.clone(), source: source.clone() });
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let this = desk.read(cx);
        let trackers = &this.session.as_ref().unwrap().backend.trackers;
        assert!(!trackers.for_ticket(&key, None).unwrap().is_read_only(), "default project route is writable");
        let Some(Target::Ticket { ticket, transitions }) = this.ticket_target() else { panic!("archive ticket loaded") };
        assert_eq!(ticket.source, Some(source));
        assert!(!transitions.is_empty(), "the read-only provider forwards available transitions");
        assert_static_ticket_status(window, &desk, "할 일", cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert_eq!(archive.ticket(&key).unwrap().status.name, "할 일");
}

#[gpui_kit::test]
fn ticket_actions_open_with_the_accessibility_press_events(cx: &mut TestAppContext) {
    use gpui_kit::{Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, PlatformInput};

    let (handle, desk) = open(cx);
    select(cx, handle, &desk, ticket("ABC-136"));
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let position = window.within("detail-pane").find_by_label("Actions").bounds().center();
        // Match GPUI's AccessKit Click fallback without moving the pointer first.
        window.dispatch_event(
            PlatformInput::MouseDown(MouseDownEvent {
                button: MouseButton::Left,
                position,
                modifiers: Modifiers::default(),
                click_count: 1,
                first_mouse: false,
            }),
            cx,
        );
        window
            .dispatch_event(PlatformInput::MouseUp(MouseUpEvent { button: MouseButton::Left, position, modifiers: Modifiers::default(), click_count: 1 }), cx);
        window.render_frame(cx);
        let menu = window.within("popup-menu");
        for label in ["Status", "Assign to me", "Add comment…", "Copy key"] {
            menu.find_by_label(label);
        }
    })
    .unwrap();
}

#[gpui_kit::test]
fn ticket_menu_plain_and_submenu_rows_have_equal_heights(cx: &mut TestAppContext) {
    let (handle, desk) = open(cx);
    select(cx, handle, &desk, ticket("ABC-136"));
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.click("detail-actions", cx);
        let menu = window.within("popup-menu");
        let submenu = menu.find_by_label("Status").bounds();
        let plain = menu.find_by_label("Assign to me").bounds();
        assert_eq!(submenu.size.height, plain.size.height);
    })
    .unwrap();
}

#[gpui_kit::test]
fn ticket_reading_text_is_accessible_in_display_order(cx: &mut TestAppContext) {
    let (handle, desk) = open(cx);
    select(cx, handle, &desk, ticket("ABC-136"));
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let open = window.within("detail-pane").find_by_label("Open in browser");
        assert_eq!(open.role(), Some(Role::Button));
        let description = window.within("detail-ticket-description");
        let paragraphs = description.find_all_by_role(Role::Label);
        assert_eq!(paragraphs.len(), 2);
        let first = &paragraphs[0];
        let second = &paragraphs[1];
        assert_eq!(first.label(), Some("The reset mail takes its link host from the staging settings."));
        assert_eq!(second.label(), Some("It should use the host of the environment that sends it."));
        assert_eq!(second.bounds().top() - first.bounds().bottom(), px(8.));
        let comment = window.within("detail-comment-1");
        assert_eq!(comment.find("detail-comment-body").label(), Some("Seen again on the 2.14 build."));
        let stamp = comment.find("detail-comment-time");
        let age = stamp.label().unwrap();
        assert!(age == "just now" || age.ends_with(" ago"), "expected relative time, got {age}");
        let labels = window.within("detail-ticket-scroll").find_all_by_role(Role::Label);
        assert_eq!(
            labels.iter().filter_map(|node| node.label()).collect::<Vec<_>>(),
            [
                "진행 중",
                "Password reset mail links to staging",
                "Task · Medium · me · Sprint 42",
                "Linked work",
                "Description",
                first.label().unwrap(),
                second.label().unwrap(),
                "Comments",
                "qa",
                age,
                "Seen again on the 2.14 build."
            ]
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn linked_work_wraps_a_long_branch_inside_the_default_detail_pane(cx: &mut TestAppContext) {
    let (handle, desk) = open(cx);
    let branch = format!("feature/ABC-136,ABC-135-{}", "unbroken".repeat(25));
    cx.update(|cx| {
        desk.update(cx, |desk, _| {
            let snapshot = Arc::make_mut(&mut desk.snapshot);
            let linked = snapshot.items.iter_mut().find(|item| item.branch == MAIL).unwrap();
            linked.branch = branch.clone();
        })
    });
    select(cx, handle, &desk, ticket("ABC-136"));
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let id = format!("detail-work-shop-{branch}");
        let row = window.find(id.clone());
        let name = window.within(id).find("detail-work-name");
        assert_eq!(row.label(), Some(branch.as_str()));
        let pane = window.find("detail-ticket-scroll").bounds();
        assert!(name.bounds().size.height > px(24.), "branch did not wrap: text {:?}, row {:?}, pane {pane:?}", name.bounds(), row.bounds());
        assert!(name.bounds().right() <= pane.right());
        assert!(row.bounds().bottom() >= name.bounds().bottom(), "row height must accommodate the wrapped text");
    })
    .unwrap();
}

#[gpui_kit::test]
fn long_comment_thread_renders_only_a_window_and_reaches_its_last_comment(cx: &mut TestAppContext) {
    use std::sync::atomic::Ordering::Relaxed;

    let (handle, desk) = open(cx);
    let key = ticket("ABC-136");
    select(cx, handle, &desk, key.clone());
    let final_body = format!("Final comment\n\n{}\nIt must remain readable at the bottom.", "Text wraps onto multiple lines. ".repeat(8));
    let thread = cx
        .update_window(handle, |_, window, cx| {
            desk.update(cx, |this, cx| {
                let Some(Ok(Content::Ticket(ticket))) = &this.detail.content else { panic!("demo ticket must load") };
                let comments = (0..1_000)
                    .map(|index| hj_desk_core::ticket::Comment {
                        id: index.to_string(),
                        author: "qa".into(),
                        author_id: None,
                        created: String::new(),
                        body: if index == 999 { final_body.clone() } else { format!("Comment {index}") }.into(),
                    })
                    .collect();
                let detail = TicketDetail { ticket: ticket.ticket.clone(), transitions: ticket.transitions.clone(), comments };
                let thread = Arc::new(TicketView::new(detail, &this.snapshot));
                this.present_detail(key, Ok(Content::Ticket(thread.clone())), window, cx);
                thread
            })
        })
        .unwrap();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.find("detail-comment-0");
        assert!(window.try_find("detail-comment-999").is_none());
        assert!(thread.built_comments.swap(0, Relaxed) < 150, "opening the thread lays out only visible/overscan comments");
        let input = desk.read(cx).detail.comment.as_ref().unwrap().clone();
        window.click(("input", input.entity_id()), cx);
        window.input("draft text", cx);
    })
    .unwrap();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(thread.built_comments.swap(0, Relaxed) < 150, "typing does not lay out the whole thread");
        window.press("cmd-3", cx);
        window.press("end", cx);
        window.render_frame(cx);
        let last = window.within("detail-comment-999").find("detail-comment-body");
        assert_eq!(last.label(), Some(final_body.as_str()));
        assert!(last.bounds().size.height > px(64.), "the last body wraps rather than clipping to the height estimate");
        assert!(window.try_find("detail-comment-0").is_none());
        assert!(thread.built_comments.load(Relaxed) < 150, "jumping to the end also lays out a bounded range");
    })
    .unwrap();
}

#[gpui_kit::test]
fn comment_submit_sends_ticket_and_body_to_pipeline(cx: &mut TestAppContext) {
    let (handle, desk) = open(cx);
    select(cx, handle, &desk, ticket("ABC-136"));
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let input = desk.read(cx).detail.comment.as_ref().unwrap().clone();
        window.click(("input", input.entity_id()), cx);
        window.input("Ship this after the QA pass.", cx);
        assert_eq!(input.read(cx).value(), "Ship this after the QA pass.");
        window.press("cmd-enter", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.read(|cx| {
        let state = desk.read(cx);
        let request = state.menus.last_request.as_ref().expect("comment shortcut submits");
        assert!(matches!(&request.target, Target::Ticket { ticket, .. } if ticket.key.as_str() == "ABC-136"));
        assert_eq!(request.id, COMMENT);
        assert_eq!(request.answers.as_ref().unwrap()["body"], "Ship this after the QA pass.");
        let Some(Ok(Content::Ticket(ticket))) = &state.detail.content else { panic!("ticket should reload") };
        assert!(ticket.comments.iter().any(|comment| comment.body.plain_text() == "Ship this after the QA pass."));
    });
}

#[gpui_kit::test]
fn comment_mentions_follow_the_caret_and_submit_only_selected_users(cx: &mut TestAppContext) {
    let (handle, desk) = open(cx);
    select(cx, handle, &desk, ticket("ABC-136"));
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let input = desk.read(cx).detail.comment.as_ref().unwrap().clone();
        window.click(("input", input.entity_id()), cx);
        window.input("@", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.executor().advance_clock(MENTION_DEBOUNCE);
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let popup = window.find("detail-comment-mentions").bounds();
        assert!(popup.bottom() <= window.find("detail-comment-input").bounds().top());
        assert_eq!(window.find("detail-comment-mention-0").label(), Some("Demo Reviewer"));
        window.press("up", cx);
        window.press("down", cx);
        window.press("down", cx);
        window.press("tab", cx);
        let input = desk.read(cx).detail.comment.as_ref().unwrap().read(cx);
        assert_eq!(input.value(), "@Demo QA ");
        assert_eq!(input.tokens()[0].token().id().as_str(), "demo-qa");
        window.press("backspace", cx);
        window.press("backspace", cx);
        assert!(desk.read(cx).detail.comment.as_ref().unwrap().read(cx).tokens().is_empty());
        window.input("For @Build", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.executor().advance_clock(MENTION_DEBOUNCE);
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("detail-comment-mention-0").label(), Some("Build Maintainer"));
        window.press("escape", cx);
        window.render_frame(cx);
        assert!(window.try_find("detail-comment-mentions").is_none());
        window.input("x", cx);
        window.press("backspace", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.executor().advance_clock(MENTION_DEBOUNCE);
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.click("detail-comment-mention-0", cx);
        let input = desk.read(cx).detail.comment.as_ref().unwrap().read(cx);
        assert_eq!(input.value(), "For @Build Maintainer ");
        window.press("cmd-enter", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.read(|cx| {
        let state = desk.read(cx);
        let request = state.menus.last_request.as_ref().unwrap();
        let answers = request.answers.as_ref().unwrap();
        let extras: CommentExtras = serde_json::from_str(&answers["comment-extras"]).unwrap();
        assert_eq!(extras.mentions, [CommentMention { range: 4..21, display_name: "Build Maintainer".into(), account_id: "demo-build".into() }]);
        let input = state.detail.comment.as_ref().unwrap().read(cx);
        assert!(input.value().is_empty() && input.tokens().is_empty());
    });
}

#[gpui_kit::test]
fn comment_picker_queues_removes_and_submits_attachment_without_text(cx: &mut TestAppContext) {
    let (handle, desk) = open(cx);
    select(cx, handle, &desk, ticket("ABC-136"));
    let dir = tempfile::tempdir().unwrap();
    let image = dir.path().join("demo.png");
    let video = dir.path().join("demo.webm");
    for path in [&image, &video] {
        std::fs::write(path, b"test attachment").unwrap();
    }
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.click("detail-comment-attach", cx);
    })
    .unwrap();
    assert!(cx.did_prompt_for_paths());
    cx.simulate_path_prompt_response(|options| {
        assert!(options.files && !options.directories && options.multiple);
        Some(vec![image, video.clone()])
    });
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.find("detail-comment-attachments");
        window.click("detail-comment-attachment-remove-0", cx);
        window.render_frame(cx);
        assert!(window.try_find("detail-comment-attachment-remove-1").is_none());
        window.click("detail-comment-submit", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.read(|cx| {
        let state = desk.read(cx);
        assert!(state.detail.comment_draft.attachments.is_empty());
        let request = state.menus.last_request.as_ref().unwrap();
        let answers = request.answers.as_ref().unwrap();
        assert_eq!(answers["body"], "");
        let extras: CommentExtras = serde_json::from_str(&answers["comment-extras"]).unwrap();
        assert_eq!(extras.attachments, [video]);
        let Some(Ok(Content::Ticket(ticket))) = &state.detail.content else { panic!("ticket should reload") };
        assert!(ticket.comments.iter().any(|comment| comment.body.plain_text() == "[Attachment: demo.webm]"));
    });
}

#[gpui_kit::test]
fn unsupported_comment_attachments_never_become_chips(cx: &mut TestAppContext) {
    let (handle, desk) = open(cx);
    select(cx, handle, &desk, ticket("ABC-136"));
    let dir = tempfile::tempdir().unwrap();
    let [text, archive, video] = ["notes.txt", "archive.zip", "supported.WEBM"].map(|name| dir.path().join(name));
    for path in [&text, &archive, &video] {
        std::fs::write(path, b"fixture bytes").unwrap();
    }
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.click("detail-comment-attach", cx);
    })
    .unwrap();
    cx.simulate_path_prompt_response(|_| Some(vec![text.clone()]));
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("detail-comment-attachments").is_none());
        assert!(window.find("detail-comment-attachment-error").label().is_some_and(|label| label.contains("Unsupported attachment type")));
        window.click("detail-comment-submit", cx);
        assert!(desk.read(cx).menus.last_request.is_none());
        window.click("detail-comment-attach", cx);
    })
    .unwrap();
    cx.simulate_path_prompt_response(|_| Some(vec![video.clone(), text, archive]));
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("detail-comment-attachment-remove-0").label(), Some("Remove supported.WEBM"));
        assert!(window.try_find("detail-comment-attachment-remove-1").is_none());
        assert!(window.find("detail-comment-attachment-error").label().is_some_and(|label| label.contains("Unsupported attachment type")));
        assert_eq!(desk.read(cx).detail.comment_draft.attachments[0].path, video);
        assert!(desk.read(cx).menus.last_request.is_none());
    })
    .unwrap();
}

#[gpui_kit::test]
fn file_rows_group_and_stage_through_the_pipeline(cx: &mut TestAppContext) {
    let (handle, desk) = open(cx);
    select(cx, handle, &desk, mail());
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("detail-Unstaged").label(), Some("Unstaged (1)"));
        assert_eq!(window.find("detail-Staged").label(), Some("Staged (1)"));
        window.find("detail-unstaged-README.md");
        window.find("detail-staged-src/mail.ts");
        window.click("detail-unstaged-README.md", cx);
        window.press("cmd-3", cx);
        window.press("space", cx);
        let request = desk.read(cx).menus.last_request.as_ref().expect("desk stages selected file once Detail has focus");
        assert_eq!(request.id, "file.stage");
        assert!(matches!(&request.target, Target::File { path, unstaged: Some(Change::Modified), .. } if path == "README.md"));
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("detail-Unstaged").label(), Some("Unstaged (0)"));
        assert_eq!(window.find("detail-Staged").label(), Some("Staged (2)"));
    })
    .unwrap();
}

#[gpui_kit::test]
fn git_changes_size_to_files_and_keep_whole_rows_when_resized(cx: &mut TestAppContext) {
    let (handle, desk) = open(cx);
    cx.update_window(handle, |_, window, cx| window.click("menu-activity-toggle", cx)).unwrap();
    select(cx, handle, &desk, mail());
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.find("desk-activity");
        let list = window.find("detail-files").bounds();
        let rows = window.within("detail-files").find_all_by_role(Role::ListItem);
        assert_eq!(list.size.height, px(96.), "file viewport should fit four rows");
        assert_eq!(rows.len(), 4);
        assert!(rows.iter().all(|row| row.bounds().size.height == px(24.)));
        let form = window.find("detail-commit-form").bounds();
        assert_eq!(form.top(), list.bottom());
        let edge = window.find("Commits").bounds().top() - px(4.);
        assert!((edge - form.bottom()).abs() <= px(1.), "the first panel should start at its content height: {edge:?}, {form:?}");
        let seam = point(list.center().x, edge);
        window.drag(seam, point(seam.x, seam.y - px(30.)), cx);
        window.render_frame(cx);
        let list = window.find("detail-files").bounds();
        assert_eq!(list.size.height, px(48.), "the next row must not be partially visible after dragging");
        assert_eq!(window.find("detail-commit-form").bounds().top(), list.bottom());
        window.click("detail-Unstaged", cx);
        window.press("end", cx);
        window.render_frame(cx);
        let last = window.find("detail-staged-src/mail.ts").bounds();
        assert!(last.top() >= list.top() && last.bottom() <= list.bottom(), "scrolling should reveal the last whole row");
    })
    .unwrap();
}

#[gpui_kit::test]
fn desk_filter_narrows_left_column_and_leaves_graph_and_detail_unchanged(cx: &mut TestAppContext) {
    let (handle, desk) = open(cx);
    select(cx, handle, &desk, mail());
    let frame = |cx: &mut TestAppContext, f: &mut dyn FnMut(&mut Window, &mut App)| {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            f(window, cx);
        })
        .unwrap();
    };
    let graph_rows =
        |window: &mut Window| window.within("graph-list").find_all_by_role(Role::ListItem).into_iter().map(|row| row.path().to_vec()).collect::<Vec<_>>();
    let mut history = Vec::new();
    frame(cx, &mut |window, _| {
        history = graph_rows(window);
        assert!(!history.is_empty());
    });
    for (filter, clear) in [("login", "work-clear-filter"), ("login", "pr-clear-filter"), ("not-a-demo-match", "tickets-clear-filter")] {
        frame(cx, &mut |window, cx| {
            window.click("desk-filter", cx);
            window.input(filter, cx);
        });
        frame(cx, &mut |window, cx| {
            assert_eq!(graph_rows(window), history);
            assert_eq!(desk.read(cx).ui.selected, Some(mail()));
            window.find("detail-unstaged-README.md");
            window.find("detail-staged-src/mail.ts");
            assert_ne!(window.find("detail-Unstaged-all").disabled(), Some(true));
            assert_ne!(window.find("detail-Staged-all").disabled(), Some(true));
            if filter == "login" {
                window.find("tickets-row-ABC-134");
                assert!(window.try_find("tickets-row-ABC-135").is_none());
            } else {
                assert_eq!(window.find("tickets-empty").label(), Some("No tickets match “not-a-demo-match”"));
            }
            assert_eq!(window.find("work-empty").label(), Some(format!("No work matches “{filter}”").as_str()));
            assert_eq!(window.find("pr-empty").label(), Some(format!("No pull requests match “{filter}”").as_str()));
            window.click(clear, cx);
        });
        frame(cx, &mut |window, _| {
            window.find("tickets-row-ABC-135");
            window.find("work-repo-shop-shop");
            window.find("pr-shop-7");
            assert!(window.try_find(clear).is_none());
        });
    }
    frame(cx, &mut |window, cx| window.click("graph-author-open", cx));
    cx.run_until_parked();
    frame(cx, &mut |window, cx| {
        window.within("graph-author-popover").click("graph-author-riley@example.test", cx);
        window.press("escape", cx);
    });
    cx.run_until_parked();
    frame(cx, &mut |window, cx| {
        assert_eq!(window.find("graph-author-heading").label(), Some("AUTHOR · 1"));
        window.click("graph-show-refs", cx);
        window.click("desk-filter", cx);
        window.input("login", cx);
    });
    cx.run_until_parked();
    frame(cx, &mut |window, cx| {
        window.find("graph-refs-list");
        assert_eq!(desk.read(cx).ui.selected, Some(mail()));
        window.click("graph-show-history", cx);
    });
    cx.run_until_parked();
    frame(cx, &mut |window, _| {
        assert_eq!(window.find("graph-author-heading").label(), Some("AUTHOR · 1"));
        assert_eq!(graph_rows(window).len(), 1);
        window.find("detail-staged-src/mail.ts");
    });
}

#[gpui_kit::test]
fn generate_keeps_only_the_ticket_prefix_the_user_left_in_the_summary(cx: &mut TestAppContext) {
    use hj_desk_core::run::{Cmd, Runner as _};

    let (handle, desk) = open(cx);
    let (runner, dir) = cx.read(|cx| {
        let desk = desk.read(cx);
        let runner = desk.session.as_ref().unwrap().backend.demo_runner.clone().unwrap();
        let dir = desk.snapshot.item("shop", MAIL).unwrap().worktree_path().unwrap().clone();
        (runner, dir)
    });
    runner.run(&Cmd::new("git").args(["-C", &dir.to_string_lossy(), "branch", "-m", "feature/ABC-1"])).unwrap().ok().unwrap();
    cx.update_window(handle, |_, window, cx| desk.update(cx, |desk, cx| desk.refresh(model::RefreshKind::Keep, window, cx))).unwrap();
    cx.run_until_parked();
    select(cx, handle, &desk, Selection::InRepo { repo: "shop".into(), kind: SelectionKind::Local, name: "feature/ABC-1".into() });

    for (before, generated, edit, expected) in [
        ("ABC-1 ", "Update the staged changes", None, "ABC-1 Update the staged changes"),
        ("ABC-1 ", "ABC-1 Update the staged changes", None, "ABC-1 Update the staged changes"),
        ("", "Update the staged changes", None, "Update the staged changes"),
        ("ABC-1 ", "Update the staged changes", Some("ABC-1 My own edit"), "ABC-1 My own edit"),
    ] {
        runner.set_generated_message(generated);
        cx.update_window(handle, |_, window, cx| {
            let form = desk.read(cx).detail.commit_box.as_ref().unwrap();
            let summary = form.summary.clone();
            summary.update(cx, |input, cx| input.set_value(before, window, cx));
            window.render_frame(cx);
            window.click("detail-generate", cx);
            if let Some(edit) = edit {
                summary.update(cx, |input, cx| input.set_value(edit, window, cx));
            }
        })
        .unwrap();
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            let summary = &desk.read(cx).detail.commit_box.as_ref().unwrap().summary;
            assert_eq!(window.find(("input", summary.entity_id())).value(), Some(expected));
        })
        .unwrap();
    }
}

#[gpui_kit::test]
fn selected_agent_detail_shows_its_task_title_and_address_once(cx: &mut TestAppContext) {
    let (handle, desk) = open(cx);
    cx.update_window(handle, |_, window, cx| window.click("work-agent-shop-demo-agent", cx)).unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let pane = window.within("detail-pane");
        assert_eq!(pane.find("detail-title").label(), Some("Password reset mail"));
        assert_eq!(pane.find("detail-agent-status").label(), Some("Blocked"));
        assert_eq!(pane.find("detail-agent-address").label(), Some("demo-agent"));
        assert_eq!(pane.find_all_by_role(Role::Label).iter().filter(|node| node.label() == Some("demo-agent")).count(), 1);
    })
    .unwrap();

    cx.update_window(handle, |_, window, cx| {
        desk.update(cx, |desk, cx| {
            let terminal = Arc::make_mut(&mut desk.snapshot).terminals.iter_mut().find(|terminal| terminal.address == "demo-agent").unwrap();
            terminal.name = None;
            cx.notify();
        });
        window.render_frame(cx);
        let pane = window.within("detail-pane");
        assert_eq!(pane.find("detail-title").label(), Some("demo-agent"));
        assert!(pane.try_find("detail-agent-address").is_none());
    })
    .unwrap();
}

#[gpui_kit::test]
fn selected_pr_comment_loading_follows_the_summary_target(cx: &mut TestAppContext) {
    use hj_desk_providers::{
        bitbucket::Bitbucket,
        http::{Http, Request},
    };

    struct Comments;
    impl Http for Comments {
        fn send(&self, request: &Request) -> anyhow::Result<serde_json::Value> {
            if request.url.ends_with("/comments/42") {
                Ok(serde_json::json!({"id":42,"created_on":"2025-01-01T00:00:00Z","content":{"raw":"Older comment"}}))
            } else {
                anyhow::bail!("Comment read failed")
            }
        }
    }

    const LOADING: &str = "Loading the selected comment…";
    let (handle, desk) = open(cx);
    select(cx, handle, &desk, Selection::pull_request("shop".into(), 7));
    desk.update(cx, |desk, _| {
        let session = desk.session.as_mut().unwrap();
        let mut backend = (session.backend.reconnect)(&session.config);
        backend.forges.insert("shop".into(), Box::new(Bitbucket::new(Arc::new(Comments), "demo", "shop", "demo@example.test", "fake")));
        session.backend = Arc::new(backend);
    });
    let request = |cx: &mut TestAppContext, id: &str| {
        cx.update_window(handle, |_, window, cx| {
            desk.update(cx, |desk, cx| desk.reveal_detail_pr_comment(id.into(), false, window, cx));
            window.render_frame(cx);
            assert!(window.within("detail-pane").find_by_label(LOADING).visible());
        })
        .unwrap();
    };
    request(cx, "42");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.within("detail-pane").try_find_by_label(LOADING).is_none());
        window.find("detail-pr-comment-42");
    })
    .unwrap();

    request(cx, "43");
    cx.update_window(handle, |_, window, cx| {
        desk.update(cx, |desk, cx| desk.reveal_detail_pr_comment("42".into(), false, window, cx));
        window.render_frame(cx);
        assert!(window.within("detail-pane").try_find_by_label(LOADING).is_none());
    })
    .unwrap();
    cx.run_until_parked();
    cx.read(|cx| assert_eq!(desk.read(cx).detail.summary_active_comment(), Some("42")));

    request(cx, "43");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.within("detail-pane").try_find_by_label(LOADING).is_none());
        assert_eq!(window.find("desk-status-message").label(), Some(PR_COMMENT_RETRY));
    })
    .unwrap();

    request(cx, "43");
    cx.update_window(handle, |_, window, cx| {
        desk.update(cx, |desk, cx| {
            desk.ui.selected = Some(ticket("ABC-136"));
            desk.ensure_detail(window, cx);
        });
        window.render_frame(cx);
        assert!(window.within("detail-pane").try_find_by_label(LOADING).is_none());
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_ne!(window.find("desk-status-message").label(), Some(PR_COMMENT_RETRY));
    })
    .unwrap();
}

#[gpui_kit::test]
fn selecting_a_pull_request_shows_its_snapshot_details(cx: &mut TestAppContext) {
    let (handle, desk) = open(cx);
    let worktree = cx
        .update_window(handle, |_, window, cx| {
            let path = desk.update(cx, |desk, _| {
                let snapshot = Arc::make_mut(&mut desk.snapshot);
                let tree = snapshot.item("shop", MAIL).unwrap().worktree.clone().unwrap();
                let path = tree.path.to_string_lossy().into_owned();
                snapshot.items.iter_mut().find(|item| item.repo == "shop" && item.branch == PAGING).unwrap().worktree = Some(tree);
                path
            });
            window.render_frame(cx);
            window.click("work-item-pr-shop-7", cx);
            path
        })
        .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let pane = window.within("detail-pane");
        assert_eq!(pane.find("detail-pr-title").label(), Some("ABC-140 Fix product list paging"));
        assert_eq!(pane.find("detail-pr-branches").label(), Some("feature/ABC-140-paging → dev"));
        assert_eq!(pane.find("detail-pr-state").label(), Some("Open"));
        assert_eq!(pane.find("detail-pr-author").label(), Some("By demo"));
        assert_eq!(pane.find(("detail-pr-reviewer", 0usize)).label(), Some("Mina"));
        assert_eq!(pane.find(("detail-pr-reviewer-state", 0usize)).label(), Some("Approved"));
        assert_eq!(pane.find(("detail-pr-reviewer", 1usize)).label(), Some("Jules"));
        assert!(pane.try_find(("detail-pr-reviewer-state", 1usize)).is_none());
        assert_eq!(pane.find(("detail-pr-ticket", 0usize)).label(), Some("ABC-140"));
        assert_eq!(pane.find("detail-pr-worktree").label(), Some(worktree.as_str()));
        let description = desk.read(cx).detail.pr_description.as_ref().unwrap();
        assert_eq!(pane.find(("input", description.entity_id())).value(), Some("Keep the last product on the current page when loading the next one."));
        assert!(pane.try_find_by_label("No additional details").is_none());
        pane.find_by_label("Open in browser");
    })
    .unwrap();
}

#[gpui_kit::test]
fn commit_counter_warns_and_commit_uses_core_answers(cx: &mut TestAppContext) {
    let (handle, desk) = open(cx);
    select(cx, handle, &desk, mail());
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let form = desk.read(cx).detail.commit_box.as_ref().unwrap();
        let summary_id = ("input", form.summary.entity_id());
        assert_eq!(window.find(summary_id).value(), Some("ABC-136 "));
        let summary = "x".repeat(73);
        window.click("detail-summary-input", cx);
        window.press("cmd-a", cx);
        window.input(&summary, cx);
        window.render_frame(cx);
        assert_eq!(window.find("detail-commit-counter").label(), Some("73/72"));
        assert_eq!(desk.read(cx).detail.commit_box.as_ref().unwrap().counter(cx), (73, true));
        window.click("detail-amend", cx);
        window.click("detail-no-verify", cx);
        window.click("detail-commit-submit", cx);
        let request = desk.read(cx).menus.last_request.as_ref().expect("commit reaches pipeline");
        assert_eq!(request.id, COMMIT);
        assert!(matches!(&request.target, Target::Changes { dir } if dir.ends_with("feature-abc-136-password-reset-mail")));
        let answers = request.answers.as_ref().unwrap();
        assert_eq!(answers["message"], summary);
        assert_eq!(answers["amend"], "true");
        assert_eq!(answers["no_verify"], "true");
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let form = desk.read(cx).detail.commit_box.as_ref().unwrap();
        assert_eq!(window.find(("input", form.summary.entity_id())).value(), Some("ABC-136 "));
        assert_eq!(window.find("detail-amend").checked(), Some(false));
        assert_eq!(window.find("detail-no-verify").checked(), Some(false));
    })
    .unwrap();
}

#[gpui_kit::test]
fn commit_is_disabled_with_an_empty_index(cx: &mut TestAppContext) {
    let (handle, desk) = open(cx);
    select(cx, handle, &desk, mail());
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.click("detail-toggle-staged-src/mail.ts", cx);
        assert_eq!(desk.read(cx).menus.last_request.as_ref().unwrap().id, "file.unstage");
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.click("detail-summary-input", cx);
        window.press("cmd-a", cx);
        window.input("There is nothing to commit", cx);
        let detail = &desk.read(cx).detail;
        let form = detail.commit_box.as_ref().unwrap();
        assert_eq!(form.problem(&detail.git().unwrap().work.files, cx), Some(NO_STAGED));
        window.render_frame(cx);
        window.click("detail-commit-submit", cx);
        window.click("detail-summary-input", cx);
        window.press("cmd-enter", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.read(|cx| assert_eq!(desk.read(cx).menus.last_request.as_ref().unwrap().id, "file.unstage", "neither path submits"));
}

#[gpui_kit::test]
fn selected_commit_expands_files_in_the_same_list(cx: &mut TestAppContext) {
    let (handle, desk) = open(cx);
    select(cx, handle, &desk, mail());
    let sha = cx.read(|cx| {
        let git = desk.read(cx).detail.git().unwrap();
        assert!(!git.work.commits[0].refs.is_empty());
        git.work.commits[0].sha.clone()
    });
    let commit = format!("detail-commit-{sha}");
    let child = format!("detail-commit-file-{sha}-src/reset.ts");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find(child.clone()).is_none());
        let row = window.within(commit.clone());
        let subject = row.find("detail-commit-subject");
        let chip = row.find("detail-commit-ref");
        assert!(subject.bounds().size.width > px(0.), "ref labels must leave room for the subject");
        assert!(chip.bounds().size.width >= px(40.), "ref chip must never collapse to a sliver");
        window.click(commit.clone(), cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let list = window.within("detail-commits");
        let parent = list.find(commit.clone());
        let file = list.find(child);
        assert_eq!(file.bounds().origin.y - parent.bounds().origin.y, px(24.));
    })
    .unwrap();
    cx.simulate_window_resize(handle, size(px(1100.), px(900.)));
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let row = window.within(commit);
        let chip = row.find("detail-commit-ref");
        assert!(chip.bounds().size.width >= px(40.), "the Detail ref still has room for a readable label");
    })
    .unwrap();
}

#[gpui_kit::test]
fn ticket_document_keeps_its_image_slot_and_opens_the_viewer(cx: &mut TestAppContext) {
    let (handle, desk) = open(cx);
    let key = TicketKey::parse(hj_desk_core::fixture::DOCUMENT_KEY).unwrap();
    let selection = Selection::Ticket(key.clone());
    let pending = cx
        .update_window(handle, |_, window, cx| {
            desk.update(cx, |desk, cx| {
                let connection = desk.ticket_connection(&selection).unwrap();
                let backend = &desk.session.as_ref().unwrap().backend;
                let cached = model::load_ticket_detail(backend, &key, Some(&connection.source)).unwrap();
                assert!(Arc::make_mut(&mut desk.snapshot).remember_ticket_detail(connection, cached));
                desk.ui.selected = Some(selection);
                desk.reload_detail(window, cx);
            });
            // Paint the cached body before the attachment worker gets a turn.
            window.render_frame(cx);
            let slot = window.within("detail-ticket-description").find("ticket-image-slot");
            assert_ne!(slot.label(), Some("View reset-link-overview.png"));
            assert!(slot.bounds().size.height > px(0.));
            slot.bounds()
        })
        .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let description = window.within("detail-ticket-description");
        let slot = description.find("ticket-image-slot");
        assert_eq!(slot.label(), Some("View reset-link-overview.png"));
        assert_eq!(slot.bounds(), pending, "decoded bytes must not move the document");
        let paragraph = description.find(("ticket-body-block", 1usize)).bounds();
        // The painted link is part of this reading line. Its width gives us
        // an observable font-size check without depending on the line height.
        let scale = window.scale_factor();
        let paragraph = paragraph.scale(scale);
        let link_width: f32 =
            window.painted_underlines().iter().filter(|line| paragraph.contains(&line.bounds.center())).map(|line| line.bounds.size.width.0).sum();
        let label = "verification notes";
        let mut font = window.text_style().font();
        font.family = cx.theme().font_family.clone();
        let expected = window.text_system().layout_line(
            label,
            UI_FONT.to_pixels(window.rem_size()),
            &[gpui_kit::TextRun { len: label.len(), font, ..Default::default() }],
            None,
        );
        assert!((link_width - expected.width.scale(scale).0).abs() <= 2., "link width at reading size: {link_width} vs {}", expected.width.scale(scale).0);
        window.within("detail-ticket-description").click("ticket-image-slot", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("ticket-viewer-filename").label(), Some("reset-link-overview.png"));
        window.press("right", cx);
        window.render_frame(cx);
        assert_eq!(window.find("ticket-viewer-filename").label(), Some("reset-page-mobile.png"));
        window.press("escape", cx);
    })
    .unwrap();
    cx.executor().advance_clock(std::time::Duration::from_millis(200));
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("ticket-image-viewer").is_none());
    })
    .unwrap();
}

#[gpui_kit::test]
fn ticket_images_follow_the_viewport_and_viewer(cx: &mut TestAppContext) {
    use hj_desk_core::ticket::{Attachment, BodyBlock, Comment, TicketBody};
    use hj_desk_providers::{
        http::{Http, Method, Request},
        jira::Jira,
    };
    use std::{io::Cursor, sync::Mutex, time::Duration};

    struct ImagesHttp {
        bytes: Vec<u8>,
        gets: Mutex<Vec<usize>>,
    }
    impl Http for ImagesHttp {
        fn send(&self, _: &Request) -> anyhow::Result<serde_json::Value> {
            Ok(serde_json::json!({"issues": []}))
        }

        fn get_bytes(&self, request: &Request, _: u64) -> anyhow::Result<Vec<u8>> {
            assert!(matches!(request.method, Method::Get));
            let id = request.url.split('/').next_back().unwrap().split('?').next().unwrap().parse().unwrap();
            self.gets.lock().unwrap().push(id);
            Ok(self.bytes.clone())
        }
    }

    let mut bytes = Cursor::new(Vec::new());
    image::DynamicImage::new_rgba8(1800, 1800).write_to(&mut bytes, image::ImageFormat::Png).unwrap();
    let http = Arc::new(ImagesHttp { bytes: bytes.into_inner(), gets: Mutex::default() });
    let (config, mut backend) = crate::demo::build().unwrap();
    let reconnect = backend.reconnect.clone();
    let fake = http.clone();
    backend.reconnect = Arc::new(move |config| {
        let mut backend = reconnect(config);
        let tracker = Jira::new(fake.clone(), "https://example.atlassian.net", "demo@example.test", "demo", None);
        backend.trackers.connect_tracker(SHOP, "jira", Ok(Arc::new(tracker)));
        backend
    });
    let (handle, desk) = super::super::cache_tests::open_with(cx, config, backend, Duration::ZERO);
    wait_for_first_snapshot(cx, &desk);
    let selection = ticket("ABC-136");
    let image = |id: usize| TicketBody {
        blocks: vec![BodyBlock::Image {
            file: Attachment { id: Some(id.to_string()), name: format!("image-{id}.png"), mime: "image/png".into(), size: None, browser_url: None },
        }],
    };
    cx.update_window(handle, |_, window, cx| {
        desk.update(cx, |desk, cx| {
            let mut ticket = hj_desk_core::fixture::ticket("ABC-136", "Image-heavy Ticket", "진행 중", None);
            ticket.description = image(800);
            let mut spacer = TicketBody::from("A paragraph above the images.\n\n".repeat(40).as_str());
            spacer.blocks.extend(image(801).blocks);
            let comments = std::iter::once(Comment { id: "spacer".into(), author: "qa".into(), author_id: None, created: String::new(), body: spacer })
                .chain((802..=850).map(|id| Comment { id: id.to_string(), author: "qa".into(), author_id: None, created: String::new(), body: image(id) }))
                .collect();
            let thread = Arc::new(TicketView::new(TicketDetail { ticket, transitions: Vec::new(), comments }, &desk.snapshot));
            desk.ui.selected = Some(selection.clone());
            desk.detail.selection = Some(selection.clone());
            desk.present_detail(selection, Ok(Content::Ticket(thread.clone())), window, cx);
            assert!(desk.detail.images.uses_index(&thread.images));
        });
        window.render_frame(cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert_eq!(*http.gets.lock().unwrap(), [800], "opening Detail must not download offscreen images");

    let pending = cx
        .update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            window.within("detail-ticket-description").find_by_label("View image-800.png");
            window.press("cmd-3", cx);
            window.press("end", cx);
            window.render_frame(cx);
            let slot = window.within("detail-comment-850").find("ticket-image-slot");
            assert_ne!(slot.label(), Some("View image-850.png"));
            slot.bounds()
        })
        .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let mut last = window.within("detail-comment-850");
        let slot = last.find("ticket-image-slot");
        assert_eq!(slot.label(), Some("View image-850.png"));
        assert_eq!(slot.bounds(), pending, "lazy decoding must preserve the image slot");
        last.click("ticket-image-slot", cx);
    })
    .unwrap();
    assert!(http.gets.lock().unwrap().contains(&850));
    for id in (840..850).rev() {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            window.press("left", cx);
        })
        .unwrap();
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find("ticket-viewer-filename").label(), Some(format!("image-{id}.png").as_str()));
            assert_ne!(window.find("ticket-image-copy").disabled(), Some(true));
            assert!(desk.read(cx).detail.images.decoded_bytes() <= body::DECODED_CACHE_LIMIT);
        })
        .unwrap();
    }
    let gets = http.gets.lock().unwrap();
    assert!((840..=850).all(|id| gets.contains(&id)), "the viewer loads otherwise offscreen pages");
    assert!(!gets.contains(&825), "an unvisited comment stays lazy");
}

#[gpui_kit::test]
fn detail_revisit_cache_evicts_the_least_recent_read_and_clears_on_desk_switch(cx: &mut TestAppContext) {
    let (handle, desk) = open(cx);
    cx.update_window(handle, |_, window, cx| {
        desk.update(cx, |this, cx| {
            let key = |index: usize| ticket(&format!("ABC-{}", index + 300));
            let scope = |key: &Selection| RefScope::new(&this.ui, key);
            for index in 0..DETAIL_CACHE_LIMIT {
                let key = key(index);
                this.detail.remember(key.clone(), scope(&key), Content::Header);
            }
            assert!(this.detail.cached(&key(0), &scope(&key(0))).is_some());
            let newest = key(DETAIL_CACHE_LIMIT);
            this.detail.remember(newest.clone(), scope(&newest), Content::Header);
            assert_eq!(this.detail.cache.len(), DETAIL_CACHE_LIMIT);
            assert!(this.detail.cached(&key(1), &scope(&key(1))).is_none());
            assert!(this.detail.cached(&key(0), &scope(&key(0))).is_some());
            this.switch_desk(crate::demo::PAY, window, cx);
            assert!(this.detail.cache.is_empty());
        });
    })
    .unwrap();
}

#[gpui_kit::test]
fn cold_repo_switch_keeps_the_previous_frame_and_revisit_reads_no_git(cx: &mut TestAppContext) {
    let (mut config, backend) = crate::demo::build().unwrap();
    config.desks[0].repos.push("pay".into());
    let (handle, desk) = super::super::cache_tests::open_with(cx, config, backend, std::time::Duration::ZERO);
    wait_for_first_snapshot(cx, &desk);
    let repo = |name: &str| Selection::InRepo { repo: name.into(), kind: SelectionKind::Repo, name: name.into() };
    let git_reads = |cx: &mut TestAppContext| {
        cx.read(|cx| {
            desk.read(cx)
                .session
                .as_ref()
                .unwrap()
                .backend
                .demo_runner
                .as_ref()
                .unwrap()
                .commands()
                .into_iter()
                .filter(|cmd| cmd.program == "git" && cmd.args.iter().any(|arg| arg == "log"))
                .count()
        })
    };
    let update = |this: &mut HjDesk, name: &str, window: &mut Window, cx: &mut Context<HjDesk>| {
        this.ui.selected = Some(repo(name));
        this.reload_detail(window, cx);
    };
    select(cx, handle, &desk, repo("shop"));
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let previous = window.within("detail-pane").find("Commits").bounds();
        desk.update(cx, |this, cx| update(this, "pay", window, cx));
        window.render_frame(cx);
        assert_eq!(window.find("detail-title").label(), Some("shop"));
        assert_eq!(window.within("detail-pane").find("Commits").bounds(), previous);
        window.within("detail-header").find("detail-loading");
    })
    .unwrap();
    cx.run_until_parked();
    let reads = git_reads(cx);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("detail-title").label(), Some("pay"));
        window.within("detail-pane").find("Commits");
        assert!(window.try_find("detail-loading").is_none());
        desk.update(cx, |this, cx| update(this, "shop", window, cx));
        window.render_frame(cx);
        assert_eq!(window.find("detail-title").label(), Some("shop"));
        window.within("detail-pane").find("Commits");
        assert!(window.try_find("detail-loading").is_none());
    })
    .unwrap();
    cx.run_until_parked();
    assert_eq!(git_reads(cx), reads, "revisiting Shop must not call git log");

    cx.update_window(handle, |_, window, cx| {
        desk.update(cx, |this, cx| {
            this.invalidate_git_detail(&["shop".into()].into());
            update(this, "pay", window, cx);
        });
        window.render_frame(cx);
        assert_eq!(window.find("detail-title").label(), Some("pay"));
        assert!(window.try_find("detail-loading").is_none());
    })
    .unwrap();
    cx.run_until_parked();
    assert_eq!(git_reads(cx), reads, "an unrelated repo must stay cached");
    select(cx, handle, &desk, repo("shop"));
    assert_eq!(git_reads(cx), reads + 1, "the changed repo must be read again");
}

#[gpui_kit::test]
fn a_previous_load_cannot_replace_the_current_selection(cx: &mut TestAppContext) {
    let (handle, desk) = open(cx);
    cx.update_window(handle, |_, window, cx| {
        desk.update(cx, |this, cx| {
            this.ui.selected = Some(mail());
            this.reload_detail(window, cx);
            this.reload_detail(window, cx);
            assert_eq!(this.detail.flights.len(), 1);
            for key in ["ABC-134", "ABC-135", "ABC-140", "ABC-136"] {
                this.ui.selected = Some(ticket(key));
                this.reload_detail(window, cx);
                assert_eq!(this.detail.flights.len(), DETAIL_FLIGHT_LIMIT);
                assert!(this.detail.content.is_none());
            }
            assert!(this.detail.pending);
            assert!(this.detail.flights.iter().all(|(key, _)| *key == mail() || *key == ticket("ABC-134")));
        });
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(desk.read(cx).detail.flights.is_empty());
        let desc = window.within("detail-ticket-description").find(("ticket-body-block", 0usize));
        assert!(desc.label().unwrap().contains("The reset mail takes its link host"));
        assert!(window.try_find("detail-Unstaged").is_none());
    })
    .unwrap();
}

#[gpui_kit::test]
fn detail_ticket_text_supports_drag_selection_for_copy(cx: &mut TestAppContext) {
    let (handle, desk) = open(cx);
    select(cx, handle, &desk, ticket("ABC-136"));
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let bounds = window.within("detail-ticket-description").find(("ticket-body-block", 0usize)).bounds();
        let from = point(bounds.left() + px(2.), bounds.center().y);
        let to = point(bounds.right() - px(2.), bounds.center().y);
        window.drag(from, to, cx);
        let selected = gpui_kit::base::TextSelection::selected_text(window, cx);
        assert!(!selected.trim().is_empty(), "dragging across ticket description must select text for copy");
    })
    .unwrap();
}
