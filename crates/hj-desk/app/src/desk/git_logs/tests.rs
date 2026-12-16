use super::*;
use crate::{
    demo::SHOP,
    model::{
        git_logs::{MAX_RUNS, OutputReads, RunScope},
        git_runner::GitRunner,
    },
    tests::{open_demo, wait_for_first_snapshot},
};
use gpui_kit::{AnyWindowHandle, AppContext as _, Entity, ScrollDelta, TestAppContext, point, test::TestWindowExt as _};
use hj_desk_core::{
    git,
    run::{Cmd, GitStream, Runner, StdoutLimit, System},
};
use std::{fs, os::unix::fs::PermissionsExt as _, sync::Arc, thread, time::Instant};

fn demo(cx: &mut TestAppContext) -> (AnyWindowHandle, Entity<HjDesk>, GitLogs) {
    let (handle, desk) = open_demo(cx);
    wait_for_first_snapshot(cx, &desk);
    let logs = cx.read(|cx| desk.read(cx).session.as_ref().unwrap().backend.git.logs.clone());
    (handle, desk, logs)
}

fn frame(cx: &mut TestAppContext, handle: AnyWindowHandle, act: impl FnOnce(&mut Window, &mut gpui_kit::App)) {
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        act(window, cx);
    })
    .unwrap();
    cx.run_until_parked();
}

fn tick(cx: &mut TestAppContext) {
    cx.run_until_parked();
    cx.executor().advance_clock(BATCH);
    cx.run_until_parked();
}

fn show_git(cx: &mut TestAppContext, handle: AnyWindowHandle, desk: &Entity<HjDesk>) {
    frame(cx, handle, |_, cx| desk.update(cx, |desk, cx| desk.show_activity(cx)));
    frame(cx, handle, |window, cx| {
        let mut tabs = window.within("log-tabs");
        let tab = tabs.find_all_by_role(Role::Tab).into_iter().find(|tab| tab.label().is_some_and(|name| name.starts_with("Git logs"))).unwrap();
        tabs.click(tab.path().last().unwrap().clone(), cx);
    });
}

fn begin(logs: &GitLogs, name: &str, job: Option<u64>, cmd: &Cmd) -> RunId {
    logs.begin(RunScope { desks: vec![name.into()], repo: "shop".into(), cwd: ".".into(), action: job }, cmd)
}

