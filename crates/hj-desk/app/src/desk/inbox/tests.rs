use super::*;
use crate::{
    demo::{DemoRunner, MAIL, PAGING, PAY, SHOP},
    model::Backend,
};
use gpui_kit::{
    AnyWindowHandle, TestAppContext,
    test::{TestQueryExt as _, TestWindowExt as _},
};
use serde_json::json;
use std::time::Duration;

fn demo(cx: &mut TestAppContext) -> (AnyWindowHandle, Entity<HjDesk>, Arc<DemoRunner>) {
    demo_with(cx, |_| {})
}

fn demo_with(cx: &mut TestAppContext, configure: impl Fn(&mut Backend) + Send + Sync + 'static) -> (AnyWindowHandle, Entity<HjDesk>, Arc<DemoRunner>) {
    let (config, mut backend) = crate::demo::build_inbox_fixture().unwrap();
    let reconnect = backend.reconnect.clone();
    backend.reconnect = Arc::new(move |config| {
        let mut backend = reconnect(config);
        configure(&mut backend);
        backend
    });
    let runner = backend.demo_runner.as_ref().unwrap().clone();
    let (handle, desk) = super::super::cache_tests::open_with(cx, config, backend, Duration::ZERO);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    cx.run_until_parked();
    (handle, desk, runner)
}

fn frame(cx: &mut TestAppContext, handle: AnyWindowHandle, f: impl FnOnce(&mut Window, &mut gpui_kit::App)) {
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        f(window, cx);
    })
    .unwrap();
    cx.run_until_parked();
}

fn part(branch: &str, suffix: &str) -> String {
    format!("inbox-card-shop-{branch}-{suffix}")
}

fn status(runner: &DemoRunner, address: &str, app: &str, state: &str) {
    runner.emit(json!({"method":"event", "params": {"type":"status", "terminal":address, "data":{ "status": {"app": app, "state": state}}}}));
}

fn open(cx: &mut TestAppContext, handle: AnyWindowHandle) {
    frame(cx, handle, |window, cx| window.press("cmd-j", cx));
}

#[gpui_kit::test]
fn the_bell_opens_needs_you_and_not_the_activity_log(cx: &mut TestAppContext) {
    let (handle, _, _) = demo(cx);
    frame(cx, handle, |window, cx| {
        assert_eq!(window.find("titlebar-bell").label(), Some("Needs you, 1 blocked, 1 done"));
        assert_eq!(window.find("desk-needs-you").label(), Some("Shop · 1 blocked · 1 done"));
        assert!(window.try_find("desk-Pay-needs").is_none());
        window.find("desk-Shop-needs");
        window.within("titlebar-bell").find("titlebar-bell-badge");
        window.click("titlebar-bell", cx);
    });
    frame(cx, handle, |window, _| {
        window.find("inbox");
        assert!(window.try_find("desk-activity").is_none());
        let blocked = window.find(part(MAIL, "state"));
        let done = window.find(part(PAGING, "state"));
        assert!(blocked.bounds().top() < done.bounds().top());
        let width = window.find("inbox-list").bounds().size.width;
        for branch in [MAIL, PAGING] {
            assert_eq!(window.find(format!("inbox-card-shop-{branch}")).bounds().size.width, width);
        }
        assert_eq!(window.find(part(MAIL, "desk")).label(), Some(SHOP));
        assert!(window.find(part(MAIL, "title")).label().unwrap().starts_with("ABC-136"));
        assert_eq!(window.find(part(MAIL, "lines")).label(), Some("Edit src/mail/reset.ts?\n  1. Yes\n  2. Yes, and don't ask again\n  3. No\n>"));
        window.find(part(PAGING, "merge"));
    });
    frame(cx, handle, |window, cx| window.press("cmd-j", cx));
    frame(cx, handle, |window, _| assert!(window.try_find("inbox").is_none()));
}

