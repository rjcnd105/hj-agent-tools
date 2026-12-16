use super::*;
use crate::demo::{DemoRunner, MAIL, PAGING};
use gpui_kit::{
    AnyWindowHandle, Entity, TestAppContext,
    test::{TestQueryExt as _, TestWindowExt as _},
};
use serde_json::json;
use std::sync::Arc;

fn demo(cx: &mut TestAppContext) -> (AnyWindowHandle, Entity<HjDesk>, Arc<DemoRunner>) {
    let (handle, desk) = crate::tests::open_demo(cx);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    cx.run_until_parked();
    let runner = cx.read(|cx| desk.read(cx).session.as_ref().unwrap().backend.demo_runner.as_ref().unwrap().clone());
    (handle, desk, runner)
}

fn frame(cx: &mut TestAppContext, handle: AnyWindowHandle, select: impl FnOnce(&mut Window, &mut gpui_kit::App)) {
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        select(window, cx);
    })
    .unwrap();
    cx.run_until_parked();
}

fn choose(desk: &mut HjDesk, target: Target, action_name: &str, window: &mut Window, cx: &mut Context<HjDesk>) {
    let config = &desk.session.as_ref().unwrap().config;
    let item = action::menu(&target, &desk.snapshot.env(config))
        .into_iter()
        .find(|item| item.id.split(':').next() == Some(action_name) && item.disabled.is_none())
        .unwrap();
    desk.invoke(target, &item.id, window, cx);
}

fn review_commit(cx: &mut TestAppContext, handle: AnyWindowHandle, desk: &Entity<HjDesk>) -> Review {
    frame(cx, handle, |window, cx| {
        desk.update(cx, |desk, cx| {
            let sha = desk.snapshot.item("shop", PAGING).unwrap().local.as_ref().unwrap().sha.clone();
            let target = Target::Commit { repo: "shop".into(), sha, subject: "Paging fixture".into(), is_head: false };
            choose(desk, target, "review.start", window, cx);
        });
    });
    cx.read(|cx| desk.read(cx).reviews.entries.values().next().unwrap().record.clone())
}

fn status(runner: &DemoRunner, address: &str, state: &str) {
    runner.emit(json!({"method":"event", "params":{"type":"status", "terminal":address, "data":{"status":{"state":state}}}}));
}

fn worktree(desk: &HjDesk) -> PathBuf {
    desk.snapshot.item("shop", MAIL).unwrap().worktree_path().unwrap().clone()
}

fn saved_review(cx: &TestAppContext, desk: &Entity<HjDesk>, id: &str, time: i64) -> Review {
    let sha = cx.read(|cx| desk.read(cx).snapshot.item("shop", PAGING).unwrap().local.as_ref().unwrap().sha.clone());
    let mut record = Review::queued(
        id.into(),
        Subject { repo: "shop".into(), scope: ScopeKey::Commit(sha.clone()) },
        Revision { base_sha: None, head_sha: Some(sha), draft_digest: None },
        format!("Review {id}"),
        "claude".into(),
        time,
    );
    review::apply_event(&mut record, Event::Starting, time);
    record
}

fn result_file(dir: &Path, id: &str) -> PathBuf {
    review::record_dir(dir, id).unwrap().join(review::RESULT_FILE)
}