#[gpui_kit::test]
fn git_logs_filters_and_clear_are_scoped_and_reviews_direct_open_keeps_working(cx: &mut TestAppContext) {
    let (handle, desk, logs) = demo(cx);
    logs.clear_completed(SHOP, true);
    let poll = begin(&logs, SHOP, None, &Cmd::new("git").args(["status", "--short"]));
    logs.finish(poll, GitStatus::Exit(0));
    let other = begin(&logs, "Other", Some(1), &Cmd::new("git").arg("push"));
    show_git(cx, handle, &desk);
    frame(cx, handle, |window, cx| {
        window.find("git-logs-panel");
        window.find("git-logs-filter");
        window.find("git-logs-list");
        assert!(window.try_find(format!("git-log-run-{}", poll.0)).is_none());
        assert_eq!(window.find("git-logs-copy").disabled(), Some(true));
        assert_eq!(window.find("git-logs-clear").disabled(), Some(true));
        window.click("git-logs-all", cx);
    });
    frame(cx, handle, |window, cx| {
        window.find(format!("git-log-run-{}", poll.0));
        assert!(window.try_find(format!("git-log-run-{}", other.0)).is_none());
        window.click("git-logs-actions", cx);
    });
    let completed = begin(&logs, SHOP, Some(2), &Cmd::new("git").arg("fetch"));
    logs.finish(completed, GitStatus::Exit(0));
    let running = begin(&logs, SHOP, Some(3), &Cmd::new("git").arg("commit"));
    let out = format!("git-log-output-{}", running.0);
    logs.append(running, GitStream::Stderr, b"\x1b[32mchecking 2%\x1b[0m\rchecking 90%\n");
    logs.append(running, GitStream::Stdout, b"Authorization: Bearer fake-token-not-for-display\n=> Send header: Cook");
    logs.append(running, GitStream::Stdout, b"ie: sid=fixture-cookie-out; mode=dark");
    logs.append(running, GitStream::Stderr, b"<= Recv header: Set-Cookie: sid=fixture-cookie-err; HttpOnly");
    tick(cx);
    frame(cx, handle, |window, cx| {
        window.within("log-tabs").find_by_label("Git logs · 1 running");
        let label = window.find(out.clone());
        let body = label.label().unwrap();
        assert!(body.contains("stderr: checking 90%"));
        assert!(body.contains("Cookie: [redacted]") && body.contains("stderr: <= Recv header: Set-Cookie: [redacted]"));
        assert!(!body.contains("2%") && !body.contains("fake-token-not-for-display") && !body.contains('\x1b'));
        assert!(!body.contains("fixture-cookie") && !body.contains("HttpOnly") && !body.contains("mode=dark"));
        window.click("git-logs-clear", cx);
    });
    frame(cx, handle, |window, cx| {
        assert!(window.try_find(format!("git-log-run-{}", completed.0)).is_none());
        window.find(out.clone());
        assert_eq!(window.find("git-logs-clear").disabled(), Some(true));
        window.click(format!("git-log-run-{}", running.0), cx);
    });
    logs.append(running, GitStream::Stdout, b"\nstill working\n");
    tick(cx);
    frame(cx, handle, |window, cx| {
        assert!(window.try_find(out.clone()).is_none(), "manual collapse survives live updates");
        window.click("git-logs-copy", cx);
        let copied = cx.read_from_clipboard().unwrap().text().unwrap();
        assert!(copied.contains("[redacted]") && copied.contains("still working"));
        assert!(!copied.contains("fake-token-not-for-display") && !copied.contains("fixture-cookie"));
        assert!(copied.contains("Cookie: [redacted]") && copied.contains("stderr: <= Recv header: Set-Cookie: [redacted]"));
        assert!(!copied.contains("HttpOnly") && !copied.contains("mode=dark"));
        window.click(format!("git-log-run-{}", running.0), cx);
    });
    logs.finish(running, GitStatus::Exit(1));
    tick(cx);
    frame(cx, handle, |window, cx| {
        window.find(out);
        assert!(window.find(format!("git-log-run-{}", running.0)).label().unwrap().contains("Exit 1"));
        desk.update(cx, |desk, cx| desk.show_reviews_log(cx));
    });
    frame(cx, handle, |window, _| {
        window.find("reviews-empty");
        assert!(window.try_find("git-logs-panel").is_none());
    });
    cx.simulate_keystrokes(handle, "cmd-l");
    frame(cx, handle, |window, _| assert!(window.try_find("desk-activity").is_none()));
    cx.simulate_keystrokes(handle, "cmd-l");
    frame(cx, handle, |window, _| {
        window.find("reviews-empty");
    });
    assert!(logs.snapshot(SHOP, true).iter().any(|entry| entry.run.id == poll));
    assert!(logs.snapshot("Other", false).iter().any(|entry| entry.run.id == other));
}

#[test]
fn git_running_seconds_are_visual_only_and_only_for_slow_actions() {
    let logs = GitLogs::default();
    begin(&logs, SHOP, Some(7), &Cmd::new("git").arg("commit"));
    let mut run = logs.list(SHOP, false).visible.pop().unwrap();
    run.elapsed = Duration::from_millis(4999);
    assert_eq!(visible_status(&run), "Running");
    run.elapsed = Duration::from_secs(5);
    assert_eq!(visible_status(&run), "Running · 5s");
    assert_eq!(status_text(&run), "Running");
    run.action = None;
    assert_eq!(visible_status(&run), "Running");
}

#[test]
fn cancelled_runs_are_not_failures_and_the_log_cap_cannot_hide_stop() {
    use hj_desk_core::run::CancelToken;

    let logs = GitLogs::default();
    let cmd = Cmd::new("git").arg("fetch");
    let first = begin(&logs, SHOP, Some(1), &cmd);
    for _ in 1..MAX_RUNS {
        begin(&logs, SHOP, None, &cmd);
    }
    let scope = RunScope { desks: vec![SHOP.into()], repo: "shop".into(), cwd: ".".into(), action: Some(2) };
    let stop = CancelToken::default();
    let extra = logs.begin_action(scope, &cmd, stop.clone());
    let live = logs.live();
    let (_, run) = live.latest(2).unwrap();
    assert!(!run.visible(SHOP));
    run.stop.as_ref().unwrap().cancel();
    assert!(stop.is_cancelled());
    logs.finish(extra, GitStatus::Cancelled);
    assert!(logs.live().latest(2).is_none());
    logs.finish(first, GitStatus::Cancelled);
    let run = logs.list(SHOP, false).visible.remove(0);
    assert!(!failed(&run.status));
    assert!(visible_status(&run).starts_with("Cancelled · "));
}