#[gpui_kit::test]
fn a_reply_is_not_sent_when_the_terminal_changed_after_the_card_was_read(cx: &mut TestAppContext) {
    let (handle, _, runner) = demo(cx);
    open(cx, handle);
    let reply = part(MAIL, "reply");
    let send = part(MAIL, "send");
    frame(cx, handle, |window, cx| {
        window.click(reply.clone(), cx);
        window.input("-yes", cx);
    });
    runner.set_terminal_screen("demo-agent", "╭────╮\nA different prompt\n>\n╰────╯".into());
    frame(cx, handle, |window, cx| window.click(send.clone(), cx));
    frame(cx, handle, |window, cx| {
        assert_eq!(window.find(part(MAIL, "lines")).label(), Some("A different prompt\n>"));
        assert_eq!(window.find(reply.clone()).value(), Some("-yes"));
        assert!(!runner.commands().iter().any(|cmd| cmd.argv().starts_with(&["hc", "send"])));
        window.click(send.clone(), cx);
    });
    frame(cx, handle, |window, _| {
        assert!(runner.commands().iter().any(|cmd| cmd.argv() == ["hc", "send", "--force", "--", "demo-agent", "-yes"]));
        assert_eq!(window.find(send.clone()).disabled(), Some(true));
    });
    status(&runner, "demo-agent", "pi", "blocked");
    cx.run_until_parked();
    frame(cx, handle, |window, cx| {
        window.click(reply, cx);
        window.input("1", cx);
        assert_ne!(window.find(send).disabled(), Some(true));
    });
}

#[gpui_kit::test]
fn the_terminal_is_read_on_events_and_never_on_a_tick(cx: &mut TestAppContext) {
    let (_, _, runner) = demo(cx);
    let read_count = || runner.commands().iter().filter(|cmd| cmd.argv() == ["hc", "read", "--", "demo-agent"]).count();
    let initial = read_count();
    assert_eq!(initial, 1);
    cx.executor().advance_clock(Duration::from_secs(30));
    cx.run_until_parked();
    assert_eq!(read_count(), initial);
    status(&runner, "demo-agent", "pi", "blocked");
    cx.run_until_parked();
    assert_eq!(read_count(), initial + 1);
}

#[gpui_kit::test]
fn active_desk_badge_and_empty_state_are_isolated(cx: &mut TestAppContext) {
    let (handle, desk, runner) = demo(cx);
    frame(cx, handle, |window, cx| desk.update(cx, |desk, cx| desk.switch_desk(PAY, window, cx)));
    frame(cx, handle, |window, _| {
        assert!(window.try_find("desk-needs-you").is_none());
        window.find("desk-Shop-needs");
    });
    status(&runner, "demo-agent", "pi", "working");
    cx.run_until_parked();
    open(cx, handle);
    frame(cx, handle, |window, cx| window.click(part(PAGING, "seen"), cx));
    frame(cx, handle, |window, _| {
        window.find("inbox-empty");
        assert!(window.try_find("titlebar-bell-badge").is_none());
        assert!(window.try_find("desk-Shop-needs").is_none());
        assert!(window.try_find("desk-Pay-needs").is_none());
    });
}

#[gpui_kit::test]
fn viewing_a_done_card_keeps_it_unseen_but_mark_seen_survives_restart(cx: &mut TestAppContext) {
    let (handle, desk, _) = demo(cx);
    open(cx, handle);
    frame(cx, handle, |window, cx| window.click(part(PAGING, "title"), cx));
    frame(cx, handle, |window, cx| {
        window.find(part(PAGING, "state"));
        window.click(part(PAGING, "seen"), cx);
    });
    frame(cx, handle, |window, _| assert!(window.try_find(part(PAGING, "state")).is_none()));

    let (config, backend) = cx.read(|cx| {
        let session = desk.read(cx).session.as_ref().unwrap();
        let config = (*session.config).clone();
        let backend = (session.backend.reconnect)(&config);
        assert_eq!(
            store::load::<Vec<AgentTurn>>(&backend.state_dir, SEEN_FILE, SEEN_VERSION).unwrap().data,
            [AgentTurn { address: "demo-done".into(), turn: Some(1) }]
        );
        (config, backend)
    });
    let (reopened, desk) = super::super::cache_tests::open_with(cx, config, backend, Duration::ZERO);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    cx.run_until_parked();
    open(cx, reopened);
    frame(cx, reopened, |window, _| {
        assert!(window.try_find(part(PAGING, "state")).is_none());
        assert_eq!(window.find("inbox-count").label(), Some("1 blocked"));
    });
}

#[gpui_kit::test]
fn going_to_a_done_agent_marks_it_seen_and_a_new_turn_is_unseen(cx: &mut TestAppContext) {
    let (handle, _, runner) = demo(cx);
    open(cx, handle);
    frame(cx, handle, |window, cx| window.click(part(PAGING, "go"), cx));
    open(cx, handle);
    frame(cx, handle, |window, _| assert!(window.try_find(part(PAGING, "state")).is_none()));
    status(&runner, "demo-done", "codex", "working");
    runner.emit(json!({"method":"event", "params": {"type":"turn", "terminal":"demo-done", "data":{ "turn": 2}}}));
    status(&runner, "demo-done", "codex", "done");
    cx.run_until_parked();
    frame(cx, handle, |window, _| {
        window.find(part(PAGING, "state"));
    });
}