#[gpui_kit::test]
fn history_reads_the_result_when_the_owner_opens_a_panel(cx: &mut TestAppContext) {
    let (handle, desk, _) = demo(cx);
    let dir = tempfile::tempdir().unwrap();
    for index in 0..12 {
        let id = format!("saved-{index:02}");
        let mut record = saved_review(cx, &desk, &id, index);
        review::apply_event(&mut record, Event::TerminalGone { result: Some("Verdict: ok") }, index);
        record.save(dir.path()).unwrap();
        fs::write(result_file(dir.path(), &id), "Verdict: ok\n\nBody before the app loaded").unwrap();
    }
    frame(cx, handle, |window, cx| desk.update(cx, |desk, cx| desk.load_reviews(dir.path().to_owned(), window, cx)));
    frame(cx, handle, |window, cx| window.press("cmd-l", cx));
    frame(cx, handle, |window, cx| {
        let tab = window.find_by_label("Reviews");
        window.within("log-tabs").click(tab.path().last().unwrap().clone(), cx);
    });
    frame(cx, handle, |window, _| {
        window.find("review-row-saved-11");
        assert!(window.try_find("diff-review-result").is_none());
    });
    let reads = cx.read(|cx| desk.read(cx).reviews.body_reads.clone());
    assert_eq!(reads.load(Ordering::Relaxed), 0, "startup and listing must not read bodies");
    fs::write(result_file(dir.path(), "saved-11"), "Verdict: ok\n\nBody read on open").unwrap();
    frame(cx, handle, |window, cx| window.click("review-row-saved-11", cx));
    frame(cx, handle, |window, _| {
        assert!(window.find("diff-review-result").label().unwrap().contains("Body read on open"));
        let panel = window.find("diff-review-panel").bounds();
        let header = window.find("diff-review-header").bounds();
        assert_eq!(header.top(), panel.top(), "the review panel leaves its top edge to the split handle");
    });
    fs::write(result_file(dir.path(), "saved-11"), "Verdict: ok\n\nShould not be read on render").unwrap();
    frame(cx, handle, |window, _| assert!(window.find("diff-review-result").label().unwrap().contains("Body read on open")));
    assert_eq!(reads.load(Ordering::Relaxed), 1, "re-rendering an open panel must not reread the file");

    fs::write(result_file(dir.path(), "saved-10"), "Verdict: ok\n\nOld reply was delayed").unwrap();
    let (release, pause) = smol::channel::bounded(1);
    frame(cx, handle, |window, cx| {
        desk.update(cx, |desk, _| desk.reviews.pause_body_read = Some(pause));
        window.click("review-row-saved-10", cx);
    });
    assert_eq!(reads.load(Ordering::Relaxed), 2);
    frame(cx, handle, |window, _| assert_eq!(window.find("diff-review-result").label(), Some("Loading review…")));
    fs::write(result_file(dir.path(), "saved-09"), "Verdict: ok\n\nBody for the selected panel").unwrap();
    frame(cx, handle, |window, cx| window.click("review-row-saved-09", cx));
    let _ = release.try_send(());
    frame(cx, handle, |window, _| assert!(window.find("diff-review-result").label().unwrap().contains("Body for the selected panel")));
    assert_eq!(reads.load(Ordering::Relaxed), 3);
    frame(cx, handle, |window, cx| window.click("diff-review-close", cx));
    cx.read(|cx| assert!(desk.read(cx).reviews.panel.is_none(), "closing the panel must release its cached body"));
}

#[gpui_kit::test]
fn an_unopened_finished_review_reads_only_its_verdict(cx: &mut TestAppContext) {
    let (handle, desk, runner) = demo(cx);
    let review = review_commit(cx, handle, &desk);
    frame(cx, handle, |window, cx| window.click("diff-review-close", cx));
    let (dir, reads) = cx.read(|cx| {
        let state = &desk.read(cx).reviews;
        (state.dir.clone().unwrap(), state.body_reads.clone())
    });
    fs::write(result_file(&dir, &review.id), format!("Verdict: ok\r\n{}", "fixture\n".repeat(512))).unwrap();
    status(&runner, review.terminal.as_deref().unwrap(), "idle");
    cx.run_until_parked();
    cx.read(|cx| assert_eq!(desk.read(cx).reviews.entries[&review.id].record.state, State::Done { verdict: Verdict::Ok }));
    assert_eq!(reads.load(Ordering::Relaxed), 0);
    frame(cx, handle, |window, cx| window.click("diff-review-chip", cx));
    frame(cx, handle, |window, _| assert!(window.find("diff-review-result").label().unwrap().starts_with("Verdict: ok")));
    assert_eq!(reads.load(Ordering::Relaxed), 1);
}