#[test]
fn git_live_keeps_only_active_actions_and_restores_an_overlapping_run() {
    let logs = GitLogs::default();
    let git = Cmd::new("git").arg("status");
    for seq in 0..MAX_RUNS as u64 {
        logs.finish(begin(&logs, SHOP, Some(seq), &git), GitStatus::Exit(0));
    }
    assert_eq!(logs.list(SHOP, false).visible.len(), MAX_RUNS);
    assert!(logs.live() == Default::default());
    let first = begin(&logs, SHOP, Some(7), &git);
    let second = begin(&logs, SHOP, Some(7), &git);
    let before = logs.live();
    logs.set_hook(7, second, Some("pre-commit".into()));
    assert!(before.latest(7).unwrap().1.hook.is_none());
    assert_eq!(logs.live().latest(7).unwrap().1.hook.as_deref(), Some("pre-commit"));
    logs.finish(second, GitStatus::Exit(1));
    assert_eq!(logs.live().latest(7).unwrap().0, first);
    logs.finish(first, GitStatus::Exit(0));
    assert!(logs.live() == Default::default());
}

#[gpui_kit::test]
fn git_logs_prunes_evicted_state_and_keeps_filter_hidden_runs(cx: &mut TestAppContext) {
    let (_, desk, logs) = demo(cx);
    logs.clear_completed(SHOP, true);
    let git = Cmd::new("git").arg("status");
    let old = begin(&logs, SHOP, Some(3), &git);
    let paint = |cx: &mut TestAppContext, all| {
        cx.update(|cx| {
            desk.update(cx, |desk, cx| {
                desk.git_log_view.in_desk(Some(SHOP));
                desk.git_log_view.all = all;
                drop(desk.render_git_logs(cx));
            })
        });
    };
    let keys = |cx: &TestAppContext| {
        cx.read(|cx| {
            let view = &desk.read(cx).git_log_view;
            (view.handles.keys().copied().collect::<Vec<_>>(), view.expanded.keys().copied().collect::<Vec<_>>())
        })
    };
    for _ in 0..20 {
        for _ in 0..30 {
            logs.finish(begin(&logs, SHOP, None, &git), GitStatus::Exit(0));
        }
        paint(cx, true);
    }
    let kept = logs.list(SHOP, true).retained;
    assert_eq!(kept.len(), MAX_RUNS);
    assert_eq!(kept[0], old);
    let (handles, overrides) = keys(cx);
    assert_eq!((handles.len(), overrides.len()), (kept.len(), kept.len()), "600 background runs with an older live Action");
    assert_eq!((handles.as_slice(), overrides.as_slice()), (kept.as_slice(), kept.as_slice()));
    let hidden = *kept.last().unwrap();
    cx.update(|cx| {
        desk.update(cx, |desk, _| {
            desk.git_log_view.expanded.insert(hidden, true);
            desk.git_log_view.selected = Some(hidden);
        })
    });
    paint(cx, false);
    assert_eq!(keys(cx), (kept.clone(), kept));
    cx.read(|cx| assert!(desk.read(cx).git_log_view.expanded[&hidden]));
    logs.clear_completed(SHOP, true);
    paint(cx, false);
    assert_eq!(keys(cx), (vec![old], vec![old]));
    cx.read(|cx| assert_eq!(desk.read(cx).git_log_view.selected, None));
    logs.finish(old, GitStatus::Exit(0));
    logs.clear_completed(SHOP, false);
    paint(cx, false);
    assert_eq!(keys(cx), (vec![], vec![]));
}

#[gpui_kit::test]
fn git_logs_materializes_only_the_requested_output(cx: &mut TestAppContext) {
    let (handle, desk, logs) = demo(cx);
    logs.clear_completed(SHOP, true);
    let body = format!("{}\n", "fixture-".repeat(12)).repeat(240);
    let mut selected = None;
    for _ in 0..MAX_RUNS {
        let id = begin(&logs, SHOP, None, &Cmd::new("git").arg("status"));
        logs.append(id, GitStream::Stdout, body.as_bytes());
        logs.finish(id, GitStatus::Exit(0));
        selected = Some(id);
    }
    show_git(cx, handle, &desk);
    frame(cx, handle, |window, cx| window.click("git-logs-all", cx));
    let measure = |f: &mut dyn FnMut()| {
        let before = logs.output_reads();
        f();
        let after = logs.output_reads();
        OutputReads { runs: after.runs - before.runs, lines: after.lines - before.lines, bytes: after.bytes - before.bytes }
    };
    let draw = measure(&mut || {
        cx.update(|cx| {
            desk.update(cx, |desk, cx| {
                desk.git_log_view.selected = selected;
                drop(desk.render_git_logs(cx));
                cx.notify();
            })
        })
    });
    let copy = measure(&mut || {
        frame(cx, handle, |window, cx| {
            window.click("git-logs-copy", cx);
            assert!(cx.read_from_clipboard().unwrap().text().unwrap().contains(body.trim_end()));
        })
    });
    assert_eq!((draw, copy), (OutputReads::default(), OutputReads { runs: 1, lines: 240, bytes: 240 * 96 }));
}