#[gpui_kit::test]
fn outside_blocked_agent_does_not_count_against_a_desk(cx: &mut TestAppContext) {
    let (handle, _, runner) = demo(cx);
    runner.emit(json!({"method":"event", "params": {"type":"created", "terminal":"demo-outside", "data":{
        "address":"demo-outside", "state":"live", "status":{"app":"pi", "state":"blocked"}
    }}}));
    cx.run_until_parked();
    open(cx, handle);
    frame(cx, handle, |window, cx| {
        assert_eq!(window.find("inbox-outside").label(), Some("1 blocked outside your repositories"));
        assert_eq!(window.find("inbox-count").label(), Some("1 blocked · 1 done"));
        window.click("inbox-outside", cx);
    });
    assert!(runner.commands().iter().any(|cmd| cmd.argv() == ["herdr-app", "do", "agent.focus", "--terminal", "demo-outside"]));
}

#[gpui_kit::test]
fn needs_you_keeps_its_cards_but_disables_herdr_buttons_when_offline(cx: &mut TestAppContext) {
    let (handle, desk, _) = demo(cx);
    frame(cx, handle, |window, cx| desk.update(cx, |desk, cx| desk.apply_herdr(&[], &[], Some("unreachable"), window, cx)));
    open(cx, handle);
    frame(cx, handle, |window, _| {
        window.find("inbox-offline");
        assert_eq!(window.find(part(MAIL, "send")).disabled(), Some(true));
        assert_eq!(window.find(part(PAGING, "go")).disabled(), Some(true));
        assert_eq!(window.find("inbox-count").label(), Some("1 blocked · 1 done"));
    });
}

#[gpui_kit::test]
fn only_an_approved_done_card_on_a_writable_forge_can_offer_merge(cx: &mut TestAppContext) {
    let (_, cached_backend) = crate::demo::build_inbox_fixture().unwrap();
    let approved = cached_backend.forges["shop"].pull_requests().unwrap().into_iter().find(|pr| pr.source == PAGING).unwrap();
    for mode in ["writable", "unapproved", "read-only", "missing"] {
        let (handle, desk, runner) = demo_with(cx, move |backend| {
            if mode == "read-only" || mode == "missing" {
                let forge = backend.forges.remove("shop").unwrap();
                if mode == "read-only" {
                    backend.forges.insert("shop".into(), Box::new(hj_desk_core::forge::ReadOnlyForge::new(forge, "shop")));
                }
            }
        });
        frame(cx, handle, |window, cx| {
            desk.update(cx, |desk, cx| {
                let snapshot = Arc::make_mut(&mut desk.snapshot);
                let item = snapshot.items.iter_mut().find(|item| item.repo == "shop" && item.branch == PAGING).unwrap();
                if mode == "missing" {
                    // A cached PR can outlive its Forge connection.
                    item.prs.push(approved.clone());
                }
                assert!(item.prs.iter().any(merge_candidate));
                if mode == "unapproved" {
                    for pr in &mut item.prs {
                        pr.approvals = 0;
                    }
                }
                desk.sync_needs_you(window, cx);
            })
        });
        open(cx, handle);
        frame(cx, handle, |window, cx| {
            window.find(part(PAGING, "go"));
            assert_eq!(window.try_find(part(PAGING, "merge")).is_some(), mode == "writable", "{mode}");
            window.press("down", cx);
            window.press("enter", cx);
        });
        if mode != "writable" {
            assert!(runner.commands().iter().any(|cmd| cmd.argv() == ["herdr-app", "do", "agent.focus", "--terminal", "demo-done"]), "{mode}");
        }
    }
}

fn replace_paging_pr(desk: &mut HjDesk, replacement: Option<PullRequest>, window: &mut Window, cx: &mut Context<HjDesk>) {
    let mut snapshot = (*desk.snapshot).clone();
    let repo = snapshot.repos.iter_mut().find(|repo| repo.id == "shop").unwrap();
    repo.pr_error = None;
    repo.prs.retain(|pr| pr.source != PAGING);
    repo.prs.extend(replacement.clone());
    let item = snapshot.items.iter_mut().find(|item| item.repo == "shop" && item.branch == PAGING).unwrap();
    item.prs.clear();
    item.prs.extend(replacement);
    desk.apply_snapshot(snapshot, window, cx);
}