#[gpui_kit::test]
fn startup_recovers_only_unmatched_interrupted_launches(cx: &mut TestAppContext) {
    let (handle, desk, runner) = demo(cx);
    let dir = tempfile::tempdir().unwrap();
    saved_review(cx, &desk, "interrupted", 0).save(dir.path()).unwrap();
    saved_review(cx, &desk, "still-live", 1).save(dir.path()).unwrap();
    let command_count = runner.commands().len();
    frame(cx, handle, |window, cx| {
        desk.update(cx, |desk, cx| {
            desk.review_stream_disconnected();
            desk.load_reviews(dir.path().to_owned(), window, cx);
        });
    });
    cx.read(|cx| assert_eq!(desk.read(cx).review_running_count(), 2, "a stale or unavailable snapshot must not settle an interrupted launch"));
    runner.emit(json!({"seq":1, "terminals":[{
        "address":"live-review", "state":"live", "status":{"app":"claude", "state":"working"},
        "labels":{(herdr::REVIEW_LABEL):"still-live"}
    }]}));
    cx.run_until_parked();
    cx.read(|cx| {
        let desk = desk.read(cx);
        assert!(matches!(desk.reviews.entries["interrupted"].record.state, State::Failed { .. }));
        let live = &desk.reviews.entries["still-live"].record;
        assert_eq!(live.state, State::Running { waiting: false });
        assert_eq!(live.terminal.as_deref(), Some("live-review"));
        assert_eq!(desk.review_running_count(), 1);
    });
    assert!(!runner.commands()[command_count..].iter().any(|cmd| cmd.args.iter().any(|arg| arg.starts_with(herdr::REVIEW_LABEL))));
}

#[gpui_kit::test]
fn review_with_agent_starts_one_labelled_terminal_and_shows_reviewing(cx: &mut TestAppContext) {
    let (handle, desk, runner) = demo(cx);
    frame(cx, handle, |window, cx| window.press("cmd-l", cx));
    frame(cx, handle, |window, cx| {
        let reviews = window.find_by_label("Reviews");
        window.within("log-tabs").click(reviews.path().last().unwrap().clone(), cx);
    });
    frame(cx, handle, |window, _| {
        window.find("reviews-empty");
    });
    let review = review_commit(cx, handle, &desk);
    assert!(review.owns_worktree);
    assert!(review.folder.as_ref().unwrap().is_dir());
    frame(cx, handle, |window, _| {
        window.within("diff-review-chip").find_by_label("Reviewing");
        window.find(format!("review-row-{}", review.id));
    });
    let commands = runner.commands();
    let label = format!("{}={}", herdr::REVIEW_LABEL, review.id);
    let starts: Vec<_> = commands.iter().filter(|cmd| cmd.args.contains(&label)).collect();
    assert_eq!(starts.len(), 1);
    assert!(starts[0].args.iter().any(|arg| arg == "--bg"));
    assert!(!commands.iter().any(|cmd| cmd.argv().starts_with(&["open", "-b", "dev.herdr.app"]) || cmd.args.iter().any(|arg| arg == "agent.focus")));
    frame(cx, handle, |window, cx| desk.update(cx, |desk, cx| desk.refresh(model::RefreshKind::Keep, window, cx)));
    cx.read(|cx| {
        let desk = desk.read(cx);
        let repo = desk.snapshot.repo_env("shop").unwrap();
        assert!(!repo.worktrees.iter().any(|tree| Some(&tree.path) == review.folder.as_ref()));
        assert!(!desk.snapshot.items.iter().any(|item| item.worktree_path() == review.folder.as_ref()));
    });
}

