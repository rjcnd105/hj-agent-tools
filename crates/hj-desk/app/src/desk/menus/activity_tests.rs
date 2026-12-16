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
    pub(in crate::desk) fn activity_renders(&self) -> usize {
        self.menus.activity_renders
    }

    pub(in crate::desk) fn seed_activity_rows(&mut self, now: Instant) {
        use hj_desk_core::review::{ScopeKey, Subject};

        // A review can reserve its sequence before an older action starts.
        let mut review = action("Review".into(), now - Duration::from_millis(4900));
        review.target = Target::ReviewScope { subject: Subject { repo: "shop".into(), scope: ScopeKey::Pr(7) }, dirty: false };
        self.menus.running.insert(3, review);
        let mut commit = action("Commit".into(), now - Duration::from_secs(6));
        commit.phases = Arc::from(["Committing".into()]);
        commit.phase = Some(0);
        self.menus.running.insert(7, commit);
        self.menus.pending.push_back(QueuedAction::Local {
            job: Box::new(LocalAction::new(Target::Repo { repo: "shop".into() }, Lane::Repo("shop".into()), "repo.push", "Push · shop")),
            start: Box::new(|_, _, _, _| unreachable!()),
        });
        self.menus.queued_fetches.extend([("pay".into(), "Fetch · pay".into()), ("shop".into(), "Fetch · shop".into())]);
    }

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
fn activity_rows_precede_history_and_open_the_live_git_run(cx: &mut TestAppContext) {
    let (handle, desk) = open_demo(cx);
    wait_for_first_snapshot(cx, &desk);
    cx.update_window(handle, |_, window, cx| {
        let logs = desk.update(cx, |desk, cx| {
            desk.seed_activity_rows(cx.background_executor().now());
            for ix in 0..500 {
                desk.menus.activity.push_back(ActivityLine { time: "14:02".into(), label: "Pull".into(), step: format!("Done {ix}").into(), failure: None });
            }
            cx.notify();
            desk.session.as_ref().unwrap().backend.git.logs.clone()
        });
        window.render_frame(cx);
        assert!(window.try_find("desk-activity").is_none());
        window.click("footer-more-activity", cx);
        window.render_frame(cx);
        // The newer row reaches 5 s before the oldest one reaches 7 s.
        let next = desk.read(cx).menus.activity_clock.as_ref().unwrap().0;
        assert_eq!(next, cx.background_executor().now() + Duration::from_millis(100));
        let log = window.within("menu-activity-log");
        let first = log.find_by_label("Commit · shop");
        let top = first.bounds().top();
        for (index, label) in ["Commit · shop", "Review · shop", "Push · shop", "Fetch · pay", "Fetch · shop"].into_iter().enumerate() {
            let row = log.find_by_label(label);
            assert_eq!(row.bounds().top(), top + px(24. * index as f32));
            assert_eq!(row.bounds().size.height, px(24.));
        }
        log.find_by_label("Committing");
        let labels = log.find_all_by_role(Role::Label);
        assert_eq!(labels.iter().filter(|row| row.label() == Some("Queued")).count(), 3);
        let history = labels.iter().filter(|row| row.label().is_some_and(|s| s.starts_with("Done "))).count();
        assert!((1..=3).contains(&history));
        assert!(log.find_by_label("Done 0").bounds().top() >= top + px(120.));
        assert!(texts(window).iter().any(|t| t.path().starts_with(first.path()) && t.text() == "6s"));

        desk.read(cx).menus.activity_scroll.scroll_to_bottom();
        window.render_frame(cx);
        window.within("menu-activity-log").find_by_label("Done 499");
        assert!(window.try_find("activity-running-7").is_none());
        window.click("footer-more-activity", cx);

        let scope = RunScope { desks: vec![SHOP.into()], repo: "shop".into(), cwd: ".".into(), action: Some(7) };
        let run = logs.begin(scope, &Cmd::new("git").arg("commit"));
        logs.set_hook(7, run, Some(Arc::from("pre-commit")));
        window.render_frame(cx);
        window.within("menu-activity-log").find_by_label("pre-commit");
        window.click("activity-running-7", cx);
        window.render_frame(cx);
        window.find(format!("git-log-output-{}", run.0));
        logs.finish(run, GitStatus::Exit(0));
    })
    .unwrap();
}

