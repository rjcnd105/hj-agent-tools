use super::*;
use crate::{demo::DemoRunner, desk::reviews::Reviews, model};
use gpui_kit::{AnyWindowHandle, Entity, ScrollDelta, TestAppContext, point, px, test::TestWindowExt as _};
use hj_desk_core::herdr;
use serde_json::json;
use std::sync::Arc;

const PRS: [u64; 4] = [7, 5, 4, 3];

fn demo(cx: &mut TestAppContext) -> (AnyWindowHandle, Entity<HjDesk>, Arc<DemoRunner>) {
    let (config, backend) = crate::demo::build_batch_fixture().unwrap();
    let runner = backend.demo_runner.as_ref().unwrap().clone();
    let (handle, desk) = crate::desk::cache_tests::open_with(cx, config, backend, std::time::Duration::ZERO);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    (handle, desk, runner)
}

fn frame(cx: &mut TestAppContext, handle: AnyWindowHandle, act: impl FnOnce(&mut Window, &mut gpui_kit::App)) {
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        act(window, cx);
    })
    .unwrap();
    cx.run_until_parked();
}

fn tick(cx: &mut TestAppContext, handle: AnyWindowHandle, prs: &[u64]) {
    for number in prs {
        frame(cx, handle, |window, cx| window.click(format!("work-pr-check-shop-{number}"), cx));
    }
}

fn start_four(cx: &mut TestAppContext, handle: AnyWindowHandle) {
    tick(cx, handle, &PRS);
    frame(cx, handle, |window, cx| window.click("work-bulk-review", cx));
    frame(cx, handle, |window, cx| window.click("menu-form-submit", cx));
}

fn states(cx: &TestAppContext, desk: &Entity<HjDesk>) -> Vec<Review> {
    cx.read(|cx| desk.read(cx).reviews.entries.values().map(|entry| entry.record.clone()).collect())
}

fn starts(runner: &DemoRunner) -> usize {
    let prefix = format!("{}=", herdr::REVIEW_LABEL);
    runner
        .commands()
        .iter()
        .filter(|cmd| cmd.program == "hc" && cmd.args.first().is_some_and(|verb| verb == "run") && cmd.args.iter().any(|arg| arg.starts_with(&prefix)))
        .count()
}

#[gpui_kit::test]
fn ticking_two_pull_requests_shows_the_bulk_bar(cx: &mut TestAppContext) {
    let (handle, desk, _) = demo(cx);
    tick(cx, handle, &PRS[..2]);
    frame(cx, handle, |window, cx| {
        assert_eq!(window.find("work-bulk-count").label(), Some("2 selected"));
        desk.update(cx, |desk, cx| desk.refresh(model::RefreshKind::Keep, window, cx));
    });
    frame(cx, handle, |window, cx| {
        assert_eq!(window.find("work-bulk-count").label(), Some("2 selected"));
        window.scroll("pr-list", ScrollDelta::Pixels(point(px(0.), px(-500.))), cx);
    });
    frame(cx, handle, |window, cx| window.click("pr-group-Recently closed", cx));
    frame(cx, handle, |window, cx| window.scroll("pr-list", ScrollDelta::Pixels(point(px(0.), px(-500.))), cx));
    frame(cx, handle, |window, cx| {
        assert_eq!(window.find("work-pr-check-shop-6").disabled(), Some(true));
        window.click("work-bulk-clear", cx);
    });
    frame(cx, handle, |window, _| assert!(window.try_find("work-bulk").is_none()));
}

#[gpui_kit::test]
fn the_sheet_names_count_agent_and_cap(cx: &mut TestAppContext) {
    let (handle, desk, _) = demo(cx);
    let first = cx.read(|cx| desk.read(cx).session.as_ref().unwrap().config.agents[0].name.clone());
    tick(cx, handle, &PRS);
    frame(cx, handle, |window, cx| window.click("work-bulk-review", cx));
    frame(cx, handle, |window, _| {
        assert_eq!(window.find("dialog-0").label(), Some("Review 4 pull requests"));
        assert_eq!(window.find("menu-form-submit").label(), Some("Start 4 reviews"));
        let mut form = window.within("menu-form");
        assert_eq!(form.within("menu-field-agent").find_by_label(&first).checked(), Some(true));
        assert!(form.find("menu-form-note").label().unwrap().starts_with("Runs 3 at a time."));
        for id in PRS {
            form.within("menu-form-list").find(format!("menu-review-pr-shop-{id}"));
        }
    });
}