#[gpui_kit::test]
fn the_result_shows_when_the_agent_goes_idle_and_reviews_row_reopens_it(cx: &mut TestAppContext) {
    let (handle, desk, runner) = demo(cx);
    let before = cx.read(|cx| desk.read(cx).session.as_ref().unwrap().backend.forges["shop"].pull_requests().unwrap());
    let review = review_commit(cx, handle, &desk);
    let terminal = review.terminal.as_deref().unwrap();
    status(&runner, terminal, "idle");
    cx.run_until_parked();
    frame(cx, handle, |window, cx| {
        window.within("diff-review-chip").find_by_label("Findings");
        assert!(window.find("diff-review-result").label().unwrap().contains("the current selection"));
        window.click("diff-review-close", cx);
        window.press("cmd-l", cx);
    });
    frame(cx, handle, |window, cx| {
        let reviews = window.find_by_label("Reviews");
        window.within("log-tabs").click(reviews.path().last().unwrap().clone(), cx);
    });
    frame(cx, handle, |window, cx| {
        assert!(window.try_find("diff-review-result").is_none());
        window.click(format!("review-row-{}", review.id), cx);
    });
    frame(cx, handle, |window, _| {
        window.find("diff-review-result");
    });
    let after = cx.read(|cx| desk.read(cx).session.as_ref().unwrap().backend.forges["shop"].pull_requests().unwrap());
    assert_eq!(before, after, "a review never writes to Forge");
}

#[gpui_kit::test]
fn dismiss_is_disabled_while_the_agent_runs_and_removes_the_worktree_after(cx: &mut TestAppContext) {
    let (handle, desk, runner) = demo(cx);
    let review = review_commit(cx, handle, &desk);
    let folder = review.folder.as_ref().unwrap();
    frame(cx, handle, |window, _| assert_eq!(window.find("diff-review-dismiss").disabled(), Some(true)));
    assert!(folder.is_dir());
    runner.emit(json!({"method":"event", "params":{"type":"removed", "terminal":review.terminal.unwrap()}}));
    cx.run_until_parked();
    frame(cx, handle, |window, cx| {
        assert_ne!(window.find("diff-review-dismiss").disabled(), Some(true), "{:?}", desk.read(cx).reviews.entries.values().next().unwrap().record);
        window.click("diff-review-dismiss", cx);
    });
    assert!(!folder.exists(), "the detached review Worktree should be removed");
    frame(cx, handle, |window, _| assert!(window.try_find("diff-review-panel").is_none()));
}

#[gpui_kit::test]
fn review_activity_follows_launch_time_and_stops_before_the_agent_finishes(cx: &mut TestAppContext) {
    use crate::model::Lane;
    use std::time::Duration;
    let (handle, desk, _) = demo(cx);
    let (start, wait) = smol::channel::bounded(1);
    let (reply, pause) = smol::channel::bounded(1);
    let (finish_local, local) = smol::channel::bounded(1);
    frame(cx, handle, |window, cx| {
        desk.update(cx, |desk, cx| {
            let sha = desk.snapshot.item("shop", PAGING).unwrap().local.as_ref().unwrap().sha.clone();
            let subject = Subject { repo: "shop".into(), scope: ScopeKey::Commit(sha) };
            let agent = desk.session.as_ref().unwrap().config.agents[0].clone();
            desk.reviews.pause_launch_reply = Some((subject.scope.clone(), pause));
            desk.reviews.persist = Some(cx.spawn(async move |_, _| {
                wait.recv().await.unwrap();
            }));
            desk.launch_agent_review(subject, agent, None, window, cx).unwrap();
            // Reserve a higher seq, but actually start this action before the review.
            desk.menus.pause_local_reply = Some(local);
            desk.enqueue_local_task(
                crate::desk::menus::LocalAction::new(Target::Repo { repo: "shop".into() }, Lane::Free, "test.local", "Earlier action"),
                |_, _| Ok(|| Ok(())),
                |_, _, _, _| {},
                window,
                cx,
            );
        })
    });
    cx.executor().advance_clock(Duration::from_millis(20));
    start.try_send(()).unwrap();
    cx.run_until_parked();
    cx.executor().advance_clock(Duration::from_millis(300));
    cx.run_until_parked();
    frame(cx, handle, |window, cx| {
        let desk = desk.read(cx);
        assert_eq!(window.find("footer-open-activity").label(), Some("Earlier action"));
        assert_eq!(window.find("footer-more-activity").label(), Some("+1"));
        assert_eq!(desk.activities().nth(1).unwrap().label, "Starting review · shop");
        desk.check_git_activities();
    });
    finish_local.try_send(()).unwrap();
    cx.run_until_parked();
    frame(cx, handle, |window, cx| window.click("footer-open-reviews", cx));
    frame(cx, handle, |window, _| {
        window.find("menu-reviews-log");
    });
    reply.try_send(()).unwrap();
    cx.run_until_parked();
    frame(cx, handle, |window, cx| {
        let desk = desk.read(cx);
        let review = &desk.reviews.entries.values().next().unwrap().record;
        assert!(matches!(review.state, State::Running { .. }) && review.terminal.is_some());
        assert!(desk.activities().next().is_none());
        assert!(window.try_find("footer-open-reviews").is_none());
    });
}

