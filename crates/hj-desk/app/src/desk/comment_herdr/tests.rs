use super::*;
use crate::tests::{open_demo, wait_for_first_snapshot};
use gpui_kit::{AnyWindowHandle, TestAppContext, test::TestWindowExt as _};
use hj_desk_core::{
    fixture::{DOCUMENT_KEY, demo_keys},
    run::Cmd,
};
use serde_json::json;
use std::sync::Arc;

fn frame(cx: &mut TestAppContext, handle: AnyWindowHandle, f: impl FnOnce(&mut Window, &mut App)) {
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        f(window, cx);
    })
    .unwrap();
    cx.run_until_parked();
}

fn open(cx: &mut TestAppContext) -> (AnyWindowHandle, Entity<HjDesk>, Arc<crate::demo::DemoRunner>) {
    let (handle, desk) = open_demo(cx);
    wait_for_first_snapshot(cx, &desk);
    let runner = cx.read(|cx| desk.read(cx).session.as_ref().unwrap().backend.demo_runner.clone().unwrap());
    (handle, desk, runner)
}

fn ticket(cx: &mut TestAppContext, handle: AnyWindowHandle, desk: &Entity<HjDesk>, key: &str, comment: &str) {
    frame(cx, handle, |window, cx| {
        desk.update(cx, |desk, cx| {
            assert!(desk.show_ticket_detail(TicketKey::parse(key).unwrap(), None, window, cx));
            desk.reveal_detail_comment(comment.to_owned());
        });
    });
}

fn click_menu(window: &mut Window, cx: &mut App, label: &str) {
    let mut menu = window.within("popup-menu");
    let item = menu.find_by_label(label).path().last().unwrap().clone();
    menu.click(item, cx);
}

fn ticket_state(cx: &TestAppContext, desk: &Entity<HjDesk>, key: &str) -> (Ticket, Vec<Comment>) {
    cx.read(|cx| {
        let key = TicketKey::parse(key).unwrap();
        desk.read(cx).session.as_ref().unwrap().backend.trackers.for_ticket(&key, None).unwrap().ticket_with_comments(&key).unwrap()
    })
}

fn pr_state(cx: &TestAppContext, desk: &Entity<HjDesk>) -> (Vec<PullRequest>, Vec<PrComment>) {
    cx.read(|cx| {
        let forge = &desk.read(cx).session.as_ref().unwrap().backend.forges["pay"];
        (forge.pull_requests().unwrap(), forge.pr_comments(12).unwrap())
    })
}

fn command(commands: &[Cmd], program: &str, verb: &str) -> Cmd {
    let mut hits = commands.iter().filter(|cmd| cmd.program == program && cmd.args.first().is_some_and(|first| first == verb));
    let cmd = hits.next().unwrap_or_else(|| panic!("{program} {verb} did not run")).clone();
    assert!(hits.next().is_none(), "{program} {verb} ran twice");
    assert!(!commands.iter().any(|cmd| matches!(cmd.program.as_str(), "gh" | "acli" | "simple-pr")));
    cmd
}

#[gpui_kit::test]
fn ticket_second_comment_and_custom_request_start_a_team_without_tracker_writes(cx: &mut TestAppContext) {
    let (handle, desk, runner) = open(cx);
    let before = ticket_state(cx, &desk, DOCUMENT_KEY);
    ticket(cx, handle, &desk, DOCUMENT_KEY, "document-2");
    frame(cx, handle, |window, cx| window.click("detail-comment-herdr-document-2", cx));
    frame(cx, handle, |window, cx| {
        assert_eq!(window.find("comment-herdr-context").label(), Some("ABC-1 · Comment by Jun · #2 of 9"));
        assert_eq!(window.find("comment-herdr-range").label(), Some("Description + comments #1–#2"));
        window.input("Explain the staging difference", cx);
        window.click("comment-herdr-team", cx);
    });
    frame(cx, handle, |window, cx| click_menu(window, cx, "Bugfix triage"));
    frame(cx, handle, |window, _| assert_eq!(window.find("comment-herdr-team").label(), Some("Team: Bugfix triage")));
    let offset = runner.commands().len();
    frame(cx, handle, |window, cx| window.click(SUBMIT, cx));
    frame(cx, handle, |window, _| assert!(window.try_find(FORM).is_none()));
    let launch = command(&runner.commands()[offset..], "hc-team", "launch");
    assert_eq!(&launch.args[..4], ["launch", "bugfix-triage", "--no-parent", "--json"]);
    let packet = launch.args[4].strip_prefix("--task=").unwrap();
    assert_eq!(packet, herdr::ticket_comment_context_packet(&before.0, &before.1, 1, "Explain the staging difference"));
    assert!(!packet.contains("The email arrives with the correct account name"));
    assert_eq!(ticket_state(cx, &desk, DOCUMENT_KEY), before);
}

