use super::*;
use crate::{
    demo::{PAY, SHOP},
    model::git_logs::{GitStatus, RunScope},
    tests::{open_demo, wait_for_first_snapshot},
};
use gpui_kit::{TestAppContext, base::test_support::texts, size, test::TestWindowExt as _};
use hj_desk_core::run::Cmd;

fn advance(cx: &mut TestAppContext, millis: u64) {
    cx.run_until_parked();
    cx.executor().advance_clock(Duration::from_millis(millis));
    cx.run_until_parked();
}

fn action(label: SharedString, started: Instant) -> Running {
    Running::new(Target::Repo { repo: "shop".into() }, "repo.fetch".into(), label, Lane::Repo("shop".into()), Task::ready(()), started)
}

impl HjDesk {
    // DemoRunner finishes Git synchronously. Replay its actual action numbers
    // while the owning launch/fetch is paused before processing the reply.
    pub(in crate::desk) fn check_git_activities(&self) {
        let logs = &self.session.as_ref().unwrap().backend.git.logs;
        let runs = logs.list(SHOP, false).visible;
        assert!(!runs.is_empty());
        let replay = runs
            .into_iter()
            .map(|run| {
                let scope = RunScope { desks: vec![SHOP.into()], repo: run.repo, cwd: run.cwd, action: run.action };
                logs.begin(scope, &Cmd::new("git").arg("status"))
            })
            .collect::<Vec<_>>();
        let ids = self
            .activities()
            .filter_map(|row| match row.state {
                ActivityState::Running { seq, .. } => Some(seq),
                ActivityState::Queued => None,
            })
            .collect::<BTreeSet<_>>();
        for run in logs.list(SHOP, false).visible.iter().filter(|run| run.status == GitStatus::Running) {
            assert!(ids.contains(&run.action.unwrap()), "live Git run without Activity: {run:?}");
        }
        for id in replay {
            logs.finish(id, GitStatus::Exit(0));
        }
    }
}

#[gpui_kit::test]
fn footer_clock_only_wakes_at_visible_boundaries_and_stops_on_completion(cx: &mut TestAppContext) {
    let (handle, desk) = open_demo(cx);
    wait_for_first_snapshot(cx, &desk);
    cx.update_window(handle, |_, window, cx| {
        desk.update(cx, |desk, cx| {
            let job = action("Fetch".into(), cx.background_executor().now());
            desk.menus.running.insert(1, job);
            cx.notify();
        });
        window.render_frame(cx);
        assert!(desk.read(cx).menus.activity_clock.is_some());
    })
    .unwrap();

    for (ms, expected_wakes, seconds) in
        [(299, 0, 0), (1, 1, 0), (4600, 1, 0), (100, 2, 5), (1000, 3, 6), (1000, 4, 7), (1000, 5, 8), (1000, 6, 9), (1000, 7, 10)]
    {
        advance(cx, ms);
        cx.update_window(handle, |_, window, cx| {
            assert_eq!(desk.read(cx).menus.activity_wakes, expected_wakes);
            window.render_frame(cx);
            assert_eq!(window.try_find("footer-open-activity").is_some(), expected_wakes > 0);
            assert_eq!(window.try_find("footer-activity-time").is_some(), seconds > 0);
            if seconds > 0 {
                assert_eq!(window.find("footer-open-activity").label(), Some("Fetch · shop"));
                let time = window.find("footer-activity-time");
                assert!(texts(window).iter().any(|t| t.path().starts_with(time.path()) && t.text() == format!("{seconds}s")));
            }
        })
        .unwrap();
    }
    let renders = cx
        .update_window(handle, |_, window, cx| {
            desk.update(cx, |desk, cx| {
                desk.menus.running.clear();
                cx.notify();
            });
            window.render_frame(cx);
            assert!(window.try_find("footer-open-activity").is_none());
            let menus = &desk.read(cx).menus;
            assert!(menus.activity_clock.is_none());
            menus.activity_renders
        })
        .unwrap();
    advance(cx, 60_000);
    cx.read(|cx| {
        let menus = &desk.read(cx).menus;
        assert_eq!(menus.activity_renders, renders);
        assert_eq!(menus.activity_wakes, 7);
    });
}