#[gpui_kit::test]
fn a_failed_review_launch_leaves_no_activity(cx: &mut TestAppContext) {
    let (handle, desk, _) = demo(cx);
    let (reply, pause) = smol::channel::bounded(1);
    frame(cx, handle, |window, cx| {
        desk.update(cx, |desk, cx| {
            let subject = Subject { repo: "shop".into(), scope: ScopeKey::Pr(7) };
            let data = Arc::make_mut(&mut desk.snapshot).repos.iter_mut().find(|repo| repo.id == "shop").unwrap();
            data.prs.iter_mut().find(|pr| pr.id == 7).unwrap().source = "missing-review-branch".into();
            let agent = desk.session.as_ref().unwrap().config.agents[0].clone();
            desk.reviews.pause_launch_reply = Some((subject.scope.clone(), pause));
            desk.launch_agent_review(subject, agent, None, window, cx).unwrap();
        })
    });
    cx.executor().advance_clock(std::time::Duration::from_millis(300));
    cx.run_until_parked();
    frame(cx, handle, |window, cx| {
        window.find("footer-open-reviews");
        desk.read(cx).check_git_activities();
    });
    reply.try_send(()).unwrap();
    cx.run_until_parked();
    frame(cx, handle, |window, cx| {
        let desk = desk.read(cx);
        assert!(matches!(desk.reviews.entries.values().next().unwrap().record.state, State::Failed { .. }));
        assert!(desk.activities().next().is_none());
        assert!(window.try_find("footer-open-reviews").is_none());
    });
}

fn stop_review_git(desk: &mut HjDesk, stop: fn(&hj_desk_core::run::Cmd) -> bool) {
    use crate::model::git_runner::GitRunner;
    use hj_desk_core::run::{CancelToken, Cmd, GitStream, Output, Runner};

    struct StopGit(Arc<DemoRunner>, fn(&Cmd) -> bool);
    impl Runner for StopGit {
        fn run(&self, cmd: &Cmd) -> anyhow::Result<Output> {
            self.0.run(cmd)
        }

        fn run_cancellable(&self, cmd: &Cmd, token: &CancelToken, _: &(dyn Fn(GitStream, &[u8]) + Sync)) -> anyhow::Result<Output> {
            if (self.1)(cmd) {
                token.cancel();
            }
            token.check()?;
            self.run(cmd)
        }
    }
    let session = desk.session.as_mut().unwrap();
    let mut backend = (session.backend.reconnect)(&session.config);
    let runner = StopGit(backend.demo_runner.clone().unwrap(), stop);
    backend.git = Arc::new(GitRunner::new(Arc::new(runner), &session.config, backend.git.logs.clone()));
    session.backend = Arc::new(backend);
}