#[gpui_kit::test]
fn offline_inbox_keeps_done_card_but_hides_merge_after_forge_refresh(cx: &mut TestAppContext) {
    let (handle, desk, _) = demo(cx);
    let approved = cx.read(|cx| desk.read(cx).snapshot.pull_request("shop", 7).unwrap().clone());
    frame(cx, handle, |window, cx| desk.update(cx, |desk, cx| desk.apply_herdr(&[], &[], Some("unreachable"), window, cx)));
    open(cx, handle);
    frame(cx, handle, |window, _| {
        window.find("inbox-offline");
        window.find(part(PAGING, "merge"));
    });
    // Keep the approved cached row but take away proof of its current state.
    frame(cx, handle, |window, cx| {
        desk.update(cx, |desk, cx| {
            let mut snapshot = (*desk.snapshot).clone();
            snapshot.repos.iter_mut().find(|repo| repo.id == "shop").unwrap().pr_error = Some("unreachable Forge".into());
            desk.apply_snapshot(snapshot, window, cx);
        });
    });
    frame(cx, handle, |window, _| {
        window.find(part(PAGING, "state"));
        assert!(window.try_find(part(PAGING, "merge")).is_none(), "cached approval cannot authorize a merge after a failed refresh");
    });
    for revision in [
        Some(PullRequest { approvals: 0, ..approved.clone() }),
        Some(PullRequest { build: Some(BuildState::Failed), ..approved.clone() }),
        Some(PullRequest { state: PrState::Declined, ..approved.clone() }),
        None,
    ] {
        frame(cx, handle, |window, cx| desk.update(cx, |desk, cx| replace_paging_pr(desk, revision, window, cx)));
        frame(cx, handle, |window, _| {
            window.find(part(PAGING, "state"));
            assert!(window.try_find(part(PAGING, "merge")).is_none(), "the preserved card cannot offer an ineligible merge");
        });
    }
}

#[gpui_kit::test]
fn inbox_merge_rechecks_pr_after_opening_strategy_or_confirmation(cx: &mut TestAppContext) {
    use hj_desk_core::{fixture::Prs, forge::Forge as _};

    for confirm_open in [false, true] {
        let (_, fixture) = crate::demo::build_inbox_fixture().unwrap();
        let forge = Prs::new(fixture.forges["shop"].pull_requests().unwrap());
        let writable = forge.clone();
        let (handle, desk, _) = demo_with(cx, move |backend| {
            backend.forges.insert("shop".into(), Box::new(writable.clone()));
        });
        let select = |window: &mut Window, cx: &mut gpui_kit::App| {
            let item = window.find_by_label("Merge commit");
            window.within("popup-menu").click(item.path().last().unwrap().clone(), cx);
        };
        open(cx, handle);
        frame(cx, handle, |window, cx| window.click(part(PAGING, "merge"), cx));
        if confirm_open {
            frame(cx, handle, select);
            frame(cx, handle, |window, _| {
                window.find_by_label("Merge");
            });
        }
        frame(cx, handle, |window, cx| {
            desk.update(cx, |desk, cx| {
                let revision = (!confirm_open).then(|| {
                    let mut pr = desk.snapshot.pull_request("shop", 7).unwrap().clone();
                    pr.approvals = 0;
                    pr
                });
                replace_paging_pr(desk, revision, window, cx);
            });
        });
        if confirm_open {
            frame(cx, handle, |window, cx| {
                let button = window.find_by_label("Merge");
                window.click(button.path().last().unwrap().clone(), cx);
            });
        } else {
            frame(cx, handle, select);
            frame(cx, handle, |window, _| {
                assert!(window.try_find_by_label("Merge").is_none(), "strategy cannot open confirmation after approval was withdrawn")
            });
        }
        assert_eq!(forge.pull_requests().unwrap().into_iter().find(|pr| pr.id == 7).unwrap().state, PrState::Open, "no Forge write from a stale Inbox action");
    }
}