#[gpui_kit::test]
fn stopping_a_live_command_waits_for_exit_then_releases_the_lane(cx: &mut TestAppContext) {
    use crate::model::git_runner::GitRunner;
    use hj_desk_core::run::{GitStream, Output};

    // GPUI's test executor runs synchronous workers to completion. Hold the
    // command on a real thread so both surfaces can be used before it exits.
    struct Held(smol::channel::Sender<()>, smol::channel::Receiver<()>);
    impl Runner for Held {
        fn run(&self, _: &Cmd) -> Result<Output> {
            panic!("the action used the background deadline")
        }
        fn run_cancellable(&self, _: &Cmd, stop: &CancelToken, _: &(dyn Fn(GitStream, &[u8]) + Sync)) -> Result<Output> {
            self.0.send_blocking(())?;
            self.1.recv_blocking()?;
            stop.check()?;
            panic!("the action was not stopped")
        }
    }

    let (handle, desk) = open_demo(cx);
    wait_for_first_snapshot(cx, &desk);
    cx.simulate_window_resize(handle, size(px(1100.), px(640.)));
    for (footer, script) in [(true, false), (false, false), (false, true)] {
        let (started, ready) = smol::channel::bounded(1);
        let (release, hold) = smol::channel::bounded(1);
        let (seq, backend, git) = cx
            .update_window(handle, |_, window, cx| {
                desk.update(cx, |desk, cx| {
                    let (_, seq) = desk.reserve_git_action();
                    let job = action("Fetch all remotes ".repeat(32).into(), cx.background_executor().now());
                    desk.menus.running.insert(seq, job);
                    desk.enqueue_local_task(
                        LocalAction::new(Target::Repo { repo: "shop".into() }, Lane::Repo("shop".into()), "next", "Next"),
                        |_, _| Ok(|| Ok(())),
                        |_, _, _, _| {},
                        window,
                        cx,
                    );
                    let session = desk.session.as_ref().unwrap();
                    let git = GitRunner::new(Arc::new(Held(started, hold)), &session.config, session.backend.git.logs.clone()).for_action(SHOP.into(), seq);
                    (seq, session.backend.clone(), git)
                })
            })
            .unwrap();
        let logs = backend.git.logs.clone();
        let worker = std::thread::spawn(move || {
            let first = if script {
                Step::GenerateMessage { cmd: Cmd::new("sh").args(["-c", "private script"]), key_prefix: String::new() }
            } else {
                Step::Run(Cmd::new("git").arg("fetch"))
            };
            let steps = [first, Step::View(ViewOp::Reveal("main".into()))];
            exec::run(&steps, &backend.services_with(&git))
        });
        ready.recv_blocking().unwrap();
        let run = logs.live().latest(seq).unwrap().0;
        let row = format!("activity-stop-{seq}");
        advance(cx, 299);
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find("footer-stop-activity").is_none());
        })
        .unwrap();
        advance(cx, 1);
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            // Open each tab directly: switching tabs animates the tab indicator.
            let open = if script {
                "footer-open-activity"
            } else if footer {
                "footer-open-git-log"
            } else {
                "footer-more-activity"
            };
            window.click(open, cx);
            window.render_frame(cx);
            window.simulate_next_frame(cx);
            window.render_frame(cx);
            if footer {
                window.find(format!("git-log-output-{}", run.0));
            } else {
                assert_eq!(window.find(row.clone()).label(), Some("Stop"));
            }
            assert_eq!(window.find("footer-stop-activity").label(), Some("Stop"));
            assert_eq!(window.simulate_next_frame(cx), 0);
            window.click(if footer { "footer-stop-activity".to_owned() } else { row.clone() }, cx);
            window.render_frame(cx);
            for id in std::iter::once("footer-stop-activity").chain((!footer).then_some(row.as_str())) {
                let stop = window.find(id.to_owned());
                assert_eq!(stop.label(), Some("Stopping…"));
                assert_eq!(stop.disabled(), Some(true));
            }
            let updated = window.find("desk-updated");
            assert!(updated.visible() && updated.bounds().right() <= px(1100.));
            assert!(window.find("footer-more-activity").bounds().right() < updated.bounds().left());
            assert_eq!(desk.read(cx).menus.pending.len(), 1);
            window.simulate_next_frame(cx);
            window.render_frame(cx);
            assert_eq!(window.simulate_next_frame(cx), 0);
        })
        .unwrap();
        release.try_send(()).unwrap();
        let report = worker.join().unwrap();
        assert!(report.cancelled && report.views.is_empty());
        assert!(logs.live().latest(seq).is_none());
        let listed = logs.list(SHOP, true).visible.into_iter().find(|entry| entry.id == run);
        assert_eq!(listed.map(|entry| entry.status), (!script).then_some(GitStatus::Cancelled));
        cx.update_window(handle, |_, window, cx| {
            desk.update(cx, |desk, cx| {
                let completion = ActionCompletion { sync: None, fetch_forge: false, view_repo: None, success_toast: true, on_done: None };
                desk.finish_action(seq, report, completion, window, cx);
                assert!(desk.menus.pending.is_empty());
                assert_eq!(desk.menus.running.values().next().unwrap().action, "next");
                let latest = desk.menus.activity.front().unwrap();
                assert!(latest.step == "Cancelled" && latest.failure.is_none());
            });
            window.render_frame(cx);
            assert!(window.try_find("footer-stop-activity").is_none());
            assert!(window.try_find(row).is_none());
            assert!(window.try_find("action-toast-message").is_none());
            window.press("cmd-l", cx);
        })
        .unwrap();
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert!(desk.read(cx).menus.activity_clock.is_none());
            assert!(desk.read(cx).activities().next().is_none());
        })
        .unwrap();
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
        window.simulate_next_frame(cx);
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
            if expected_wakes > 0 && window.try_find("desk-activity").is_none() {
                window.click("footer-open-activity", cx);
                window.render_frame(cx);
                // Opening the drawer schedules one-shot layout callbacks.
                window.simulate_next_frame(cx);
                window.render_frame(cx);
            }
            if expected_wakes > 0 {
                assert_eq!(window.find("activity-running-1").label(), Some("Fetch · shop"));
                assert_eq!(window.simulate_next_frame(cx), 0);
            }
            for id in ["footer-activity-time", "activity-elapsed"] {
                assert_eq!(window.try_find(id).is_some(), seconds > 0);
                if seconds > 0 {
                    assert_eq!(window.find("footer-open-activity").label(), Some("Fetch · shop"));
                    let time = window.find(id);
                    assert!(texts(window).iter().any(|t| t.path().starts_with(time.path()) && t.text() == format!("{seconds}s")));
                }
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
            let desk = desk.read(cx);
            assert!(desk.menus.activity_clock.is_none());
            desk.activity_renders()
        })
        .unwrap();
    advance(cx, 60_000);
    cx.read(|cx| {
        let desk = desk.read(cx);
        assert_eq!(desk.activity_renders(), renders);
        assert_eq!(desk.menus.activity_wakes, 7);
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