#[gpui_kit::test]
fn stopped_review_commands_leave_no_running_activity_or_failure_toast(cx: &mut TestAppContext) {
    use crate::model::git_logs::GitStatus;

    let (handle, desk, runner) = demo(cx);
    let review = review_commit(cx, handle, &desk);
    runner.emit(json!({"method":"event", "params":{"type":"removed", "terminal":review.terminal.unwrap()}}));
    cx.run_until_parked();
    frame(cx, handle, |window, cx| {
        desk.update(cx, |desk, cx| {
            stop_review_git(desk, |_| true);
            desk.dismiss_review(&review.id, window, cx);
        });
    });
    frame(cx, handle, |window, cx| {
        let state = desk.read(cx);
        assert!(state.activities().next().is_none());
        assert!(state.reviews.entries.contains_key(&review.id) && review.folder.as_ref().unwrap().exists());
        assert!(window.try_find("menu-action-failed").is_none());
        assert_eq!(window.find("desk-status-message").label(), Some("Removing review · shop — cancelled"));
        desk.update(cx, |desk, cx| {
            let subject = Subject { repo: "shop".into(), scope: ScopeKey::Pr(7) };
            let data = Arc::make_mut(&mut desk.snapshot).repos.iter_mut().find(|repo| repo.id == "shop").unwrap();
            data.prs.iter_mut().find(|pr| pr.id == 7).unwrap().source = "missing-review-branch".into();
            let agent = desk.session.as_ref().unwrap().config.agents[0].clone();
            desk.launch_agent_review(subject, agent, None, window, cx).unwrap();
        });
    });
    frame(cx, handle, |window, cx| {
        let state = desk.read(cx);
        assert!(state.activities().next().is_none());
        let backend = &state.session.as_ref().unwrap().backend;
        assert_eq!(backend.git.logs.list(crate::demo::SHOP, false).visible.iter().filter(|run| run.status == GitStatus::Cancelled).count(), 2);
        assert!(review::load(&backend.state_dir).unwrap().iter().any(|r| r.state == State::Cancelled && r.terminal.is_none()));
        assert!(window.try_find("menu-action-failed").is_none());
        assert_eq!(window.find("desk-status-message").label(), Some("Starting review · shop — cancelled"));
    });
}

#[gpui_kit::test]
fn stopping_prune_after_worktree_removal_allows_dismiss_retry(cx: &mut TestAppContext) {
    let (handle, desk, runner) = demo(cx);
    let review = review_commit(cx, handle, &desk);
    runner.emit(json!({"method":"event", "params":{"type":"removed", "terminal":review.terminal.unwrap()}}));
    cx.run_until_parked();
    frame(cx, handle, |window, cx| {
        desk.update(cx, |desk, cx| {
            stop_review_git(desk, |cmd| cmd.argv().ends_with(&["worktree", "prune"]));
            desk.dismiss_review(&review.id, window, cx);
        });
    });
    let dir = cx.read(|cx| desk.read(cx).session.as_ref().unwrap().backend.state_dir.clone());
    assert!(!review.folder.as_ref().unwrap().exists());
    frame(cx, handle, |window, cx| {
        assert_eq!(window.find("desk-status-message").label(), Some("Removing review · shop — cancelled"));
        let saved = review::load(&dir).unwrap().into_iter().find(|item| item.id == review.id).unwrap();
        let current = &desk.read(cx).reviews.entries[&review.id].record;
        for record in [current, &saved] {
            assert!(!record.owns_worktree && record.folder.is_none());
        }
        desk.update(cx, |desk, cx| desk.dismiss_review(&review.id, window, cx));
    });
    frame(cx, handle, |window, cx| {
        assert!(window.try_find("menu-action-failed").is_none());
        assert!(!desk.read(cx).reviews.entries.contains_key(&review.id));
        assert!(!review::record_dir(&dir, &review.id).unwrap().exists());
    });
}