#[gpui_kit::test]
fn inbox_ticket_titles_do_not_cross_tracker_connections_for_colliding_keys(cx: &mut TestAppContext) {
    let (handle, desk, _) = demo(cx);
    let key = TicketKey::parse("PAY-21").unwrap();
    let view = |desk: &HjDesk, name: &str, title: &str| {
        let config = &desk.session.as_ref().unwrap().config;
        let configured = config.desk(name).unwrap();
        let connection = &configured.trackers[0];
        let mut ticket = desk.tickets.all().first().unwrap().clone();
        ticket.key = key.clone();
        ticket.title = title.into();
        ticket.source = Some(TrackerSource::new(name, &connection.id));
        Arc::new(TicketView {
            tracker_id: connection.id.clone(),
            tracker: connection.tracker.clone(),
            query: String::new(),
            group_by: hj_desk_core::ticket::GroupBy::None,
            fetched_at: 0,
            tickets: vec![ticket],
        })
    };
    let shop_view = cx.read(|cx| view(desk.read(cx), SHOP, "Shop tracker title"));
    frame(cx, handle, |window, cx| {
        desk.update(cx, |desk, cx| {
            let snapshot = Arc::make_mut(&mut desk.snapshot);
            let mut item = snapshot.item("shop", MAIL).unwrap().clone();
            item.repo = "pay".into();
            item.branch = "collision".into();
            item.tickets = vec![key.clone()];
            item.worktree = None;
            item.agents[0].address = "demo-pay-collision".into();
            snapshot.terminals.push(item.agents[0].clone());
            snapshot.items.push(item);
            desk.inbox.set_ticket_view(Some(&shop_view));
            desk.sync_needs_you(window, cx);
        })
    });
    open(cx, handle);
    frame(cx, handle, |window, cx| {
        // The current Shop view has the same key but does not own the Pay card.
        assert_eq!(window.find("inbox-card-pay-collision-title").label(), Some("PAY-21"));
        desk.update(cx, |desk, cx| desk.switch_desk(PAY, window, cx));
    });
    let pay_view = cx.read(|cx| view(desk.read(cx), PAY, "Pay tracker title"));
    frame(cx, handle, |_, cx| {
        desk.update(cx, |desk, cx| {
            desk.inbox.set_ticket_view(Some(&pay_view));
            cx.notify();
        })
    });
    frame(cx, handle, |window, _| {
        assert_eq!(window.find("inbox-card-pay-collision-title").label(), Some("PAY-21 Pay tracker title"));
    });
}

#[gpui_kit::test]
fn inbox_builds_only_viewport_rows_and_keyboard_can_focus_the_last_reply(cx: &mut TestAppContext) {
    use gpui_kit::{ScrollDelta, point};
    const EXTRA: usize = 96;
    let (handle, desk, _) = demo(cx);
    frame(cx, handle, |window, cx| {
        desk.update(cx, |desk, cx| {
            let snapshot = Arc::make_mut(&mut desk.snapshot);
            let mail = snapshot.item("shop", MAIL).unwrap().clone();
            let mut terminals = Vec::new();
            for ix in 0..EXTRA {
                let mut item = mail.clone();
                item.branch = format!("inbox-load-{ix:03}");
                item.worktree = None;
                item.agents[0].address = format!("demo-load-{ix:03}");
                terminals.push(item.agents[0].clone());
                snapshot.items.push(item);
            }
            terminals.push(mail.agents[0].clone());
            snapshot.terminals = terminals;
            desk.inbox.observed.clear();
            desk.sync_needs_you(window, cx);
        })
    });
    open(cx, handle);
    frame(cx, handle, |window, cx| {
        assert!(window.try_find(part(MAIL, "reply")).is_none());
        let inbox = &desk.read(cx).inbox;
        assert_eq!(inbox.cards.len(), EXTRA + 1);
        inbox.built_rows.set(0);
        window.render_frame(cx);
        let built = desk.read(cx).inbox.built_rows.replace(0);
        assert!((1..24).contains(&built), "repaint built {built} rows");
        let list = desk.read(cx).inbox.list.as_ref().unwrap().clone();
        window.scroll("inbox-list", ScrollDelta::Pixels(point(px(0.), px(-400.))), cx);
        let built = desk.read(cx).inbox.built_rows.replace(0);
        // Wheel dispatch renders multiple frames, each with a viewport-sized window of rows.
        assert!((1..=40).contains(&built), "scroll built {built} rows");
        assert!(list.logical_scroll_top().item_ix > 0);
        list.scroll_to_reveal_item(0);
    });
    frame(cx, handle, |window, cx| {
        for _ in 0..EXTRA {
            window.press("down", cx);
        }
        assert_eq!(desk.read(cx).inbox.selected, EXTRA);
        window.find(part(MAIL, "reply"));
        window.press("enter", cx);
        window.input("1", cx);
        assert_eq!(window.find(part(MAIL, "reply")).value(), Some("1"));
    });
}
