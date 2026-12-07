use super::*;
use crate::tests::{open_demo, wait_for_first_snapshot};
use gpui_kit::{TestAppContext, test::TestWindowExt as _};
use hj_desk_core::forge::{MergeStrategy, PrState};
use std::fs;

fn advance(cx: &mut TestAppContext, seconds: u64) {
    cx.executor().advance_clock(Duration::from_secs(seconds));
    cx.run_until_parked();
}

fn backend(cx: &TestAppContext, desk: &Entity<HjDesk>) -> Arc<Backend> {
    cx.read(|cx| desk.read(cx).session.as_ref().unwrap().backend.clone())
}

#[gpui_kit::test]
fn deploy_poll_wakes_at_the_interval_only_while_a_pr_waits(cx: &mut TestAppContext) {
    let (handle, desk) = open_demo(cx);
    wait_for_first_snapshot(cx, &desk);
    let backend = backend(cx, &desk);
    let log = backend.automation_state.with_file_name(demo::SLACK_LOG);
    let count = || fs::read_to_string(&log).unwrap_or_default().lines().count();
    let interval = cx.read(|cx| desk.read(cx).session.as_ref().unwrap().config.poll_interval());
    assert_eq!(count(), 0);
    advance(cx, 1); // Record the baseline once.
    advance(cx, interval * 2);
    assert_eq!(count(), 1, "an open PR does not keep the timer running");

    backend.forges["shop"].merge(7, MergeStrategy::Squash).unwrap();
    cx.update_window(handle, |_, window, cx| window.press("cmd-r", cx)).unwrap();
    cx.run_until_parked();
    advance(cx, interval - 1);
    assert_eq!(count(), 1);
    advance(cx, 1);
    assert_eq!(count(), 2);
    advance(cx, interval);
    assert_eq!(count(), 3, "a missing deploy message keeps the timer armed");

    fs::write(
        backend.automation_state.with_file_name(demo::SLACK_ANSWER),
        r#"{"ok":true,"messages":[{"ts":"1800000100.000100","text":"Deploy finished: shop dev"}]}"#,
    )
    .unwrap();
    advance(cx, interval);
    assert_eq!(count(), 4);
    advance(cx, interval * 2);
    assert_eq!(count(), 4, "handling the deploy disarms the timer");
}

#[gpui_kit::test]
fn deploy_message_moves_the_ticket_on_screen(cx: &mut TestAppContext) {
    let (handle, desk) = open_demo(cx);
    wait_for_first_snapshot(cx, &desk);
    let backend = backend(cx, &desk);
    advance(cx, 1); // Baseline before PR #7 is merged.
    cx.read(|cx| {
        let desk = desk.read(cx);
        assert!(desk.snapshot.item("shop", demo::PAGING).unwrap().prs.iter().any(|pr| pr.id == 7 && pr.state == PrState::Open));
    });
    backend.forges["shop"].merge(7, MergeStrategy::Squash).unwrap();
    fs::write(
        backend.automation_state.with_file_name(demo::SLACK_ANSWER),
        r#"{"ok":true,"messages":[{"ts":"1800000100.000100","text":"Deploy finished: shop dev"}]}"#,
    )
    .unwrap();
    cx.update_window(handle, |_, window, cx| window.press("cmd-r", cx)).unwrap();
    cx.run_until_parked();
    let interval = cx.read(|cx| desk.read(cx).session.as_ref().unwrap().config.poll_interval());
    advance(cx, interval);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.find("tickets-row-ABC-140").bounds().top() > window.find("tickets-group-dev 반영").bounds().top());
        assert!(desk.read(cx).snapshot.item("shop", demo::PAGING).unwrap().prs.iter().any(|pr| pr.id == 7 && pr.state == PrState::Merged));
        window.click("menu-activity-toggle", cx);
        let mut log = window.within("desk-activity");
        let tab = log.find_by_label("Automation");
        log.click(tab.path().last().unwrap().clone(), cx);
        window.render_frame(cx);
        assert_eq!(window.find("automation-ticket-0").label(), Some("ABC-140"));
        assert_eq!(window.find("automation-result-0").label(), Some("moved"));
    })
    .unwrap();
}

#[gpui_kit::test]
fn deploy_problem_appears_in_the_status_bar(cx: &mut TestAppContext) {
    let (handle, desk) = open_demo(cx);
    wait_for_first_snapshot(cx, &desk);
    let backend = backend(cx, &desk);
    fs::write(backend.automation_state.with_file_name(demo::SLACK_ANSWER), r#"{"ok":false,"error":"invalid_auth"}"#).unwrap();
    advance(cx, 1);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let problem = window.find("desk-status-problem");
        assert!(problem.label().unwrap().starts_with("Deploy watch: "));
        assert!(problem.label().unwrap().contains("invalid_auth"));
    })
    .unwrap();
}

#[gpui_kit::test]
fn deploy_poll_stays_off_after_disabling_the_rule(cx: &mut TestAppContext) {
    let (_, desk) = open_demo(cx);
    wait_for_first_snapshot(cx, &desk);
    let backend = backend(cx, &desk);
    let mut config = Config::load(&backend.config_path).unwrap();
    config.desks[0].projects[0].deploys[0].enabled = false;
    config.save(&backend.config_path).unwrap();
    advance(cx, 30);
    cx.read(|cx| assert!(!desk.read(cx).session.as_ref().unwrap().config.desks[0].projects[0].deploys[0].enabled));
    assert!(!backend.automation_state.with_file_name(demo::SLACK_LOG).exists(), "no poll even while the old rules are reloading");
}

#[gpui_kit::test]
fn only_newly_blocked_agents_notify_even_after_a_herdr_read_error(cx: &mut TestAppContext) {
    let (handle, desk) = open_demo(cx);
    wait_for_first_snapshot(cx, &desk);
    cx.update_window(handle, |_, window, cx| {
        assert_eq!(window.notifications(cx).len(), 0);
        let snapshot = desk.read(cx).snapshot.clone();
        let mut terminals = snapshot.terminals.clone();
        let spaces = &snapshot.herdr_spaces;
        let problem = Some("temporary Herdr read failure");
        desk.update(cx, |desk, cx| {
            desk.apply_herdr(&[], spaces, problem, window, cx);
            desk.apply_herdr(&terminals, spaces, None, window, cx);
        });
        assert_eq!(window.notifications(cx).len(), 0, "recovering the same blocked agent does not notify again");
        desk.update(cx, |desk, cx| {
            desk.blocked = None;
            desk.apply_herdr(&[], spaces, problem, window, cx);
            assert!(desk.blocked.is_none(), "a failed first read cannot establish a baseline");
            desk.apply_herdr(&terminals, spaces, None, window, cx);
        });
        assert_eq!(window.notifications(cx).len(), 0, "the first successful read establishes the baseline silently");
        let mut other = terminals.iter().find(|terminal| terminal.address == "demo-agent").unwrap().clone();
        other.address = "new-blocked-agent".into();
        terminals.push(other);
        desk.update(cx, |desk, cx| desk.apply_herdr(&terminals, spaces, None, window, cx));
        assert_eq!(window.notifications(cx).len(), 1);
        desk.update(cx, |desk, cx| desk.apply_herdr(&terminals, spaces, None, window, cx));
        assert_eq!(window.notifications(cx).len(), 1);
    })
    .unwrap();
}