#[gpui_kit::test]
fn ticket_row_menu_sends_to_the_linked_agent_without_force_or_tracker_writes(cx: &mut TestAppContext) {
    let (handle, desk, runner) = open(cx);
    let before = ticket_state(cx, &desk, demo_keys::RESET_MAIL);
    runner.emit(json!({"method":"event","params":{"type":"status","terminal":"demo-agent","data":{"status":{"app":"pi","state":"idle"}}}}));
    cx.run_until_parked();
    ticket(cx, handle, &desk, demo_keys::RESET_MAIL, "1");
    frame(cx, handle, |window, cx| window.right_click("detail-comment-1", cx));
    frame(cx, handle, |window, cx| click_menu(window, cx, "Ask in Herdr…"));
    frame(cx, handle, |window, _| assert_eq!(window.find(TARGET).label(), Some("Send to running agent: Password reset mail · Idle")));
    let offset = runner.commands().len();
    frame(cx, handle, |window, cx| window.click(SUBMIT, cx));
    let send = command(&runner.commands()[offset..], "hc", "send");
    assert_eq!(&send.args[..3], ["send", "--", "demo-agent"]);
    assert_eq!(send.args[3], herdr::ticket_comment_context_packet(&before.0, &before.1, 0, ""));
    assert_eq!(ticket_state(cx, &desk, demo_keys::RESET_MAIL), before);
}

#[gpui_kit::test]
fn pr_inline_comment_starts_a_single_agent_without_forge_writes(cx: &mut TestAppContext) {
    let (handle, desk, runner) = open(cx);
    let before = pr_state(cx, &desk);
    frame(cx, handle, |window, cx| {
        desk.update(cx, |desk, cx| {
            assert!(desk.show_pr_detail("pay".into(), 12, window, cx));
            desk.reveal_detail_comment("retry-inline".into());
        });
    });
    frame(cx, handle, |window, cx| window.click("detail-pr-comment-herdr-retry-inline", cx));
    frame(cx, handle, |window, cx| {
        assert_eq!(window.find("comment-herdr-range").label(), Some("Description + comments #1–#3"));
        let target = window.find("comment-herdr-context");
        assert!(target.label().unwrap().contains("retry-policy-backoff.ts:48"));
        assert_eq!(window.find("comment-herdr-window-note").label(), Some(herdr::PR_COMMENT_WINDOW_NOTE));
        window.click(TARGET, cx);
    });
    frame(cx, handle, |window, cx| click_menu(window, cx, "Start new agent"));
    let offset = runner.commands().len();
    frame(cx, handle, |window, cx| window.click(SUBMIT, cx));
    let commands = runner.commands();
    let packet = commands[offset..]
        .iter()
        .find_map(|cmd| {
            if cmd.program == "herdr-app" && cmd.args.get(1).is_some_and(|verb| verb == "tab.new") {
                let json: serde_json::Value = serde_json::from_str(&cmd.args[2]).unwrap();
                return json["task"].as_str().map(str::to_owned);
            }
            if cmd.program == "hc" && cmd.args.first().is_some_and(|verb| verb == "run") {
                return cmd.args.last().cloned();
            }
            None
        })
        .expect("one local Agent launch with the context packet");
    assert!(packet.contains("PR #12") && packet.contains("retry-policy-backoff.ts:48"));
    assert!(packet.contains(herdr::PR_COMMENT_WINDOW_NOTE));
    assert!(packet.contains("We saw the same provider delivery twice") && packet.contains("I reproduced it"));
    assert_eq!(pr_state(cx, &desk), before);
}

