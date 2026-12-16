use super::*;
use crate::tests::{open_demo, wait_for_first_snapshot};
use gpui_kit::{AnyWindowHandle, TestAppContext, test::TestWindowExt as _};

fn settled_demo(cx: &mut TestAppContext) -> (AnyWindowHandle, Entity<HjDesk>) {
    let (handle, desk) = open_demo(cx);
    wait_for_first_snapshot(cx, &desk);
    // Drain startup layout callbacks and deferred demo work before counting
    // animation frames and observing Desk notifications.
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.simulate_next_frame(cx);
    })
    .unwrap();
    advance(cx, 2000);
    (handle, desk)
}

fn advance(cx: &mut TestAppContext, ms: u64) {
    cx.run_until_parked();
    cx.executor().advance_clock(Duration::from_millis(ms));
    cx.run_until_parked();
}

#[gpui_kit::test]
fn short_git_reads_keep_the_timestamp_and_accept_a_refresh_click(cx: &mut TestAppContext) {
    let (handle, desk) = settled_demo(cx);
    for round in 1..=10 {
        cx.update_window(handle, |_, window, cx| {
            desk.update(cx, |desk, cx| {
                let git = RefreshRequest::Git(BTreeSet::from(["shop".into()]));
                assert!(desk.refresh_queue.request(git, cx.background_executor().now()).is_some());
                cx.notify();
            });
            window.render_frame(cx);
        })
        .unwrap();
        advance(cx, 50);
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find("desk-updated").label(), Some(desk.read(cx).updated_text.as_ref()));
            assert_ne!(window.find("desk-refresh").disabled(), Some(true));
            assert_eq!(window.simulate_next_frame(cx), 0, "short reads must not animate");
            if round == 10 {
                window.click("desk-refresh", cx);
            }
            desk.update(cx, |desk, cx| {
                let next = desk.refresh_queue.complete(cx.background_executor().now());
                assert_eq!(next, (round == 10).then(|| RefreshKind::Fetch.into()));
                cx.notify();
            });
            window.render_frame(cx);
        })
        .unwrap();
    }
}

#[gpui_kit::test]
fn connecting_turns_into_refreshing_then_restores_the_cached_warning(cx: &mut TestAppContext) {
    let (handle, desk) = settled_demo(cx);
    let cached = cx
        .update_window(handle, |_, window, cx| {
            desk.update(cx, |desk, cx| {
                Arc::make_mut(&mut desk.snapshot).repos[0].error = Some("unreadable repository".into());
                desk.cached_at = desk.last_update;
                desk.update_fetch_time();
                desk.refresh_queue.request(RefreshKind::Reload, cx.background_executor().now());
                cx.notify();
            });
            window.render_frame(cx);
            let cached = window.find("desk-updated").label().unwrap().to_owned();
            assert!(cached.ends_with(" · cached"));
            cached
        })
        .unwrap();

    advance(cx, 299);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("desk-updated").label(), Some(cached.as_str()));
        assert_ne!(window.find("desk-refresh").disabled(), Some(true));
        assert_eq!(window.simulate_next_frame(cx), 0);
    })
    .unwrap();
    advance(cx, 1);
    for expected in ["Connecting…", "Refreshing…"] {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find("desk-updated").label(), Some(expected));
            assert_eq!(window.find("desk-refresh").disabled(), Some(true));
            assert_eq!(window.simulate_next_frame(cx), 0, "the toolbar spinner must not request every frame");
        })
        .unwrap();
        let renders = cx.read(|cx| desk.read(cx).activity_renders());
        advance(cx, 40);
        assert_eq!(cx.read(|cx| desk.read(cx).activity_renders()), renders);
        advance(cx, 40);
        assert_eq!(cx.read(|cx| desk.read(cx).activity_renders()), renders + 1, "the spinner should animate on its timer");
        cx.update_window(handle, |_, _, cx| {
            desk.update(cx, |desk, cx| {
                let now = cx.background_executor().now();
                if expected == "Connecting…" {
                    desk.refresh_queue.request(RefreshKind::Fetch, now);
                }
                desk.refresh_queue.complete(now);
                cx.notify();
            });
        })
        .unwrap();
    }
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("desk-updated").label(), Some(cached.as_str()));
        assert_ne!(window.find("desk-refresh").disabled(), Some(true));
        let desk = desk.read(cx);
        let mut label = desk.render_updated(desk.refresh_queue.shown(cx.background_executor().now()), cx);
        assert_eq!(label.style().text.color, Some(cx.theme().warning));
    })
    .unwrap();
}

#[gpui_kit::test]
fn activity_and_fetch_share_one_wake_and_stop_when_idle(cx: &mut TestAppContext) {
    use std::{cell::Cell, rc::Rc};
    let (handle, desk) = settled_demo(cx);
    let (release, pause) = smol::channel::bounded(1);
    cx.update_window(handle, |_, window, cx| {
        desk.update(cx, |desk, cx| {
            desk.menus.pause_local_reply = Some(pause);
            desk.enqueue_local_task(
                menus::LocalAction::new(Target::Repo { repo: "shop".into() }, model::Lane::Free, "test.local", "Local action"),
                |_, _| Ok(|| Ok(())),
                |_, _, _, _| {},
                window,
                cx,
            );
            desk.refresh_queue.request(RefreshKind::Fetch, cx.background_executor().now());
        });
        window.render_frame(cx);
    })
    .unwrap();
    cx.run_until_parked();
    let wakes = Rc::new(Cell::new(0));
    let _watch = cx.update(|cx| {
        let wakes = wakes.clone();
        cx.observe(&desk, move |_, _| wakes.set(wakes.get() + 1))
    });
    advance(cx, 299);
    assert_eq!(wakes.get(), 0);
    advance(cx, 1);
    assert_eq!(wakes.get(), 1);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("desk-updated").label(), Some("Refreshing…"));
        window.find("footer-open-activity");
        desk.update(cx, |desk, cx| {
            desk.refresh_queue.complete(cx.background_executor().now());
            cx.notify();
        });
    })
    .unwrap();
    release.try_send(()).unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("footer-open-activity").is_none());
        assert!(window.find("desk-updated").label().unwrap().starts_with("Fetched "));
    })
    .unwrap();
    wakes.set(0);
    advance(cx, 60_000);
    assert_eq!(wakes.get(), 0);
}