#[gpui_kit::test]
fn footer_includes_unprepared_fetches_and_preserves_the_timestamp(cx: &mut TestAppContext) {
    let (handle, desk) = open_demo(cx);
    wait_for_first_snapshot(cx, &desk);
    cx.simulate_window_resize(handle, size(px(1100.), px(640.)));
    cx.update_window(handle, |_, window, cx| {
        desk.update(cx, |desk, cx| {
            let start = cx.background_executor().now() - ELAPSED_AFTER;
            for seq in 0..4 {
                desk.menus.running.insert(seq, action("Fetch all remotes ".repeat(40).into(), start));
            }
            desk.menus.queued_fetches.extend(["one", "two", "three"].map(|repo| (repo.into(), format!("Fetch · {repo}").into())));
            cx.notify();
        });
        window.render_frame(cx);
        let more = window.find("footer-more-activity");
        assert_eq!(more.label(), Some("+6"));
        let updated = window.find("desk-updated");
        assert!(updated.visible() && updated.bounds().right() <= px(1100.));
        assert!(window.find("footer-activity-time").bounds().right() <= more.bounds().left());
        assert!(more.bounds().right() < updated.bounds().left(), "more: {:?}, updated: {:?}", more.bounds(), updated.bounds());
        window.click("footer-more-activity", cx);
        assert!(desk.read(cx).menus.show_activity);
        assert_eq!(desk.read(cx).menus.log_tab, LogTab::Activity);
    })
    .unwrap();
}

#[gpui_kit::test]
fn footer_follows_hook_changes_without_opening_the_drawer_or_animating(cx: &mut TestAppContext) {
    use std::{cell::Cell, rc::Rc};
    let (handle, desk) = open_demo(cx);
    wait_for_first_snapshot(cx, &desk);
    let (logs, run) = cx.update(|cx| {
        desk.update(cx, |desk, cx| {
            let mut job = action("Commit".into(), cx.background_executor().now() - SHOW_AFTER);
            job.phases = Arc::from(["Committing".into(), "Pushing".into()]);
            job.phase = Some(0);
            desk.menus.running.insert(7, job);
            let logs = desk.session.as_ref().unwrap().backend.git.logs.clone();
            let scope = RunScope { desks: vec![SHOP.into()], repo: "shop".into(), cwd: ".".into(), action: Some(7) };
            let run = logs.begin(scope, &Cmd::new("git").arg("commit"));
            cx.notify();
            (logs, run)
        })
    });
    advance(cx, 80);
    // Discard the initial snapshot's one-shot layout callbacks before measuring.
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.simulate_next_frame(cx);
    })
    .unwrap();
    let notified = Rc::new(Cell::new(false));
    let _watch = cx.update(|cx| {
        let notified = notified.clone();
        cx.observe(&desk, move |_, _| notified.set(true))
    });
    for (hook, label) in [(Some("pre-commit"), "pre-commit"), (Some("commit-msg"), "commit-msg"), (None, "Committing")] {
        notified.set(false);
        logs.set_hook(7, run, hook.map(Arc::from));
        advance(cx, 40);
        assert!(notified.get(), "a hook change alone must invalidate the closed drawer's Footer");
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find("footer-activity-detail").label(), Some(label));
            assert!(window.try_find("desk-activity").is_none());
            assert_eq!(window.simulate_next_frame(cx), 0);
        })
        .unwrap();
    }
    cx.update_window(handle, |_, window, cx| {
        window.click("footer-open-git-log", cx);
        window.render_frame(cx);
        window.simulate_next_frame(cx);
        window.render_frame(cx);
        window.find(format!("git-log-run-{}", run.0));
        assert_eq!(window.simulate_next_frame(cx), 0);
        desk.update(cx, |desk, cx| desk.switch_desk(PAY, window, cx));
        window.render_frame(cx);
        assert!(window.try_find("footer-open-git-log").is_none());
        window.click("footer-open-activity", cx);
        assert_eq!(desk.read(cx).menus.log_tab, LogTab::Activity);
    })
    .unwrap();
    logs.finish(run, GitStatus::Exit(0));
}