#[gpui_kit::test]
fn ticket_comment_can_send_to_an_agent_on_the_main_checkout(cx: &mut TestAppContext) {
    let (handle, desk, runner) = open(cx);
    let before = ticket_state(cx, &desk, DOCUMENT_KEY);
    ticket(cx, handle, &desk, DOCUMENT_KEY, "document-2");
    let mut label = String::new();
    frame(cx, handle, |window, cx| {
        label = desk.update(cx, |desk, _| running_agents::fixture_main_agent(desk));
        let action = window.find("detail-comment-herdr-document-2");
        assert_eq!(action.description(), Some("Ask in Herdr"));
        assert_eq!(action.label(), Some(ACTION_HELP));
        assert_eq!(action.bounds().size.width, action.bounds().size.height);
        window.click("detail-comment-herdr-document-2", cx);
    });
    let offset = runner.commands().len();
    frame(cx, handle, |window, cx| window.click(TARGET, cx));
    frame(cx, handle, |window, cx| click_menu(window, cx, &label));
    assert_eq!(runner.commands().len(), offset, "listing destinations uses only the Snapshot");
    frame(cx, handle, |window, cx| {
        assert_eq!(window.find(TARGET).label(), Some("Send to running agent: Main checkout agent · Idle"));
        window.click(SUBMIT, cx);
    });
    let send = command(&runner.commands()[offset..], "hc", "send");
    assert_eq!(&send.args[..3], ["send", "--", "demo-main-agent"]);
    assert_eq!(send.args[3], herdr::ticket_comment_context_packet(&before.0, &before.1, 1, ""));
    assert_eq!(ticket_state(cx, &desk, DOCUMENT_KEY), before);
}

#[gpui_kit::test]
fn comment_can_send_to_other_herdr_with_no_configured_repository(cx: &mut TestAppContext) {
    let (mut config, backend) = crate::demo::build().unwrap();
    config.desk_mut(crate::demo::SHOP).unwrap().repos.clear();
    let runner = backend.demo_runner.as_ref().unwrap().clone();
    let (handle, desk) = super::super::cache_tests::open_with(cx, config, backend, std::time::Duration::ZERO);
    wait_for_first_snapshot(cx, &desk);
    ticket(cx, handle, &desk, DOCUMENT_KEY, "document-2");
    let label = cx.read(|cx| {
        let desk = desk.read(cx);
        let terminal = desk.snapshot.terminals.iter().find(|terminal| terminal.address == "demo-try").unwrap();
        format!("Refund experiment · Idle · codex · Other Herdr · {}", terminal.cwd.as_ref().unwrap().display())
    });
    frame(cx, handle, |window, cx| window.click("detail-comment-herdr-document-2", cx));
    frame(cx, handle, |window, cx| {
        assert_eq!(window.find(TARGET).label(), Some("Choose a running agent"));
        assert_eq!(window.find(SUBMIT).disabled(), Some(true));
        window.click(TARGET, cx);
    });
    frame(cx, handle, |window, cx| click_menu(window, cx, &label));
    let offset = runner.commands().len();
    frame(cx, handle, |window, cx| window.click(SUBMIT, cx));
    let send = command(&runner.commands()[offset..], "hc", "send");
    assert_eq!(&send.args[..3], ["send", "--", "demo-try"]);
    assert!(send.args[3].contains("[Target comment] Comment #2"));
}

#[gpui_kit::test]
fn summary_comment_menu_resolves_the_thread_before_offering_to_send(cx: &mut TestAppContext) {
    let (handle, _desk, runner) = open(cx);
    frame(cx, handle, |window, cx| {
        let row = window
            .within("summary-pane")
            .find_all_by_role(Role::ListItem)
            .into_iter()
            .find(|row| row.label().is_some_and(|label| label.contains("retry-policy-backoff.ts:48")))
            .unwrap();
        window.right_click(row.path().last().unwrap().clone(), cx);
    });
    frame(cx, handle, |window, cx| click_menu(window, cx, "Ask in Herdr…"));
    frame(cx, handle, |window, cx| {
        assert_eq!(window.find("comment-herdr-range").label(), Some("Description + comments #1–#3"));
        window.click("comment-herdr-cancel", cx);
    });
    assert!(!runner.commands().iter().any(|cmd| cmd.args.first().is_some_and(|verb| matches!(verb.as_str(), "send" | "launch" | "run"))));
}