#[gpui_kit::test]
fn review_removal_releases_activity_after_failure_and_retry(cx: &mut TestAppContext) {
    use hj_desk_core::{git, run::Runner as _};
    let (handle, desk, runner) = demo(cx);
    let review = review_commit(cx, handle, &desk);
    runner.emit(json!({"method":"event", "params":{"type":"removed", "terminal":review.terminal.unwrap()}}));
    cx.run_until_parked();
    let root = cx.read(|cx| desk.read(cx).snapshot.repo_env("shop").unwrap().path.clone());
    let folder = review.folder.unwrap();
    for (command, should_fail) in [("lock", true), ("unlock", false)] {
        runner.run(&git::git(&root).args(["worktree", command]).arg(folder.to_string_lossy())).unwrap().ok().unwrap();
        let (release, wait) = smol::channel::bounded(1);
        frame(cx, handle, |window, cx| {
            desk.update(cx, |desk, cx| {
                desk.reviews.persist = Some(cx.spawn(async move |_, _| {
                    wait.recv().await.unwrap();
                }));
                desk.dismiss_review(&review.id, window, cx);
            })
        });
        cx.executor().advance_clock(std::time::Duration::from_millis(300));
        cx.run_until_parked();
        frame(cx, handle, |window, cx| {
            window.find("footer-open-reviews");
            assert_eq!(desk.read(cx).activities().next().unwrap().label, "Removing review · shop");
        });
        release.try_send(()).unwrap();
        cx.run_until_parked();
        frame(cx, handle, |window, cx| {
            let desk = desk.read(cx);
            assert!(desk.activities().next().is_none());
            assert!(window.try_find("footer-open-reviews").is_none());
            assert_eq!(desk.reviews.entries.contains_key(&review.id), should_fail);
            assert_eq!(folder.exists(), should_fail);
            if should_fail {
                let record = &desk.reviews.entries[&review.id].record;
                assert!(record.owns_worktree && record.folder.as_ref() == Some(&folder));
            }
        });
    }
}

#[gpui_kit::test]
fn commit_with_review_keeps_three_separate_steps(cx: &mut TestAppContext) {
    let (handle, desk, runner) = demo(cx);
    let dir = cx.read(|cx| worktree(desk.read(cx)));
    frame(cx, handle, |window, cx| {
        desk.update(cx, |desk, cx| {
            let subject = Subject { repo: "shop".into(), scope: ScopeKey::Draft(dir.clone()) };
            choose(desk, Target::ReviewScope { subject, dirty: true }, "review.commit", window, cx);
        });
    });
    frame(cx, handle, |window, cx| {
        window.find("detail-review-steps");
        let pane = window.find("changes-pane").bounds();
        for id in [
            "diff-review",
            "diff-commit-review",
            "diff-review-chip",
            "diff-review-goto",
            "diff-review-send",
            "diff-review-copy",
            "diff-review-dismiss",
            "diff-review-close",
        ] {
            let control = window.find(id).bounds();
            assert!(control.left() >= pane.left() && control.right() <= pane.right(), "{id} exceeds the Changes pane: {control:?} vs {pane:?}");
        }
        let work_pane = window.find("work-list").bounds();
        let chip = window.find(format!("work-review-shop-{MAIL}")).bounds();
        assert!(chip.right() <= work_pane.right(), "review chip exceeds the Work list");
        assert_eq!(window.find("detail-push-now").disabled(), Some(true));
        assert!(window.try_find("detail-push").is_none());
        let input = window.find_by_label("Commit summary");
        window.within("detail-summary-input").click(input.path().last().unwrap().clone(), cx);
        window.input(" Review fixture", cx);
        window.click("detail-commit-submit", cx);
    });
    let git_runs = |verb: &str| runner.commands().iter().filter(|cmd| cmd.program == "git" && cmd.args.get(2).is_some_and(|arg| arg == verb)).count();
    assert_eq!(git_runs("commit"), 1);
    assert_eq!(git_runs("push"), 0);
    frame(cx, handle, |window, cx| {
        assert_ne!(window.find("detail-push-now").disabled(), Some(true));
        window.click("detail-push-now", cx);
    });
    assert_eq!(git_runs("push"), 1);
    frame(cx, handle, |window, _| assert!(window.try_find("detail-review-steps").is_none()));
}