#[gpui_kit::test]
fn git_logs_follow_only_at_bottom_and_jump_unpins(cx: &mut TestAppContext) {
    let (handle, desk, logs) = demo(cx);
    let id = begin(&logs, SHOP, Some(3), &Cmd::new("git").arg("push"));
    let rows = (0..64).map(|row| format!("hook line {row}\n")).collect::<String>();
    logs.append(id, GitStream::Stdout, rows.as_bytes());
    show_git(cx, handle, &desk);
    frame(cx, handle, |window, cx| {
        assert!(desk.read(cx).git_log_view.at_latest());
        window.scroll("git-logs-list", ScrollDelta::Pixels(point(px(0.), px(115.))), cx);
    });
    let pinned = cx.read(|cx| desk.read(cx).git_log_view.scroll.offset().y);
    for row in 64..82 {
        logs.append(id, GitStream::Stdout, format!("hook line {row}\n").as_bytes());
    }
    tick(cx);
    frame(cx, handle, |window, cx| {
        assert_eq!(desk.read(cx).git_log_view.scroll.offset().y, pinned);
        assert!(!desk.read(cx).git_log_view.at_latest());
        window.click("git-logs-latest", cx);
    });
    frame(cx, handle, |window, cx| {
        assert!(desk.read(cx).git_log_view.at_latest());
        assert!(window.try_find("git-logs-latest").is_none());
    });
    logs.finish(id, GitStatus::Exit(1));
    tick(cx);
    frame(cx, handle, |_, _| {});
    frame(cx, handle, |window, cx| {
        let status = window.find("git-logs-latest-failure");
        assert!(status.label().unwrap().contains("git push · Exit 1"));
        window.scroll("git-logs-list", ScrollDelta::Pixels(point(px(0.), px(100.))), cx);
    });
    frame(cx, handle, |window, _| {
        window.find("git-logs-latest");
        assert!(window.try_find("git-logs-latest-failure").is_none());
    });
}

#[gpui_kit::test]
fn git_logs_show_both_pipes_of_a_held_bounded_read(cx: &mut TestAppContext) {
    let (handle, desk, logs) = demo(cx);
    logs.clear_completed(SHOP, true);
    let checkout = tempfile::tempdir().unwrap();
    let dir = checkout.path();
    let command = |args: &[&str]| {
        git::git(dir).args(args.iter().copied()).clean_env().env("HOME", dir.to_string_lossy()).env("GIT_CONFIG_NOSYSTEM", "1").env("PATH", "/usr/bin:/bin")
    };
    System.run(&command(&["init", "-q", "--template="])).unwrap().ok().unwrap();
    fs::write(
        dir.join("hold-read.sh"),
        br#"printf 'first\nsecond\n'
printf 'read is waiting' >&2
i=0; while test ! -f .git/release-read; do i=$((i+1)); test "$i" -lt 200 || exit 2; sleep 0.05; done
printf 'third\n'
printf ' done\n' >&2
"#,
    )
    .unwrap();

    let mut config = cx.read(|cx| (*desk.read(cx).session.as_ref().unwrap().config).clone());
    config.repos.iter_mut().find(|repo| repo.id == "shop").unwrap().path = dir.to_owned();
    let runner = GitRunner::new(Arc::new(System), &config, logs.clone());
    let read = command(&["-c", "alias.hold-read=!sh ./hold-read.sh", "hold-read"]);
    show_git(cx, handle, &desk);
    frame(cx, handle, |window, cx| window.click("git-logs-all", cx));
    tick(cx);
    let worker = thread::spawn(move || runner.run_bounded(&read, StdoutLimit::Rows(1)).unwrap());
    let release = dir.join(".git/release-read");
    let deadline = Instant::now() + Duration::from_secs(4);
    let id = loop {
        if let Some(run) = logs.snapshot(SHOP, true).into_iter().find(|run| {
            run.run.status == GitStatus::Running
                && run.run.action.is_none()
                && run.lines.iter().any(|line| line.text == "second" && !line.stderr)
                && run.lines.iter().any(|line| line.text == "read is waiting" && line.stderr)
        }) {
            break run.run.id;
        }
        if Instant::now() >= deadline {
            let before_release = logs.snapshot(SHOP, true);
            fs::write(&release, b"").unwrap();
            worker.join().unwrap();
            panic!("bounded Git read did not expose both pipes before release: {before_release:?}");
        }
        thread::sleep(Duration::from_millis(10));
    };

    frame(cx, handle, |window, cx| window.click(format!("git-log-run-{}", id.0), cx));
    frame(cx, handle, |window, _| {
        let output = window.find(format!("git-log-output-{}", id.0));
        assert!(output.label().unwrap().contains("second"));
        assert!(output.label().unwrap().contains("stderr: read is waiting"));
        assert!(!worker.is_finished());
    });

    fs::write(release, b"").unwrap();
    let result = worker.join().unwrap();
    assert_eq!(
        (result.output.code, result.output.stdout.as_str(), result.output.stderr.as_str(), result.cut, result.rows),
        (0, "first\n", "read is waiting done\n", true, 3)
    );
    tick(cx);
    frame(cx, handle, |window, _| {
        let output = window.find(format!("git-log-output-{}", id.0));
        assert!(output.label().unwrap().contains("third"));
        assert!(output.label().unwrap().contains("stderr: read is waiting done"));
        assert!(!output.label().unwrap().contains("[Output truncated]"), "the caller's row cap did not truncate the log");
    });
}