#[gpui_kit::test]
fn four_reviews_start_three_and_queue_one(cx: &mut TestAppContext) {
    let (handle, desk, runner) = demo(cx);
    start_four(cx, handle);
    let records = states(cx, &desk);
    assert_eq!(records.len(), 4);
    assert_eq!(starts(&runner), 3);
    frame(cx, handle, |window, _| {
        assert!(window.try_find("work-bulk").is_none());
        window.find("menu-reviews-log");
        for record in &records {
            let label = if record.state == State::Queued { "Queued" } else { "Reviewing" };
            assert_eq!(window.find(format!("review-state-{}", record.id)).label(), Some(label));
            let ScopeKey::Pr(number) = record.subject.scope else { panic!("expected a PR review") };
            assert_eq!(window.within("pull-requests-pane").find(format!("work-review-shop-pr-{number}")).label(), Some(label));
        }
    });
    let terminal = records.iter().find_map(|record| record.terminal.as_deref()).unwrap();
    runner.emit(json!({"method":"event", "params":{"type":"status", "terminal":terminal, "data":{"status":{"state":"idle"}}}}));
    cx.run_until_parked();
    assert_eq!(starts(&runner), 4, "a Herdr result edge should fill the free slot");
    let after = states(cx, &desk);
    assert_eq!(after.iter().filter(|record| matches!(record.state, State::Running { .. })).count(), 3);
    assert_eq!(after.iter().filter(|record| matches!(record.state, State::Done { .. })).count(), 1);
}

#[gpui_kit::test]
fn a_terminal_removed_before_the_launch_reply_releases_its_slot(cx: &mut TestAppContext) {
    let (handle, desk, runner) = demo(cx);
    let scope = ScopeKey::Pr(5);
    let (release, wait) = smol::channel::bounded(1);
    cx.update(|cx| desk.update(cx, |desk, _| desk.reviews.pause_launch_reply = Some((scope.clone(), wait))));
    start_four(cx, handle);

    let before = states(cx, &desk);
    assert_eq!(starts(&runner), 3);
    assert_eq!(before.iter().filter(|record| matches!(record.state, State::Running { .. })).count(), 3);
    assert_eq!(before.iter().filter(|record| record.state == State::Queued).count(), 1);
    let launching = before.iter().find(|record| record.subject.scope == scope).unwrap();
    assert!(launching.terminal.is_none(), "Desk must still be waiting for the launch reply");
    let address = format!("demo-review-{}", launching.id);
    let has_terminal = |cx: &TestAppContext| cx.read(|cx| desk.read(cx).snapshot.terminals.iter().any(|terminal| terminal.address == address));
    assert!(has_terminal(cx), "Created must arrive first");
    runner.emit(json!({"method":"event", "params":{"type":"removed", "terminal":address}}));
    cx.run_until_parked();
    assert!(!has_terminal(cx), "Remove must be processed before the reply");
    assert_eq!(starts(&runner), 3);

    release.try_send(()).unwrap();
    cx.run_until_parked();
    let after = states(cx, &desk);
    let settled = after.iter().find(|record| record.id == launching.id).unwrap();
    assert!(matches!(settled.state, State::Done { .. }), "the removed terminal must settle: {settled:?}");
    assert!(settled.terminal.is_none());
    assert_eq!(starts(&runner), 4, "the oldest queued review must take the released slot");
    assert_eq!(after.iter().filter(|record| matches!(record.state, State::Running { .. })).count(), 3);
}

#[gpui_kit::test]
fn a_single_review_waits_behind_the_batch_under_the_same_cap(cx: &mut TestAppContext) {
    let (handle, desk, runner) = demo(cx);
    start_four(cx, handle);
    frame(cx, handle, |window, cx| {
        desk.update(cx, |desk, cx| {
            let repo = desk.snapshot.repo_env("shop").unwrap();
            let main = repo.worktrees.iter().find(|tree| tree.is_main).unwrap();
            let subject = Subject { repo: "shop".into(), scope: ScopeKey::Commit(main.sha.clone()) };
            let agent = desk.session.as_ref().unwrap().config.agents[0].clone();
            desk.apply_review_action(hj_desk_core::action::ReviewView::Start { subject, agent, commit: false }, window, cx);
        })
    });
    assert_eq!(starts(&runner), 3);
    let before = states(cx, &desk);
    assert_eq!(before.iter().filter(|record| record.state == State::Queued).count(), 2);
    let terminal = before.iter().find_map(|record| record.terminal.as_deref()).unwrap();
    runner.emit(json!({"method":"event", "params":{"type":"status", "terminal":terminal, "data":{"status":{"state":"idle"}}}}));
    cx.run_until_parked();
    assert_eq!(starts(&runner), 4);
    assert!(states(cx, &desk).iter().any(|record| record.state == State::Queued && matches!(record.subject.scope, ScopeKey::Commit(_))));
}