#[gpui_kit::test]
fn a_pr_review_tracks_the_same_remote_ref_as_the_changes_view(cx: &mut TestAppContext) {
    let (_, desk, _) = demo(cx);
    desk.update(cx, |desk, _| {
        let source = desk.snapshot.pull_request("shop", 7).unwrap().source.clone();
        let data = Arc::make_mut(&mut desk.snapshot).repos.iter_mut().find(|repo| repo.id == "shop").unwrap();
        let mut upstream = data.branches.iter().find(|branch| branch.name == source).unwrap().clone();
        let reviewed = upstream.sha.clone();
        data.remotes.retain(|remote| remote.name == "origin");
        data.remotes[0].name = "review-upstream".into();
        upstream.name = format!("review-upstream/{source}");
        upstream.kind = hj_desk_core::git::RefKind::Remote { remote: "review-upstream".into() };
        data.branches.push(upstream);
        let mut review = Review::queued(
            "pr-test".into(),
            Subject { repo: "shop".into(), scope: ScopeKey::Pr(7) },
            Revision { base_sha: None, head_sha: Some(reviewed), draft_digest: None },
            "PR #7".into(),
            "claude".into(),
            0,
        );
        review::apply_event(&mut review, Event::Starting, 1);
        assert!(!desk.review_outdated(&review));
        let data = Arc::make_mut(&mut desk.snapshot).repos.iter_mut().find(|repo| repo.id == "shop").unwrap();
        data.branches.last_mut().unwrap().sha = "c".repeat(40);
        assert!(desk.review_outdated(&review), "a different remote tip must make the previous verdict outdated even if the local ref is unchanged");
    });
}

fn check_equal_stat_edit_updates_the_verdict(cx: &mut TestAppContext, compare: bool) {
    let (handle, desk, runner) = demo(cx);
    let dir = cx.read(|cx| worktree(desk.read(cx)));
    let subject = if compare {
        let sha = cx.read(|cx| desk.read(cx).snapshot.item("shop", PAGING).unwrap().local.as_ref().unwrap().sha.clone());
        Subject { repo: "shop".into(), scope: ScopeKey::Compare { old_sha: sha, new: review::CompareHead::Worktree(dir.clone()) } }
    } else {
        Subject { repo: "shop".into(), scope: ScopeKey::Draft(dir.clone()) }
    };
    frame(cx, handle, |window, cx| {
        desk.update(cx, |desk, cx| {
            choose(desk, Target::ReviewScope { subject: subject.clone(), dirty: true }, "review.start", window, cx);
        })
    });
    let terminal = cx.read(|cx| {
        let record = &desk.read(cx).latest_review(&subject).unwrap().record;
        record.terminal.clone().unwrap_or_else(|| panic!("review launch did not return a terminal: {record:?}"))
    });
    status(&runner, &terminal, "idle");
    cx.run_until_parked();
    frame(cx, handle, |window, cx| {
        let chip = window.find("diff-review-chip-state");
        let desk = desk.read(cx);
        let record = &desk.latest_review(&subject).unwrap().record;
        assert_eq!(chip.label(), Some("Findings"), "the unedited review must be current: {record:?}");
    });

    let before = hj_desk_core::diff::draft_stat(runner.as_ref(), &dir).unwrap();
    let path = dir.join("README.md");
    let text = fs::read_to_string(&path).unwrap();
    assert!(text.contains("This is the shop worktree."));
    fs::write(&path, text.replace("This is the shop worktree.", "This is the toys worktree.")).unwrap();
    assert_eq!(hj_desk_core::diff::draft_stat(runner.as_ref(), &dir).unwrap(), before, "the cheap Draft stat cannot see this content-only edit");
    if compare {
        frame(cx, handle, |window, cx| desk.update(cx, |desk, cx| desk.refresh_selected_draft(window, cx)));
    } else {
        frame(cx, handle, |window, cx| desk.update(cx, |desk, cx| desk.refresh(model::RefreshKind::Keep, window, cx)));
    }
    frame(cx, handle, |window, _| {
        window.within("diff-review-chip").find_by_label("Findings · outdated");
        if !compare {
            assert_eq!(window.find(format!("work-review-shop-{MAIL}")).label(), Some("Findings · outdated"));
        }
    });
}

#[gpui_kit::test]
fn changing_the_draft_marks_the_review_outdated(cx: &mut TestAppContext) {
    check_equal_stat_edit_updates_the_verdict(cx, false);
}

#[gpui_kit::test]
fn changing_a_compare_worktree_marks_the_review_outdated(cx: &mut TestAppContext) {
    check_equal_stat_edit_updates_the_verdict(cx, true);
}