#[gpui_kit::test]
fn git_logs_in_window_show_real_pre_commit_output_before_hook_exit(cx: &mut TestAppContext) {
    let (handle, desk, logs) = demo(cx);
    let checkout = tempfile::tempdir().unwrap();
    let dir = checkout.path();
    let command = |args: &[&str]| {
        git::git(dir).args(args.iter().copied()).clean_env().env("HOME", dir.to_string_lossy()).env("GIT_CONFIG_NOSYSTEM", "1").env("PATH", "/usr/bin:/bin")
    };
    System.run(&command(&["init", "-q", "--template="])).unwrap().ok().unwrap();
    fs::create_dir(dir.join(".git/hooks")).unwrap();
    let hook = dir.join(".git/hooks/pre-commit");
    // Git routes the hook's stdout to its stderr; the core test exercises both pipes.
    fs::write(&hook, b"#!/bin/sh\nprintf 'hook stderr is live\\n' >&2\nprintf 'hook is still running'\ni=0; while test ! -f .git/s169-release; do i=$((i+1)); test \"$i\" -lt 200 || exit 2; sleep 0.05; done\nprintf '\\nhook finished\\n'\n").unwrap();
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o700)).unwrap();
    let mut config = cx.read(|cx| (*desk.read(cx).session.as_ref().unwrap().config).clone());
    config.repos.iter_mut().find(|repo| repo.id == "shop").unwrap().path = dir.to_owned();
    let runner = GitRunner::new(Arc::new(System), &config, logs.clone()).for_action(SHOP.into(), 55);
    // Settle the watcher with an empty queue before an OS thread emits output.
    tick(cx);
    let commit = command(&[
        "-c",
        "user.name=Desk",
        "-c",
        "user.email=desk@example.invalid",
        "-c",
        "commit.gpgsign=false",
        "commit",
        "--allow-empty",
        "-m",
        "Test live hook",
    ]);
    let job = thread::spawn(move || runner.run_action(&commit).unwrap());
    let deadline = Instant::now() + Duration::from_secs(5);
    let id = loop {
        if let Some(run) = logs.snapshot(SHOP, false).into_iter().find(|run| {
            run.run.action == Some(55)
                && run.run.status == GitStatus::Running
                && run.lines.iter().any(|line| line.text == "hook is still running" && line.stderr)
                && run.lines.iter().any(|line| line.text == "hook stderr is live" && line.stderr)
        }) {
            break run.run.id;
        }
        assert!(Instant::now() < deadline, "no pre-commit output arrived while the hook was blocked: {:?}", logs.snapshot(SHOP, false));
        thread::sleep(Duration::from_millis(10));
    };
    show_git(cx, handle, &desk);
    let output = format!("git-log-output-{}", id.0);
    frame(cx, handle, |window, _| {
        let node = window.find(output.clone());
        let label = node.label().unwrap();
        assert!(label.contains("hook is still running") && label.contains("stderr: hook stderr is live"));
        assert!(!label.contains("hook finished"));
        assert!(!job.is_finished());
    });
    fs::write(dir.join(".git/s169-release"), "release").unwrap();
    assert_eq!(job.join().unwrap().code, 0);
    tick(cx);
    frame(cx, handle, |window, _| {
        assert!(window.find(output).label().unwrap().contains("hook finished"));
        assert!(window.find(format!("git-log-run-{}", id.0)).label().unwrap().contains("Exit 0"));
    });
}