#[gpui_kit::test]
fn a_failed_fetch_fails_one_review_and_the_rest_go_on(cx: &mut TestAppContext) {
    let (handle, desk, runner) = demo(cx);
    desk.update(cx, |desk, _| {
        let repo = Arc::make_mut(&mut desk.snapshot).repos.iter_mut().find(|repo| repo.id == "shop").unwrap();
        repo.prs.iter_mut().find(|pr| pr.id == 3).unwrap().source = "feature/no-such-review-branch".into();
        desk.rebuild_pull_requests();
    });
    start_four(cx, handle);
    let records = states(cx, &desk);
    assert_eq!(records.iter().filter(|record| matches!(record.state, State::Running { .. })).count(), 3);
    let failed = records.iter().find(|record| matches!(record.state, State::Failed { .. })).unwrap();
    assert_eq!(failed.subject.scope, ScopeKey::Pr(3));
    assert!(matches!(&failed.state, State::Failed { reason } if reason.contains("couldn't find remote ref feature/no-such-review-branch")));
    assert_eq!(starts(&runner), 3);
}

#[gpui_kit::test]
fn quitting_with_a_queued_review_cancels_it(cx: &mut TestAppContext) {
    let (handle, desk, runner) = demo(cx);
    start_four(cx, handle);
    let dir = cx.read(|cx| desk.read(cx).reviews.dir.clone().unwrap());
    let queued = review::load(&dir).unwrap().into_iter().find(|record| record.state == State::Queued).unwrap();
    assert_eq!(starts(&runner), 3);
    frame(cx, handle, |_, cx| desk.update(cx, |desk, cx| desk.cancel_queued_reviews_on_quit(cx).detach()));
    let saved = review::load(&dir).unwrap().into_iter().find(|record| record.id == queued.id).unwrap();
    assert_eq!((saved.state, saved.started_at, saved.terminal), (State::Cancelled, None, None));
    assert_eq!(starts(&runner), 3, "quitting must not start another Agent");
}

#[gpui_kit::test]
fn loading_with_a_queued_review_cancels_it(cx: &mut TestAppContext) {
    let (handle, desk, runner) = demo(cx);
    start_four(cx, handle);
    let dir = cx.read(|cx| desk.read(cx).reviews.dir.clone().unwrap());
    let queued = review::load(&dir).unwrap().into_iter().find(|record| record.state == State::Queued).unwrap();
    assert_eq!(starts(&runner), 3);
    frame(cx, handle, |window, cx| {
        desk.update(cx, |desk, cx| {
            desk.reviews = Reviews::default();
            desk.load_reviews(dir.clone(), window, cx);
        })
    });
    let reloaded = states(cx, &desk).into_iter().find(|record| record.id == queued.id).unwrap();
    assert_eq!((reloaded.state, reloaded.started_at, reloaded.terminal), (State::Cancelled, None, None));
    assert_eq!(review::load(&dir).unwrap().into_iter().find(|record| record.id == queued.id).unwrap().state, State::Cancelled);
    assert_eq!(starts(&runner), 3, "loading records must not start Agents");
}

#[gpui_kit::test]
fn no_forge_write_happens(cx: &mut TestAppContext) {
    let (handle, desk, runner) = demo(cx);
    let pull_requests = |cx: &TestAppContext| cx.read(|cx| desk.read(cx).session.as_ref().unwrap().backend.forges["shop"].pull_requests().unwrap());
    let before = pull_requests(cx);
    start_four(cx, handle);
    assert_eq!(starts(&runner), 3);
    let terminal = states(cx, &desk).into_iter().find_map(|record| record.terminal).unwrap();
    runner.emit(json!({"method":"event", "params":{"type":"removed", "terminal":terminal}}));
    cx.run_until_parked();
    assert_eq!(starts(&runner), 4);
    assert_eq!(pull_requests(cx), before, "approval, comment, merge and decline all change the fake Forge");
}
