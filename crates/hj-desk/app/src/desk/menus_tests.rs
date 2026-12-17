use super::*;
use crate::demo::{MAIL, PAGING, PAY, SHOP};
use gpui_kit::{
    AnyWindowHandle, ScrollDelta, TestAppContext, point,
    test::{TestAppContextExt as _, TestQueryExt as _, TestWindowExt as _},
};
use hj_desk_core::{
    config::{Config, DeployRule, Project},
    forge::MergeStrategy,
    git::RefKind,
};
use std::time::Duration;

#[path = "menus/sync_tests.rs"]
mod sync_tests;

#[gpui_kit::test]
fn git_logs_footer_opens_the_displayed_job_and_restores_focus(cx: &mut TestAppContext) {
    use crate::model::git_logs::{GitStatus, RunScope};
    use hj_desk_core::run::Cmd;

    let (handle, desk) = crate::tests::open_demo(cx);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    cx.update_window(handle, |_, window, cx| {
        let (logs, repo) = desk.update(cx, |desk, cx| {
            for (seq, repo, age_ms) in [(20, "shop", 300), (21, "pay", 299)] {
                desk.menus.running.insert(
                    seq,
                    Running::new(
                        Target::Repo { repo: repo.into() },
                        "changes.commit".into(),
                        "Commit…".into(),
                        Lane::Repo(repo.into()),
                        Task::ready(()),
                        cx.background_executor().now() - Duration::from_millis(age_ms),
                    ),
                );
            }
            cx.notify();
            (desk.session.as_ref().unwrap().backend.git.logs.clone(), desk.desk().unwrap().name.clone())
        });
        let start = |action| logs.begin(RunScope { desks: vec![repo.clone()], repo: "shop".into(), cwd: ".".into(), action }, &Cmd::new("git").arg("commit"));
        let matching = start(Some(20));
        let other = start(Some(21));
        let poll = start(None);
        window.render_frame(cx);
        assert!(window.try_find("git-logs-panel").is_none());
        let footer = window.find("footer-open-git-log");
        assert_eq!(footer.label(), Some("Show Git logs for Commit in shop"));
        window.click("footer-open-git-log", cx);
        window.render_frame(cx);
        window.within("log-tabs").find_by_label("Git logs · 2 running");
        window.find(format!("git-log-output-{}", matching.0));
        assert!(window.try_find(format!("git-log-run-{}", poll.0)).is_none());
        assert!(desk.read(cx).menus.log_focus.as_ref().unwrap().contains_focused(window, cx));
        window.press("cmd-l", cx);
        window.render_frame(cx);
        assert!(window.try_find("git-logs-panel").is_none());
        assert!(desk.read(cx).git_log_view.footer.as_ref().unwrap().is_focused(window));
        window.press("space", cx);
        window.render_frame(cx);
        window.find(format!("git-log-output-{}", matching.0));
        logs.finish(matching, GitStatus::Exit(0));
        // A different running Git command must not take over this button.
        window.render_frame(cx);
        assert!(window.try_find("footer-open-git-log").is_none());
        // The next Git action is now first but its button is still hidden.
        desk.update(cx, |desk, cx| {
            desk.menus.running.remove(&20);
            cx.notify();
        });
        window.render_frame(cx);
        assert!(window.try_find("footer-open-git-log").is_none());
        window.press("cmd-l", cx);
        assert!(desk.read(cx).work.focus.is_focused(window));
        logs.finish(other, GitStatus::Exit(0));
        logs.finish(poll, GitStatus::Exit(0));
    })
    .unwrap();
}

#[gpui_kit::test]
fn create_pull_request_form_prefills_the_cached_ticket_title(cx: &mut TestAppContext) {
    let (handle, desk) = crate::tests::open_demo(cx);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.click("tickets-row-ABC-136", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("detail-ticket-title").label(), Some("Password reset mail links to staging"));
        desk.update(cx, |desk, cx| {
            let target = model::target(&model::Row::Item { repo: SHOP.to_lowercase(), branch: MAIL.into() }, &desk.snapshot).unwrap();
            desk.invoke(target, "pr.start", window, cx);
        });
        window.render_frame(cx);
        assert_eq!(window.find("menu-field-title").value(), Some("ABC-136 Password reset mail links to staging"));
    })
    .unwrap();
}

#[gpui_kit::test]
fn create_pull_request_form_reads_the_first_commit_when_the_ticket_is_not_cached(cx: &mut TestAppContext) {
    let (handle, desk) = crate::tests::open_demo(cx);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    let (runner, path) = cx.read(|cx| {
        let desk = desk.read(cx);
        (desk.session.as_ref().unwrap().backend.runner.clone(), desk.snapshot.repo_env("shop").unwrap().path.clone())
    });
    let git = |args: &[&str]| runner.run(&git::git(&path).args(args.iter().copied())).unwrap().ok().unwrap();
    let branch = "fix/ABC-999-absent";
    git(&["switch", "-c", branch, "dev"]);
    git(&["commit", "--allow-empty", "-m", "ABC-999 Repair the invalid path"]);
    let sha = git(&["rev-parse", "HEAD"]).trim().to_owned();
    cx.update_window(handle, |_, window, cx| {
        desk.update(cx, |desk, cx| {
            let target = Target::Branch { repo: "shop".into(), name: branch.into(), kind: RefKind::Local, upstream: None, sha };
            desk.invoke(target, "pr.start", window, cx);
        });
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("menu-field-title").value(), Some("ABC-999 Repair the invalid path"));
    })
    .unwrap();
}

fn open_automation(cx: &mut TestAppContext, handle: AnyWindowHandle) {
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.press("cmd-l", cx);
        window.render_frame(cx);
        let mut log = window.within("desk-activity");
        let tab = log.find_by_label("Automation");
        log.click(tab.path().last().unwrap().clone(), cx);
        window.render_frame(cx);
    })
    .unwrap();
}

#[gpui_kit::test]
fn spacing_first_log_tab_respects_the_activity_row_inset(cx: &mut TestAppContext) {
    let (handle, desk) = crate::tests::open_demo(cx);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    cx.update_window(handle, |_, window, cx| {
        desk.update(cx, |desk, cx| {
            desk.menus.activity.push_back(ActivityLine { time: "09:41:00".into(), label: "Fetch".into(), step: "Done".into(), failure: None });
            desk.show_activity(cx);
        });
        window.render_frame(cx);
        let log = window.within("desk-activity");
        let tab = log.find_by_label("Activity").bounds();
        let row_text = log.find("activity-time").bounds();
        assert!(tab.left() >= row_text.left() - px(1.), "the first tab's underline should start at the activity text inset");
    })
    .unwrap();
}

#[gpui_kit::test]
fn spacing_automation_content_starts_eight_pixels_below_the_tab_bar(cx: &mut TestAppContext) {
    let (handle, desk) = crate::tests::open_demo(cx);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    open_automation(cx, handle);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let tab_bar = window.find("log-tab-strip").bounds();
        let rule = window.find("automation-rule-0").bounds();
        assert_eq!(rule.top() - tab_bar.bottom(), px(8.));
        assert_eq!(rule.size.height, px(24.));
    })
    .unwrap();
}

#[gpui_kit::test]
fn automation_rule_sentence_sits_above_the_empty_log_and_updates_after_save(cx: &mut TestAppContext) {
    let (handle, desk) = crate::tests::open_demo(cx);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    open_automation(cx, handle);
    cx.update_window(handle, |_, window, cx| {
        let rule = window.find("automation-rule-0");
        assert_eq!(rule.label(), Some("When a pull request merges into dev in shop and #C0DEMO says “deploy finished”, move its ABC tickets to dev 반영."));
        assert_eq!(rule.bounds().size.height, px(24.));
        let empty = window.find("automation-empty");
        assert_eq!(empty.label(), Some("Nothing moved yet"));
        assert!(rule.bounds().bottom() <= empty.bounds().top());
        desk.update(cx, |desk, cx| desk.open_settings_for(Some(SHOP.into()), settings::Section::Automation, window, cx));
        window.render_frame(cx);
        const ENABLED: &str = "settings-automation-deploys-0-enabled";
        let viewport = window.find("settings-draft").bounds();
        let enabled = window.find(ENABLED).bounds();
        if enabled.top() < viewport.top() || enabled.bottom() > viewport.bottom() {
            window.scroll("settings-draft", ScrollDelta::Pixels(point(px(0.), viewport.center().y - enabled.center().y)), cx);
            window.render_frame(cx);
        }
        window.click(ENABLED, cx);
        window.render_frame(cx);
        window.click("settings-save", cx);
    })
    .unwrap();
    cx.run_until_parked();
    let path = cx.read(|cx| desk.read(cx).config_path.clone().unwrap());
    assert!(!Config::load(&path).unwrap().project("ABC").unwrap().deploys[0].enabled);
    // Settings writes the file; Desk installs it when the config watcher ticks.
    cx.executor().advance_clock(Duration::from_secs(1));
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        assert!(!window.has_active_dialog(cx));
        window.render_frame(cx);
        assert!(window.try_find("automation-rule-0").is_none());
        assert_eq!(window.find("automation-no-rules").label(), Some("No deploy rule is on in Shop"));
        window.click("log-open-settings", cx);
        window.render_frame(cx);
        assert_eq!(window.find("settings-desk").value(), Some(SHOP));
        assert_eq!(window.find("settings-nav-automation").selected(), Some(true));
        assert!(window.try_find("settings-automation-add-deploy").is_some());
    })
    .unwrap();
}

#[gpui_kit::test]
fn automation_rule_overflow_opens_automation_settings(cx: &mut TestAppContext) {
    let (handle, desk) = crate::tests::open_demo(cx);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    open_automation(cx, handle);
    let path = cx.read(|cx| desk.read(cx).config_path.clone().unwrap());
    let mut config = Config::load(&path).unwrap();
    let deploys = [("C1DEMO", true), ("C2DEMO", true), ("C3DEMO", false)]
        .into_iter()
        .map(|(channel, enabled)| DeployRule {
            channel: channel.into(),
            contains: "deploy finished".into(),
            branch: "dev".into(),
            status: "완료".into(),
            repo: None,
            enabled,
        })
        .collect();
    config.desk_mut(SHOP).unwrap().projects.push(Project { key: "XYZ".into(), tracker: "jira".into(), deploys, ..Project::default() });
    config.save(&path).unwrap();
    cx.update_window(handle, |_, window, cx| desk.update(cx, |desk, cx| desk.refresh(RefreshKind::Reload, window, cx))).unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let first = window.find("automation-rule-0");
        let second = window.find("automation-rule-1");
        let more = window.find("automation-rules-more");
        assert!(first.label().unwrap().contains("#C0DEMO"));
        assert!(second.label().unwrap().contains("#C1DEMO"));
        assert!(second.label().unwrap().contains("its XYZ tickets"));
        assert!(first.bounds().bottom() <= second.bounds().top());
        assert!(second.bounds().right() <= more.bounds().left());
        assert!(more.bounds().top() >= second.bounds().top() && more.bounds().bottom() <= second.bounds().bottom());
        assert!(window.try_find("automation-rule-2").is_none());
        assert_eq!(more.label(), Some("+1 more"));
        window.click("automation-rules-more", cx);
        window.render_frame(cx);
        assert_eq!(window.find("settings-desk").value(), Some(SHOP));
        assert_eq!(window.find("settings-nav-automation").selected(), Some(true));
        assert!(window.try_find("settings-automation-project").is_some());
    })
    .unwrap();
}

#[gpui_kit::test]
fn automation_log_filters_by_desk_while_polling_all_rules(cx: &mut TestAppContext) {
    let (handle, desk) = crate::tests::open_demo(cx);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    open_automation(cx, handle);
    let tab = |cx: &mut TestAppContext, name: &str| {
        cx.update_window(handle, |_, window, cx| desk.update(cx, |desk, cx| desk.switch_desk(name, window, cx))).unwrap();
        cx.run_until_parked();
    };
    let tick = |cx: &mut TestAppContext| {
        cx.executor().advance_clock(Duration::from_secs(1));
        cx.run_until_parked();
    };
    tick(cx); // Establish a baseline before merging the fixture PR.
    let backend = cx.read(|cx| desk.read(cx).session.as_ref().unwrap().backend.clone());
    backend.forges["shop"].merge(7, MergeStrategy::Squash).unwrap();
    cx.update_window(handle, |_, window, cx| window.press("cmd-r", cx)).unwrap();
    cx.run_until_parked();
    let assert_psr_waiting = |cx: &mut TestAppContext| {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            window.within("desk-activity").find_by_label("Automation · 1 waiting");
            window.find("automation-rule-0");
            assert_eq!(window.find("automation-ticket-0").label(), Some("ABC-140"));
            assert_eq!(window.find("automation-result-0").label(), Some("waiting"));
        })
        .unwrap();
    };
    let assert_pay_empty = |cx: &mut TestAppContext| {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            window.within("desk-activity").find_by_label("Automation");
            assert_eq!(window.find("automation-no-rules").label(), Some("No deploy rule is on in Pay"));
            assert!(window.try_find("automation-rule-0").is_none());
            assert!(window.try_find("automation-row-0").is_none());
        })
        .unwrap();
    };
    assert_psr_waiting(cx);
    tab(cx, PAY);
    assert_pay_empty(cx);
    tab(cx, SHOP);
    assert_psr_waiting(cx);
    tab(cx, PAY);
    std::fs::write(
        backend.automation_state.with_file_name(crate::demo::SLACK_ANSWER),
        r#"{"ok":true,"messages":[{"ts":"1800000100.000100","text":"Deploy finished: shop dev"}]}"#,
    )
    .unwrap();
    let interval = cx.read(|cx| desk.read(cx).session.as_ref().unwrap().config.poll_interval());
    cx.executor().advance_clock(Duration::from_secs(interval));
    cx.run_until_parked();
    assert_pay_empty(cx);
    tab(cx, SHOP);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.within("desk-activity").find_by_label("Automation");
        assert_eq!(window.find("automation-ticket-0").label(), Some("ABC-140"));
        assert_eq!(window.find("automation-result-0").label(), Some("moved"));
        assert!(window.try_find("automation-row-1").is_none());
    })
    .unwrap();
}

fn open_bulk_status(cx: &mut TestAppContext, handle: AnyWindowHandle, keys: [&str; 2]) {
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.click(format!("tickets-row-{}", keys[0]), cx);
        window.click_with_modifiers(format!("tickets-row-{}", keys[1]), gpui_kit::Modifiers { platform: true, ..Default::default() }, cx);
        window.click("tickets-bulk-actions", cx);
        window.render_frame(cx);
        let mut menu = window.within("popup-menu");
        let action = menu.find_by_label("Move all to status…");
        menu.click(action.path().last().unwrap().clone(), cx);
    })
    .unwrap();
    cx.run_until_parked();
}

#[gpui_kit::test]
fn bulk_status_uses_project_choices_and_moves_the_selected_tickets(cx: &mut TestAppContext) {
    let (handle, desk) = crate::tests::open_demo(cx);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    open_bulk_status(cx, handle, ["ABC-134", "ABC-135"]);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        for (ix, name) in ["할 일", "진행 중", "리뷰 중", "dev 반영", "완료"].into_iter().enumerate() {
            assert_eq!(window.find(SharedString::from(format!("menu-field-status-{ix}"))).label(), Some(name));
        }
        assert_eq!(window.find("menu-field-status-1").checked(), Some(true));
        let status = window.find("menu-field-status");
        assert_eq!(status.role(), Some(Role::Group));
        assert_eq!(status.label(), Some("ABC status"));
        window.click("menu-field-status-4", cx);
        window.click("menu-form-submit", cx);
    })
    .unwrap();
    cx.run_until_parked();
    let backend = cx.read(|cx| desk.read(cx).session.as_ref().unwrap().backend.clone());
    for key in ["ABC-134", "ABC-135"] {
        assert_eq!(backend.trackers.of("ABC").unwrap().ticket(&TicketKey::parse(key).unwrap()).unwrap().status.name, "완료");
    }
    cx.update_window(handle, |_, window, cx| desk.update(cx, |desk, cx| desk.switch_desk(PAY, window, cx))).unwrap();
    cx.run_until_parked();
    open_bulk_status(cx, handle, ["PAY-21", "PAY-22"]);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        for (ix, name) in ["할 일", "진행 중", "QA", "완료"].into_iter().enumerate() {
            assert_eq!(window.find(SharedString::from(format!("menu-field-status-{ix}"))).label(), Some(name));
        }
        assert!(window.try_find("menu-field-status-4").is_none());
        let status = window.find("menu-field-status");
        assert_eq!(status.role(), Some(Role::Group));
        assert_eq!(status.label(), Some("PAY status"));
    })
    .unwrap();
}

fn pick_start_team(window: &mut Window, cx: &mut gpui_kit::App, id: &str) {
    window.click("menu-field-team", cx);
    let mut menu = window.within("popup-menu");
    let item = menu.find_by_label(id).path().last().unwrap().clone();
    menu.click(item, cx);
}

#[gpui_kit::test]
fn start_form_remembers_the_agent_and_none_disables_task(cx: &mut TestAppContext) {
    let (handle, desk) = super::super::tickets::open_work_start_fixture(cx);
    let open_start = |key: &str, cx: &mut TestAppContext| {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            window.click(format!("tickets-row-{key}"), cx);
        })
        .unwrap();
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            window.click("detail-start-work", cx);
        })
        .unwrap();
        cx.run_until_parked();
    };
    open_start("ABC-1", cx);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("menu-field-team").label(), Some("Team: Select a team…"));
        let agents = window.within("menu-field-agent");
        assert_eq!(agents.find_by_label("claude").checked(), Some(true));
        for id in ["arch-plan-review", "bugfix-triage", "jira-ticket-delivery", "test-and-review", "web-feature-squad"] {
            assert!(agents.try_find_by_label(&format!("Team: {id}")).is_none(), "unexpected flat Team pill: {id}");
        }
        window.click("menu-field-team", cx);
        let mut menu = window.within("popup-menu");
        for id in ["arch-plan-review", "bugfix-triage", "jira-ticket-delivery", "test-and-review", "web-feature-squad"] {
            assert!(menu.find_by_label(id).visible());
        }
        let preset = menu.find_by_label("bugfix-triage").path().last().unwrap().clone();
        menu.click(preset, cx);
        assert_eq!(window.find("menu-field-team").checked(), Some(true));
        assert_eq!(window.within("menu-field-agent").find_by_label("claude").checked(), Some(false));
        window.click("menu-form-submit", cx);
    })
    .unwrap();
    cx.run_until_parked();
    let backend = cx.read(|cx| desk.read(cx).session.as_ref().unwrap().backend.clone());
    assert_eq!(Config::load(&backend.config_path).unwrap().last_start_agent.as_deref(), Some("preset:bugfix-triage"));
    let commands = backend.demo_runner.as_ref().unwrap().commands();
    let teams: Vec<_> = commands.iter().filter(|cmd| cmd.program == "hj-team").collect();
    assert_eq!(teams.len(), 2, "one preset read per form, then one launch");
    assert_eq!(teams[0].args, ["preset", "list", "--json"]);
    assert_eq!(&teams[1].args[..4], ["launch", "bugfix-triage", "--no-parent", "--json"]);
    assert!(teams[1].args[4].starts_with("--task=Repository: shop\n"));
    let branch = teams[1].args[4].lines().find_map(|line| line.strip_prefix("Branch: ")).unwrap();
    assert!(commands.iter().any(|cmd| {
        cmd.argv() == ["hc", "label", "--", "demo-team-1-dev", "herdr.space=demo-mail", &format!("hj-desk.branch={branch}"), "hj-desk.tickets=ABC-1"]
    }));
    for expected in ["ABC-1: Index the audit timeline", "Retain the source timestamp for every row.", "Cover rows imported from an archive."] {
        assert!(teams[1].args[4].contains(expected), "missing {expected}");
    }

    open_start("ABC-2", cx);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let mut task = window.within("menu-field-task");
        let task_input = task.find_by_label("Task for the agent").path().last().unwrap().clone();
        task.click(task_input.clone(), cx);
        window.input("Run tests.", cx);
        window.render_frame(cx);
        assert_eq!(window.within("menu-field-task").find_by_label("Task for the agent").value(), Some("Run tests."));
        assert_eq!(window.find("menu-field-team").label(), Some("Team: bugfix-triage"));
        assert_eq!(window.find("menu-field-team").checked(), Some(true));
        window.click("menu-field-team", cx);
        assert_eq!(window.within("popup-menu").find_by_label("bugfix-triage").checked(), Some(true));
        window.press("escape", cx);
        let mut agents = window.within("menu-field-agent");
        let none = agents.find_by_label("none").path().last().unwrap().clone();
        agents.click(none, cx);
        window.render_frame(cx);
        assert_eq!(window.find("menu-field-team").label(), Some("Team: Select a team…"));
        assert_eq!(window.within("menu-field-agent").find_by_label("none").checked(), Some(true));
        window.within("menu-field-task").click(task_input, cx);
        window.input("Ignored.", cx);
        window.render_frame(cx);
        assert_eq!(window.within("menu-field-task").find_by_label("Task for the agent").value(), Some("Run tests."));
    })
    .unwrap();
}

fn open_multi_start_fixture(cx: &mut TestAppContext, saved: &[&str]) -> (AnyWindowHandle, Entity<HjDesk>, PathBuf) {
    let (mut config, backend) = crate::demo::build().unwrap();
    config.desk_mut(SHOP).unwrap().repos = vec!["pay".into(), "shop".into()];
    let pay = config.repos.iter_mut().find(|repo| repo.id == "pay").unwrap();
    pay.projects.push("ABC".into());
    // This demo Repository has no Git remote; don't plan a preflight fetch for it.
    pay.forge = None;
    if !saved.is_empty() {
        config.last_start_repos.insert("ABC".into(), saved.iter().map(|repo| (*repo).into()).collect());
    }
    let path = backend.config_path.clone();
    config.save(&path).unwrap();
    let (handle, desk) = super::super::cache_tests::open_with(cx, config, backend, Duration::ZERO);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    (handle, desk, path)
}

fn open_start_dialog(cx: &mut TestAppContext, handle: AnyWindowHandle, desk: &Entity<HjDesk>, action: &str, keys: &[&str]) {
    cx.update_window(handle, |_, window, cx| {
        desk.update(cx, |desk, cx| {
            let tickets: Vec<_> = keys.iter().map(|key| desk.tickets.all().iter().find(|ticket| ticket.key.as_str() == *key).unwrap().clone()).collect();
            let target = match tickets.as_slice() {
                [ticket] => Target::Ticket { ticket: ticket.clone(), transitions: vec![] },
                _ => Target::Tickets { tickets },
            };
            desk.invoke(target, action, window, cx);
        });
        window.render_frame(cx);
    })
    .unwrap();
    cx.run_until_parked();
}

#[gpui_kit::test]
fn start_team_picker_reaches_the_last_preset_with_the_keyboard(cx: &mut TestAppContext) {
    let (config, backend) = crate::demo::build().unwrap();
    let runner = backend.demo_runner.as_ref().unwrap().clone();
    let ids: Vec<_> = (1..=14).map(|n| format!("local-team-{n:02}")).collect();
    runner.set_preset_listing(serde_json::json!({"presets": ids.iter().map(|id| serde_json::json!({"id": id})).collect::<Vec<_>>()}));
    let (handle, desk) = super::super::cache_tests::open_with(cx, config, backend, Duration::ZERO);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    open_start_dialog(cx, handle, &desk, "work.start:shop", &["ABC-134"]);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        for _ in 0..16 {
            if window.find("menu-field-team").focused() == Some(true) {
                break;
            }
            window.press("tab", cx);
        }
        assert_eq!(window.find("menu-field-team").focused(), Some(true));
        window.press("space", cx);
        assert!(window.find("popup-menu").bounds().size.height <= px(200.));
        let last = ids.last().unwrap();
        assert!(!window.within("popup-menu").find_by_label(last).visible());
        for id in &ids {
            window.press("down", cx);
            assert!(window.within("popup-menu").find_by_label(id).visible(), "not scrolled to {id}");
        }
        window.press("enter", cx);
        assert_eq!(window.find("menu-field-team").label(), Some(format!("Team: {last}").as_str()));
        assert_eq!(window.find("menu-field-team").checked(), Some(true));
    })
    .unwrap();
    assert_eq!(runner.commands().iter().filter(|cmd| cmd.program == "hj-team").count(), 1);
}

#[gpui_kit::test]
fn start_team_picker_handles_a_missing_saved_preset_and_an_unavailable_listing(cx: &mut TestAppContext) {
    let (mut config, backend) = crate::demo::build().unwrap();
    config.last_start_agent = Some("preset:retired-team".into());
    config.save(&backend.config_path).unwrap();
    let runner = backend.demo_runner.as_ref().unwrap().clone();
    let (handle, desk) = super::super::cache_tests::open_with(cx, config, backend, Duration::ZERO);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    cx.update_window(handle, |_, window, cx| {
        desk.update(cx, |desk, cx| {
            let ticket = desk.tickets.all().iter().find(|ticket| ticket.key.as_str() == "ABC-134").unwrap().clone();
            desk.invoke(Target::Ticket { ticket, transitions: vec![] }, "work.start:shop", window, cx);
        });
        window.render_frame(cx);
        assert_eq!(window.find("menu-field-team").label(), Some("Team: retired-team"));
        assert_eq!(window.find("menu-field-team").checked(), Some(true));
        assert_eq!(window.find("menu-field-team").disabled(), Some(true));
        assert_eq!(window.find("menu-form-submit").disabled(), Some(true));
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("menu-field-team").label(), Some("Team: Select a team…"));
        assert_eq!(window.within("menu-field-agent").find_by_label("claude").checked(), Some(true));
        assert_ne!(window.find("menu-form-submit").disabled(), Some(true));
        window.click("menu-form-cancel", cx);
    })
    .unwrap();
    runner.set_preset_listing(serde_json::Value::Null);
    open_start_dialog(cx, handle, &desk, "work.start:shop", &["ABC-134"]);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("menu-field-team").label(), Some("Team: No teams available"));
        assert_eq!(window.find("menu-field-team").disabled(), Some(true));
        assert_eq!(window.within("menu-field-agent").find_by_label("claude").checked(), Some(true));
        assert_ne!(window.find("menu-form-submit").disabled(), Some(true));
    })
    .unwrap();
}

#[gpui_kit::test]
fn branch_picker_start_from_filters_and_selects_without_submitting_the_dialog(cx: &mut TestAppContext) {
    let (handle, desk) = crate::tests::open_demo(cx);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    let (runner, repo) = cx.read(|cx| {
        let desk = desk.read(cx);
        (desk.session.as_ref().unwrap().backend.demo_runner.as_ref().unwrap().clone(), desk.snapshot.repo_env("shop").unwrap().path.clone())
    });
    let git = |args: &[&str]| runner.run(&git::git(&repo).args(args.iter().copied())).unwrap().ok().unwrap();
    let remote_base = format!("origin/{PAGING}");
    let base = git(&["rev-parse", &remote_base]);
    let git_count = || runner.commands().iter().filter(|cmd| cmd.program == "git").count();
    open_start_dialog(cx, handle, &desk, "work.start:shop", &["ABC-134"]);
    let before = git_count();
    branch_frame(cx, handle, |window, cx| {
        assert_eq!(window.find("menu-field-base").value(), Some("dev"));
        window.click("menu-field-base", cx);
    });
    branch_frame(cx, handle, |window, cx| {
        window.find("branch-option-main");
        window.input("no-such-branch", cx);
    });
    branch_frame(cx, handle, |window, cx| {
        window.find("branch-picker-empty");
        window.press("enter", cx);
    });
    branch_frame(cx, handle, |window, cx| {
        window.find("branch-picker-empty");
        window.press("escape", cx);
    });
    branch_frame(cx, handle, |window, cx| {
        assert!(window.try_find("branch-picker-empty").is_none());
        assert_eq!(window.find("menu-field-base").value(), Some("dev"));
        window.click("menu-field-base", cx);
    });
    branch_frame(cx, handle, |window, cx| window.input("pag", cx));
    branch_frame(cx, handle, |window, cx| {
        window.find(format!("branch-option-{PAGING}"));
        window.find(format!("branch-option-{remote_base}"));
        assert!(window.try_find("branch-option-main").is_none());
        assert_eq!(window.find("menu-field-base").value(), Some("dev"), "typing doesn't change the committed value");
        assert_eq!(window.within("menu-field-base").find("branch-picker-value").label(), Some("dev"));
        window.press("down", cx);
        window.press("up", cx);
        window.press("down", cx);
        window.press("enter", cx);
    });
    branch_frame(cx, handle, |window, cx| {
        assert_eq!(window.find("menu-field-base").value(), Some(remote_base.as_str()));
        assert!(window.try_find(format!("branch-option-{PAGING}")).is_none());
        assert_eq!(git_count(), before, "only submitting can invoke git");

        window.click("menu-field-branch", cx);
        window.press("cmd-a", cx);
        window.input("branch-picker-start-work", cx);
        window.click("menu-field-worktree", cx);
        let mut agents = window.within("menu-field-agent");
        let none = agents.find_by_label("none").path().last().unwrap().clone();
        agents.click(none, cx);
        window.click("menu-form-submit", cx);
    });
    assert_eq!(git(&["rev-parse", "branch-picker-start-work"]), base);
}

#[gpui_kit::test]
fn branch_picker_pr_submits_a_clean_remote_only_target(cx: &mut TestAppContext) {
    let (handle, desk) = crate::tests::open_demo(cx);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    open_branch_action(cx, handle, &desk, "dev", "pr.start");
    branch_frame(cx, handle, |window, cx| window.click("menu-field-target", cx));
    branch_frame(cx, handle, |window, cx| window.input("remote-only", cx));
    branch_frame(cx, handle, |window, cx| {
        window.find("branch-option-feature/remote-only");
        assert!(window.try_find("branch-option-dev").is_none());
        assert!(window.try_find("branch-option-origin/feature/remote-only").is_none());
        window.click("branch-option-feature/remote-only", cx);
    });
    branch_frame(cx, handle, |window, cx| {
        assert_eq!(window.find("menu-field-target").value(), Some("feature/remote-only"));
        window.click("menu-form-submit", cx);
    });
    cx.read(|cx| {
        let desk = desk.read(cx);
        let request = desk.menus.last_request.as_ref().unwrap();
        assert_eq!(request.id, "pr.start");
        assert_eq!(request.answers.as_ref().unwrap()["target"], "feature/remote-only");
        let forge = &desk.session.as_ref().unwrap().backend.forges["shop"];
        let prs = forge.pull_requests().unwrap();
        assert!(prs.iter().any(|pr| pr.source == "dev" && pr.target == "feature/remote-only"));
    });
}

#[gpui_kit::test]
fn branch_picker_upstream_filters_to_tracking_refs_and_submits_the_ref(cx: &mut TestAppContext) {
    let (handle, desk) = crate::tests::open_demo(cx);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    open_branch_action(cx, handle, &desk, "main", "branch.set-upstream");
    branch_frame(cx, handle, |window, cx| {
        assert_eq!(window.find("menu-field-upstream").value(), Some("origin/main"));
        window.click("menu-field-upstream", cx);
    });
    branch_frame(cx, handle, |window, cx| window.input("dev", cx));
    branch_frame(cx, handle, |window, cx| {
        window.find("branch-option-origin/dev");
        assert!(window.try_find("branch-option-dev").is_none());
        assert!(window.try_find("branch-option-origin/main").is_none());
        window.press("enter", cx);
    });
    branch_frame(cx, handle, |window, cx| {
        assert_eq!(window.find("menu-field-upstream").value(), Some("origin/dev"));
        window.click("menu-form-submit", cx);
    });
    cx.read(|cx| {
        let desk = desk.read(cx);
        let session = desk.session.as_ref().unwrap();
        let path = &desk.snapshot.repo_env("shop").unwrap().path;
        let git = git::git(path).args(["for-each-ref", "--format=%(upstream:short)", "refs/heads/main"]);
        assert_eq!(session.backend.runner.run(&git).unwrap().ok().unwrap().trim(), "origin/dev");
    });
}

#[gpui_kit::test]
fn branch_picker_enter_recovers_after_an_empty_search(cx: &mut TestAppContext) {
    let (handle, desk) = crate::tests::open_demo(cx);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    open_branch_action(cx, handle, &desk, "main", "branch.set-upstream");
    branch_frame(cx, handle, |window, cx| window.click("menu-field-upstream", cx));
    branch_frame(cx, handle, |window, cx| window.input("no-such-branch", cx));
    branch_frame(cx, handle, |window, cx| {
        window.find("branch-picker-empty");
        window.press("cmd-a", cx);
        window.input("dev", cx);
    });
    branch_frame(cx, handle, |window, cx| {
        window.find("branch-option-origin/dev");
        window.press("enter", cx);
    });
    branch_frame(cx, handle, |window, _| {
        assert_eq!(window.find("menu-field-upstream").value(), Some("origin/dev"));
        assert!(window.try_find("branch-option-origin/dev").is_none());
    });
}

fn branch_frame(cx: &mut TestAppContext, handle: AnyWindowHandle, act: impl FnOnce(&mut Window, &mut gpui_kit::App)) {
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        act(window, cx);
    })
    .unwrap();
    cx.run_until_parked();
}

fn open_branch_action(cx: &mut TestAppContext, handle: AnyWindowHandle, desk: &Entity<HjDesk>, branch: &str, action: &str) {
    cx.update_window(handle, |_, window, cx| {
        desk.update(cx, |desk, cx| {
            let target = model::target(&model::Row::Item { repo: "shop".into(), branch: branch.into() }, &desk.snapshot).unwrap();
            desk.invoke(target, action, window, cx);
        });
    })
    .unwrap();
    cx.run_until_parked();
}

#[gpui_kit::test]
fn single_start_dialog_is_still_480_pixels(cx: &mut TestAppContext) {
    let (handle, desk) = crate::tests::open_demo(cx);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    open_start_dialog(cx, handle, &desk, "work.start:shop", &["ABC-134"]);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("surface").bounds().size.width, px(480.));
        assert!(window.try_find("start-repositories").is_none());
    })
    .unwrap();
}

#[gpui_kit::test]
fn multi_start_dialog_keeps_desk_colors_when_unmapped_repositories_are_omitted(cx: &mut TestAppContext) {
    let (mut config, backend) = crate::demo::build().unwrap();
    let mut catalog = config.repo("shop").unwrap().clone();
    let source = catalog.path.clone();
    catalog.id = "catalog".into();
    catalog.path = backend.config_path.with_file_name("catalog");
    catalog.forge = None;
    assert!(std::process::Command::new("git").args(["clone", "--quiet", "--local"]).args([source, catalog.path.clone()]).status().unwrap().success());
    config.repos.push(catalog);
    config.desk_mut(SHOP).unwrap().repos = ["pay", "shop", "catalog"].map(str::to_owned).into();
    config.save(&backend.config_path).unwrap();
    let (handle, desk) = super::super::cache_tests::open_with(cx, config, backend, Duration::ZERO);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    open_start_dialog(cx, handle, &desk, action::START_WORK, &["ABC-134"]);
    // Finish the dialog entrance before comparing the painted mark colors.
    cx.executor().advance_clock(Duration::from_millis(300));
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let quads = window.painted_quads();
        let scale = window.scale_factor();
        let mut table = window.within("start-repositories");
        assert!(table.try_find("start-repository-pay").is_none());
        for (repo, light, dark) in [("shop", 0x9333EA, 0xC084FC), ("catalog", 0x0D9488, 0x2DD4BF)] {
            let mark = table.within(format!("start-repository-{repo}")).find("repo-mark").bounds().scale(scale);
            let color: gpui_kit::Hsla = gpui_kit::rgb(if cx.theme().mode.is_dark() { dark } else { light }).into();
            let painted = quads.iter().find(|quad| quad.bounds.size == mark.size && quad.bounds.contains(&mark.center()));
            assert_eq!(painted.map(|quad| quad.background), Some(color.into()), "wrong Desk color for {repo}");
        }
    })
    .unwrap();
}

#[gpui_kit::test]
fn team_guard_describes_why_start_is_disabled_only_with_two_agents(cx: &mut TestAppContext) {
    let (handle, desk, _) = open_multi_start_fixture(cx, &[]);
    open_start_dialog(cx, handle, &desk, action::START_WORK, &["ABC-134", "ABC-135"]);
    branch_frame(cx, handle, |window, cx| pick_start_team(window, cx, "bugfix-triage"));
    branch_frame(cx, handle, |window, cx| {
        let reason = "Select Agent for only one repository.";
        let warning = window.find("start-repositories-warning");
        assert_eq!(warning.role(), Some(Role::Status));
        assert_eq!(warning.label(), Some(reason));
        let start = window.find("menu-form-submit");
        assert_eq!(start.disabled(), Some(true));
        assert_eq!(start.description(), Some(reason));
        window.click("menu-field-agent:pay", cx);
    });
    branch_frame(cx, handle, |window, _| {
        assert!(window.try_find("start-repositories-warning").is_none());
        let start = window.find("menu-form-submit");
        assert_ne!(start.disabled(), Some(true));
        assert_eq!(start.description(), None);
        assert_eq!(window.find("menu-field-repo:pay").checked(), Some(true));
        assert_eq!(window.find("menu-field-repo:shop").checked(), Some(true));
    });
}

#[gpui_kit::test]
fn multi_start_dialog_submits_per_repo_answers_and_guards_presets(cx: &mut TestAppContext) {
    let (handle, desk, path) = open_multi_start_fixture(cx, &[]);
    open_start_dialog(cx, handle, &desk, action::START_WORK, &["ABC-134", "ABC-135"]);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("surface").bounds().size.width, px(520.));
        let table = window.within("start-repositories");
        let pay = table.find("start-repository-pay").bounds();
        let shop = table.find("start-repository-shop").bounds();
        assert_eq!(shop.top() - pay.top(), px(32.));
        assert_eq!(shop.size.height, px(28.));
        assert_eq!(table.find("menu-field-base:pay").value(), Some("main"));
        assert_eq!(table.find("menu-field-base:shop").value(), Some("dev"));
        assert_eq!(table.find("menu-field-server:pay").disabled(), Some(true));
        assert_ne!(table.find("menu-field-server:shop").disabled(), Some(true));

        pick_start_team(window, cx, "bugfix-triage");
        assert!(window.try_find("start-repositories-warning").is_some());
        let mut agents = window.within("menu-field-agent");
        let claude = agents.find_by_label("claude").path().last().unwrap().clone();
        agents.click(claude, cx);
        assert_eq!(window.find("menu-field-team").label(), Some("Team: Select a team…"));
        assert!(window.try_find("start-repositories-warning").is_none());
        assert_ne!(window.find("menu-form-submit").disabled(), Some(true));
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        pick_start_team(window, cx, "bugfix-triage");
        assert!(window.try_find("start-repositories-warning").is_some());
        assert_eq!(window.find("menu-form-submit").disabled(), Some(true));
        window.click("menu-field-branch", cx);
        window.press("enter", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("menu-form").is_some(), "Enter must obey the preset guard");
        window.click("menu-field-agent:shop", cx);
        assert!(window.try_find("start-repositories-warning").is_none());
        assert_ne!(window.find("menu-form-submit").disabled(), Some(true));
        window.click("menu-field-agent:pay", cx);
        assert_eq!(window.find("menu-form-submit").disabled(), Some(true));
        let task = window.within("menu-field-task").find_by_label("Task for the agent").path().last().unwrap().clone();
        window.within("menu-field-task").click(task, cx);
        window.input("Ignored.", cx);
        assert_eq!(window.within("menu-field-task").find_by_label("Task for the agent").value(), Some(""));
        window.click("menu-field-agent:pay", cx);
        assert_eq!(window.find("menu-field-agent:pay").checked(), Some(true));
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let mut task = window.within("menu-field-task");
        let input = task.find_by_label("Task for the agent").path().last().unwrap().clone();
        task.click(input, cx);
        window.input("Run tests.", cx);
        assert_eq!(window.within("menu-field-task").find_by_label("Task for the agent").value(), Some("Run tests."));

        window.click("menu-field-base:pay", cx);
    })
    .unwrap();
    cx.run_until_parked();
    let pay_branch = hj_desk_core::fixture::demo_keys::CARD_BRAND_BRANCH;
    let pay_option = format!("branch-option-{pay_branch}");
    branch_frame(cx, handle, |window, cx| {
        window.find(pay_option.clone());
        assert!(window.try_find(format!("branch-option-{PAGING}")).is_none());
        window.input("card-brand", cx);
    });
    branch_frame(cx, handle, |window, cx| {
        assert!(window.try_find("branch-option-main").is_none());
        window.click(pay_option, cx);
    });
    branch_frame(cx, handle, |window, cx| {
        assert_eq!(window.find("menu-field-base:pay").value(), Some(pay_branch));
        window.click("menu-field-worktree:shop", cx);
        window.click("menu-field-base:shop", cx);
    });
    branch_frame(cx, handle, |window, cx| {
        window.find(format!("branch-option-{PAGING}"));
        assert!(window.try_find(format!("branch-option-{pay_branch}")).is_none());
        window.input("main", cx);
    });
    branch_frame(cx, handle, |window, cx| window.press("enter", cx));
    branch_frame(cx, handle, |window, cx| {
        assert_eq!(window.find("menu-field-base:shop").value(), Some("main"));
        window.click("menu-form-submit", cx);
    });
    cx.read(|cx| {
        let desk = desk.read(cx);
        let request = desk.menus.last_request.as_ref().unwrap();
        assert_eq!(request.id, action::START_WORK);
        let answers = request.answers.as_ref().unwrap();
        for (key, value) in [
            ("repo:pay", "true"),
            ("repo:shop", "true"),
            ("base:pay", hj_desk_core::fixture::demo_keys::CARD_BRAND_BRANCH),
            ("base:shop", "main"),
            ("worktree:pay", "true"),
            ("worktree:shop", "false"),
            ("server:shop", "false"),
            ("agent:pay", "true"),
            ("agent:shop", "false"),
            ("agent", "preset:bugfix-triage"),
        ] {
            assert_eq!(answers[key], value, "{key}");
        }
        let backend = &desk.session.as_ref().unwrap().backend;
        assert!(backend.demo_runner.as_ref().unwrap().commands().iter().any(|cmd| cmd.program == "hj-team" && cmd.args[0] == "launch"));
    });
    assert_eq!(Config::load(&path).unwrap().last_start_repos["ABC"], ["pay", "shop"]);
}

#[gpui_kit::test]
fn multi_start_dialog_only_remembers_repos_on_submit(cx: &mut TestAppContext) {
    let (handle, desk, path) = open_multi_start_fixture(cx, &[]);
    let original = std::fs::read(&path).unwrap();
    assert!(serde_json::from_slice::<serde_json::Value>(&original).unwrap().get("last_start_repos").is_none());
    open_start_dialog(cx, handle, &desk, action::START_WORK, &["ABC-134"]);
    cx.run_until_parked();
    assert_eq!(std::fs::read(&path).unwrap(), original, "opening does not write defaults");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.click("menu-field-repo:shop", cx);
        window.click("menu-field-base:shop", cx);
        window.input("ignored", cx);
        assert_eq!(window.find("menu-field-base:shop").value(), Some("dev"));
        assert_eq!(window.find("menu-field-worktree:shop").disabled(), Some(true));
        assert_eq!(window.find("menu-field-server:shop").disabled(), Some(true));
        assert_eq!(window.find("menu-field-agent:shop").disabled(), Some(true));
        window.click("menu-field-repo:pay", cx);
        assert_eq!(window.find("menu-form-submit").disabled(), Some(true));
        window.click("menu-field-repo:pay", cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert_eq!(std::fs::read(&path).unwrap(), original, "editing does not write defaults");
    cx.update_window(handle, |_, window, cx| {
        let mut agents = window.within("menu-field-agent");
        let none = agents.find_by_label("none").path().last().unwrap().clone();
        agents.click(none, cx);
        window.click("menu-form-submit", cx);
    })
    .unwrap();
    cx.run_until_parked();
    let after_submit = std::fs::read(&path).unwrap();
    assert_eq!(Config::load(&path).unwrap().last_start_repos, BTreeMap::from([("ABC".into(), vec!["pay".into()])]));
    open_start_dialog(cx, handle, &desk, action::START_WORK, &["ABC-135"]);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("menu-field-repo:pay").checked(), Some(true));
        assert_eq!(window.find("menu-field-repo:shop").checked(), Some(false));
    })
    .unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), after_submit);
}

#[gpui_kit::test]
async fn multi_start_dialog_skips_already_started_repos_and_names_the_branch(cx: &mut TestAppContext) {
    let (handle, desk, _) = open_multi_start_fixture(cx, &["shop", "retired"]);
    cx.update(|cx| cx.set_reduce_motion(true));
    open_start_dialog(cx, handle, &desk, action::START_WORK, &["ABC-136"]);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("menu-field-repo:pay").checked(), Some(true), "no remembered Repository is eligible; fall back to available rows");
        assert_eq!(window.find("menu-field-repo:shop").disabled(), Some(true));
        assert!(window.try_find("menu-field-base:shop").is_none());
        window.click("menu-field-repo:shop", cx);
        assert_eq!(window.find("menu-field-repo:shop").checked(), Some(false));
        assert_eq!(window.find("already-started").label(), Some(format!("Already started: {MAIL}").as_str()));
        window.hover("already-started", cx);
    })
    .unwrap();
    cx.wait_for(handle, Duration::from_secs(2), |window, _| {
        window.try_find("start-repo-existing-branches").is_some_and(|tip| tip.visible() && tip.label() == Some(MAIL))
    })
    .await;
}

#[gpui_kit::test]
fn start_work_exposes_the_label_of_each_form_field(cx: &mut TestAppContext) {
    let (handle, desk) = crate::tests::open_demo(cx);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    cx.update_window(handle, |_, window, cx| {
        desk.update(cx, |desk, cx| {
            let ticket = desk.tickets.all().iter().find(|ticket| ticket.key.as_str() == "ABC-134").unwrap().clone();
            desk.invoke(Target::Ticket { ticket, transitions: Vec::new() }, "work.start:shop", window, cx);
        });
        window.render_frame(cx);
        let branch = window.find("menu-field-branch");
        assert_eq!(branch.label(), Some("Branch name"));
        assert_eq!(branch.role(), Some(Role::TextInput));
        let base = window.find("menu-field-base");
        assert_eq!(base.label(), Some("Start from"));
        assert_eq!(base.role(), Some(Role::ComboBox));
        let worktree = window.find("menu-field-worktree");
        assert_eq!(worktree.label(), Some("Create a worktree for it"));
        assert_eq!(worktree.role(), Some(Role::CheckBox));
        let agent = window.find("menu-field-agent");
        assert_eq!(agent.label(), Some("Start in Herdr"));
        assert_eq!(agent.role(), Some(Role::Group));
        let task = window.within("menu-field-task").find_by_label("Task for the agent");
        assert_eq!(task.role(), Some(Role::MultilineTextInput));
    })
    .unwrap();
}

#[gpui_kit::test]
fn bulk_status_offers_a_named_text_field_if_workflow_is_not_loaded(cx: &mut TestAppContext) {
    let (handle, desk) = crate::tests::open_demo(cx);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    cx.update_window(handle, |_, _, cx| {
        desk.update(cx, |desk, _| {
            Arc::make_mut(&mut desk.snapshot).statuses.remove("ABC");
        })
    })
    .unwrap();
    open_bulk_status(cx, handle, ["ABC-134", "ABC-135"]);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let field = window.find("menu-field-status");
        assert_eq!(field.label(), Some("ABC status name"));
        assert_eq!(field.value(), Some("진행 중"));
        assert!(window.try_find("menu-field-status-0").is_none());
    })
    .unwrap();
}

#[gpui_kit::test]
fn automation_log_keeps_waiting_and_completed_rows_off_the_render_path(cx: &mut TestAppContext) {
    let (handle, desk) = crate::tests::open_demo(cx);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    let session = cx.read(|cx| desk.read(cx).session.as_ref().unwrap().clone());
    let baseline = deploy::poll(&session.config, &session.backend, false);
    assert!(baseline.problem.is_none() && baseline.rows.is_empty());
    session.backend.forges["shop"].merge(7, MergeStrategy::Squash).unwrap();
    // Put a real action entry in Activity to verify that changing tabs retains both histories.
    invoke(cx, handle, &desk, "worktree.create", PAGING);
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| window.press("cmd-r", cx)).unwrap();
    cx.run_until_parked();
    let ticket = TicketKey::parse("ABC-140").unwrap();
    cx.update_window(handle, |_, window, cx| {
        desk.update(cx, |desk, cx| {
            desk.rebuild_deploy_waiting(&State::default());
            assert!(!desk.menus.waits(&ticket), "without a baseline there is no waiting row");
            desk.show_activity(cx);
        });
        window.render_frame(cx);
        window.find("menu-activity-log");
        let mut tabs = window.within("desk-activity");
        let tab = tabs.find_by_label("Automation");
        tabs.click(tab.path().last().unwrap().clone(), cx);
        window.render_frame(cx);
        window.find("menu-automation-log");
        assert!(window.try_find("automation-row-0").is_none());

        desk.update(cx, |desk, cx| {
            desk.rebuild_deploy_waiting(&baseline.state);
            assert!(desk.menus.waits(&ticket));
            assert_eq!(desk.menus.waiting_for(SHOP).len(), 1);
            cx.notify();
        });
        let queries = desk.read(cx).menus.waiting_queries;
        let rule_builds = desk.read(cx).menus.deploy_rule_builds;
        assert!(rule_builds > 0);
        let expected_time = time::local_day_clock(1_800_000_000);
        for _ in 0..5 {
            desk.update(cx, |_, cx| cx.notify());
            window.render_frame(cx);
            window.within("desk-activity").find_by_label("Automation · 1 waiting");
            assert_eq!(window.find("automation-ticket-0").label(), Some("ABC-140"));
            assert_eq!(window.find("automation-result-0").label(), Some("waiting"));
            assert_eq!(window.find("automation-time-0").label(), Some(expected_time.as_str()));
        }
        assert_eq!(desk.read(cx).menus.waiting_queries, queries);
        assert_eq!(desk.read(cx).menus.deploy_rule_builds, rule_builds);
    })
    .unwrap();

    let slack_answer = session.backend.automation_state.parent().unwrap().join(crate::demo::SLACK_ANSWER);
    std::fs::write(slack_answer, r#"{"ok":true,"messages":[{"ts":"1800000100.000100","text":"Deploy finished: shop dev"}]}"#).unwrap();
    let moved = deploy::poll(&session.config, &session.backend, false);
    assert!(moved.problem.is_none() && !moved.moved_trackers.is_empty());
    assert!(matches!(moved.rows.as_slice(), [row] if row.outcome == Outcome::Moved));
    let done_time = time::local_clock(i64::try_from(moved.rows[0].at).unwrap());
    cx.update_window(handle, |_, window, cx| {
        desk.update(cx, |desk, cx| {
            desk.rebuild_deploy_waiting(&moved.state);
            desk.append_deploy_rows(moved.rows);
            assert!(!desk.menus.waits(&ticket));
            cx.notify();
        });
        window.render_frame(cx);
        assert_eq!(window.find("automation-ticket-0").label(), Some("ABC-140"));
        assert_eq!(window.find("automation-result-0").label(), Some("moved"));
        assert_eq!(window.find("automation-time-0").label(), Some(done_time.as_str()));
        assert!(window.try_find("automation-row-1").is_none());
        let mut tabs = window.within("desk-activity");
        let tab = tabs.find_by_label("Activity");
        tabs.click(tab.path().last().unwrap().clone(), cx);
        window.render_frame(cx);
        window.find("menu-activity-log");
        assert!(desk.read(cx).menus.activity.iter().any(|line| line.step.contains("worktree add")));
        let mut tabs = window.within("desk-activity");
        let tab = tabs.find_by_label("Automation");
        tabs.click(tab.path().last().unwrap().clone(), cx);
        window.render_frame(cx);
        assert_eq!(window.find("automation-result-0").label(), Some("moved"));
        window.press("cmd-l", cx);
        window.render_frame(cx);
        assert!(window.try_find("desk-activity").is_none());
        window.press("cmd-l", cx);
        window.render_frame(cx);
        assert_eq!(window.find("automation-result-0").label(), Some("moved"));
    })
    .unwrap();
}

fn branch(desk: &HjDesk, repo_id: &str, name: &str) -> Target {
    let repo = desk.snapshot.repos.iter().find(|repo| repo.id == repo_id).unwrap();
    let branch = repo.branches.iter().find(|branch| branch.kind == RefKind::Local && branch.name == name).unwrap();
    model::target(&model::Row::Branch { repo: repo_id.into(), branch: branch.clone() }, &desk.snapshot).unwrap()
}

fn invoke(cx: &mut TestAppContext, handle: AnyWindowHandle, desk: &Entity<HjDesk>, action: &str, name: &str) {
    cx.update_window(handle, |_, window, cx| {
        desk.update(cx, |desk, cx| desk.invoke(branch(desk, "shop", name), action, window, cx));
    })
    .unwrap();
}

#[gpui_kit::test]
fn a_work_item_right_click_opens_with_agent_and_workspace(cx: &mut TestAppContext) {
    let (handle, desk) = crate::tests::open_demo_at_height(cx, 640.);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.right_click(format!("work-item-shop-{MAIL}"), cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let popup = window.within("popup-menu");
        let header = popup.find_by_label("Agent & Workspace").bounds();
        let focus = popup.find_by_label("Go to agent (pi, blocked)").bounds();
        let start = popup.find_by_label("Start with Agent…").bounds();
        assert!(header.bottom() <= focus.top() && focus.bottom() <= start.top());
        popup.find_by_label("Open with");
        assert!(popup.try_find_by_label("Open in Zed").is_none(), "editors live in the Open with submenu");
        let labels: Vec<_> = popup.elements().iter().filter_map(|row| row.label().map(str::to_owned)).collect();
        let first = labels.iter().position(|label| label == "Agent & Workspace").unwrap();
        assert_eq!(labels[first + 1], "Go to agent (pi, blocked)");
        assert_eq!(labels.last().unwrap(), "Delete branch");
        for label in ["Copy branch name", "Compare with current branch", "Compare with working directory", "Pull (fast-forward only)", "Push"] {
            assert!(popup.find_by_label(label).visible(), "{label}");
        }
        for label in ["Copy", "Create here", "Branch settings", "Merge & rebase", "Links", "Graph", "Dev server"] {
            popup.find_by_label(label);
        }
        for label in ["Copy path", "Create tag here…", "Rename…", "Hide in graph", "Stop dev server"] {
            assert!(popup.try_find_by_label(label).is_none(), "{label} appears twice");
        }
        let bottom = popup.find_by_label("Delete branch").bounds().bottom();
        assert!(bottom <= window.bounds().size.height - px(8.), "the last row should fit without scrolling: {bottom:?}");
    })
    .unwrap();
}

#[gpui_kit::test]
fn branch_context_menu_creates_a_visible_worktree(cx: &mut TestAppContext) {
    let (handle, desk) = crate::tests::open_demo(cx);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.right_click(SharedString::from(format!("work-item-shop-{PAGING}")), cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let mut menu = window.within("popup-menu");
        let item = menu.find_by_label("Create worktree");
        menu.find_by_label("Agent & Workspace");
        menu.find_by_label("Git");
        menu.click(item.path().last().unwrap().clone(), cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.read(|cx| {
        let desk = desk.read(cx);
        let tree = desk.snapshot.item("shop", PAGING).unwrap().worktree.as_ref().unwrap();
        assert!(tree.path.is_dir());
        let request = desk.menus.last_request.as_ref().unwrap();
        assert_eq!(request.id, "worktree.create");
        assert!(matches!(&request.target, Target::Branch { repo, name, .. } if repo == "shop" && name == PAGING));
    });
}

#[gpui_kit::test]
fn work_context_menu_keeps_full_accessible_names_for_long_refs(cx: &mut TestAppContext) {
    let (handle, desk) = crate::tests::open_demo(cx);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.right_click(SharedString::from(format!("work-item-shop-{MAIL}")), cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let bounds = window.find("popup-menu").bounds();
        assert!((px(180.)..=px(320.)).contains(&bounds.size.width));
        let mut menu = window.within("popup-menu");
        let checkout = menu
            .elements()
            .into_iter()
            .find(|row| row.label().is_some_and(|label| label.starts_with(&format!("Checkout {MAIL}: "))))
            .expect("checkout keeps its full name and disabled reason");
        assert_eq!(checkout.disabled(), Some(true));
        let text = menu.within(checkout.path().last().unwrap().clone()).find("registry-action-label").bounds();
        assert!(text.right() <= bounds.right());
        let mut submenu = crate::tests::open_submenu(window, "Merge & rebase", cx);
        let merge = submenu.find_by_label(&format!("Merge {MAIL} into main"));
        assert_eq!(checkout.bounds().size.height, merge.bounds().size.height);
        let text = submenu.within(merge.path().last().unwrap().clone()).find("registry-action-label").bounds();
        assert!(text.right() <= submenu.find("popup-menu").bounds().right());
    })
    .unwrap();
}

#[gpui_kit::test]
fn branch_delete_submenu_keeps_disabled_reasons_and_requires_confirmation(cx: &mut TestAppContext) {
    let (handle, desk) = crate::tests::open_demo(cx);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.right_click(format!("work-item-shop-{MAIL}"), cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let mut submenu = crate::tests::open_submenu(window, "Delete branch", cx);
        let local = submenu.find_by_label(&format!("Delete {MAIL}: checked out; remove its worktree or switch away first"));
        assert_eq!(local.disabled(), Some(true));
        let remote = submenu.find_by_label(&format!("Delete origin/{MAIL}"));
        submenu.click(remote.path().last().unwrap().clone(), cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("popup-menu").is_none());
        let request = desk.read(cx).menus.last_request.as_ref().unwrap();
        assert_eq!(request.id, "branch.delete-remote");
        assert!(matches!(&request.target, Target::Branch { repo, name, .. } if repo == "shop" && name == MAIL));
        window.click("cancel", cx);
    })
    .unwrap();
}

#[gpui_kit::test]
fn spacing_context_menu_width_is_bounded_and_ignores_disabled_reason(cx: &mut TestAppContext) {
    let (handle, desk) = crate::tests::open_demo(cx);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    let mut widths = Vec::new();
    for reason in ["No remote".to_owned(), "The selected repository has no remote configured. ".repeat(16)] {
        cx.update_window(handle, |_, window, cx| {
            desk.update(cx, |desk, cx| {
                let target = Arc::new(
                    BoundTarget::capture(
                        Target::Drop {
                            repo: "pay".into(),
                            dragged: RefTarget::Branch { name: "feature/PAY-22-card-brand".into(), kind: RefKind::Local },
                            onto: RefTarget::Branch { name: "main".into(), kind: RefKind::Local },
                        },
                        &desk.snapshot,
                    )
                    .unwrap(),
                );
                let items = [MenuItem {
                    id: "test.disabled".into(),
                    label: "Open pull request".into(),
                    submenu: None,
                    section: 0,
                    title: None,
                    form: Vec::new(),
                    confirm: None,
                    disabled: Some(reason.clone()),
                }];
                let weak = cx.entity().downgrade();
                desk.show_popup(point(px(240.), px(180.)), window, cx, |popup, window, cx| registry_popup(popup, &items, &target, &weak, window, cx));
            });
            window.render_frame(cx);
            let menu = window.find("popup-menu").bounds();
            assert!((px(180.)..=px(320.)).contains(&menu.size.width), "popup width: {:?}", menu.size.width);
            widths.push(menu.size.width);
            assert_eq!(window.within("popup-menu").find_by_label(&format!("Open pull request: {reason}")).disabled(), Some(true));
            window.press("escape", cx);
        })
        .unwrap();
    }
    assert_eq!(widths[0], widths[1]);
}

#[gpui_kit::test]
fn positioned_drop_menu_shows_its_header_and_disabled_reason(cx: &mut TestAppContext) {
    let (handle, desk) = crate::tests::open_demo(cx);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    cx.update_window(handle, |_, window, cx| {
        desk.update(cx, |desk, cx| {
            // Exercise the disabled reason even when the demo config connects Pay to a Forge.
            Arc::make_mut(&mut desk.snapshot).envs.iter_mut().find(|env| env.id == "pay").unwrap().forge = None;
            let target = Target::Drop {
                repo: "pay".into(),
                dragged: RefTarget::Branch { name: "feature/PAY-22-card-brand".into(), kind: RefKind::Local },
                onto: RefTarget::Branch { name: "main".into(), kind: RefKind::Local },
            };
            let bottom_right = window.viewport_size();
            desk.open_menu(target, gpui_kit::point(bottom_right.width, bottom_right.height), window, cx);
        });
    })
    .unwrap();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let bounds = window.find("popup-menu").bounds();
        assert!(bounds.right() <= window.viewport_size().width && bounds.bottom() <= window.viewport_size().height);
        let menu = window.within("popup-menu");
        let no_forge = "Start a pull request from feature/PAY-22-card-brand to main…: no Bitbucket or GitHub remote";
        assert_eq!(menu.find_by_label(no_forge).disabled(), Some(true));
        assert!(menu.elements().iter().any(|element| element.label() == Some("feature/PAY-22-card-brand → main")));
        window.press("escape", cx);
    })
    .unwrap();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("popup-menu").is_none());
    })
    .unwrap();
}

#[gpui_kit::test]
fn reply_form_checks_the_agents_status_at_submit(cx: &mut TestAppContext) {
    let (handle, desk) = crate::tests::open_demo(cx);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    let runner = cx.read(|cx| desk.read(cx).session.as_ref().unwrap().backend.demo_runner.as_ref().unwrap().clone());
    let emit_status = |cx: &mut TestAppContext, status: &str| {
        runner.emit(serde_json::json!({
            "method": "event", "params": { "type": "status", "terminal": "demo-agent", "data": { "status": { "app": "pi", "state": status } } }
        }));
        cx.run_until_parked();
    };
    for status in ["working", "done"] {
        emit_status(cx, "blocked");
        cx.update_window(handle, |_, window, cx| {
            desk.update(cx, |desk, cx| {
                let terminal = desk.snapshot.terminals.iter().find(|terminal| terminal.address == "demo-agent").unwrap().clone();
                assert_eq!(terminal.status.as_deref(), Some("blocked"));
                desk.invoke(Target::Agent { terminal }, "agent.reply:demo-agent", window, cx);
            });
            window.render_frame(cx);
            window.click("menu-field-text", cx);
            window.input("fixture reply", cx);
        })
        .unwrap();
        emit_status(cx, status);
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            window.click("menu-form-submit", cx);
        })
        .unwrap();
        cx.run_until_parked();
        let sends: Vec<_> = runner.commands().into_iter().filter(|cmd| cmd.program == "hc" && cmd.args.first().is_some_and(|arg| arg == "send")).collect();
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            if status == "working" {
                assert!(sends.is_empty());
                window.find("menu-form-error");
                window.click("menu-form-cancel", cx);
            } else {
                assert!(!window.has_active_dialog(cx));
                let [send] = sends.as_slice() else { panic!("expected one reply command") };
                assert_eq!(send.argv(), ["hc", "send", "--", "demo-agent", "fixture reply"]);
            }
        })
        .unwrap();
        cx.run_until_parked();
    }
}

#[gpui_kit::test]
fn action_form_footer_cancels_without_running_and_submits_once(cx: &mut TestAppContext) {
    let (handle, desk) = crate::tests::open_demo(cx);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    let audit = cx.read(|cx| desk.read(cx).config_path.as_ref().unwrap().with_file_name("audit.jsonl"));
    const RENAMED: &str = "feature/form-footer-renamed";
    for (button, expected) in [("menu-form-cancel", 0), ("menu-form-submit", 1)] {
        invoke(cx, handle, &desk, "branch.rename", PAGING);
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find("menu-form-cancel").label(), Some("Cancel"));
            assert_eq!(window.find("menu-form-submit").label(), Some("Rename"));
            window.press("cmd-a", cx);
            window.input(RENAMED, cx);
            window.render_frame(cx);
            assert_eq!(window.find("menu-field-name").value(), Some(RENAMED));
            window.click(button, cx);
        })
        .unwrap();
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| {
            assert!(!window.has_active_dialog(cx));
            assert_eq!(desk.read(cx).snapshot.item("shop", RENAMED).is_some(), expected == 1);
        })
        .unwrap();
        let log = std::fs::read_to_string(&audit).unwrap_or_default();
        assert_eq!(log.lines().filter(|line| serde_json::from_str::<serde_json::Value>(line).unwrap()["kind"] == "action").count(), expected);
    }
}

#[gpui_kit::test]
fn branch_rename_keeps_form_open_on_validation_error(cx: &mut TestAppContext) {
    let (handle, desk) = crate::tests::open_demo(cx);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    invoke(cx, handle, &desk, "branch.rename", PAGING);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let name = window.find("menu-field-name");
        assert_eq!(name.value(), Some(PAGING));
        window.press("cmd-a", cx);
        window.press("backspace", cx);
        window.press("enter", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.has_active_dialog(cx));
        window.find("menu-form-error");
        window.input("feature/s6-renamed", cx);
        window.press("cmd-enter", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        assert!(!window.has_active_dialog(cx));
        let desk = desk.read(cx);
        assert!(desk.snapshot.item("shop", "feature/s6-renamed").is_some());
        assert!(desk.snapshot.item("shop", PAGING).is_some(), "its remote ref still exists");
        assert!(matches!(branch(desk, "shop", "feature/s6-renamed"), Target::Branch { name, .. } if name == "feature/s6-renamed"));
    })
    .unwrap();
}

fn fixture_file(desk: &HjDesk, path: &str, staged: bool) -> Target {
    let item = desk.snapshot.item("shop", MAIL).unwrap();
    Target::File {
        dir: item.worktree_path().unwrap().to_owned(),
        path: path.into(),
        staged: staged.then_some(git::Change::Modified),
        unstaged: (!staged).then_some(git::Change::Modified),
    }
}

#[gpui_kit::test]
fn action_notifications_leave_stage_and_unstage_in_the_status_bar(cx: &mut TestAppContext) {
    let (handle, desk) = crate::tests::open_demo(cx);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    for (id, staged, expected) in [("file.stage", false, "Stage file — done"), ("file.unstage", true, "Unstage file — done")] {
        cx.update_window(handle, |_, window, cx| {
            desk.update(cx, |desk, cx| desk.invoke(fixture_file(desk, "README.md", staged), id, window, cx));
        })
        .unwrap();
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find("notification").is_none());
            assert_eq!(window.find("desk-status-message").label(), Some(expected));
        })
        .unwrap();
    }
}

fn move_fixture_ticket(desk: &Entity<HjDesk>, window: &mut Window, cx: &mut gpui_kit::App) -> String {
    desk.update(cx, |desk, cx| {
        let key = TicketKey::parse("ABC-1").unwrap();
        let provider = desk.session.as_ref().unwrap().backend.trackers.for_ticket(&key, None).unwrap();
        let ticket = provider.ticket(&key).unwrap();
        let transitions = provider.transitions(&key).unwrap();
        let first = &transitions[0];
        let id = format!("ticket.transition:{}", first.id);
        let status = first.to.name.clone();
        desk.invoke(Target::Ticket { ticket, transitions }, &id, window, cx);
        status
    })
}

#[gpui_kit::test]
fn action_notifications_show_one_success_for_a_fixture_ticket_move(cx: &mut TestAppContext) {
    let (handle, desk) = super::super::tickets::open_work_start_fixture(cx);
    let status = cx.update_window(handle, |_, window, cx| move_fixture_ticket(&desk, window, cx)).unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let toasts = window.find_all("action-toast-message");
        assert_eq!(toasts.len(), 1);
        assert_eq!(toasts[0].label(), Some(format!("Move to {status} — done").as_str()));
        assert!(window.find("tickets-row-ABC-1").label().is_some_and(|line| line.contains(&status)));
    })
    .unwrap();
}

#[gpui_kit::test]
fn action_notifications_keep_a_failed_quiet_action_and_link_to_activity(cx: &mut TestAppContext) {
    let (handle, desk) = crate::tests::open_demo(cx);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    cx.update_window(handle, |_, window, cx| {
        desk.update(cx, |desk, cx| desk.invoke(fixture_file(desk, "missing-abc-file", false), "file.stage", window, cx));
    })
    .unwrap();
    cx.run_until_parked();
    cx.executor().advance_clock(Duration::from_secs(6));
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let toast = window.find("action-toast-message");
        let error = toast.label().unwrap().strip_prefix("Stage file failed: ").unwrap();
        assert!(error.contains("missing-abc-file") && !error.contains('\n'));
        window.click("action-toast-activity", cx);
        window.render_frame(cx);
        window.within("menu-activity-log").find_by_label(error);
    })
    .unwrap();
}

#[gpui_kit::test]
fn a_branch_that_already_exists_fails_with_a_toast_that_selects_it(cx: &mut TestAppContext) {
    let (handle, desk) = crate::tests::open_demo(cx);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    cx.update_window(handle, |_, window, cx| {
        desk.update(cx, |desk, cx| {
            let target = branch(desk, "shop", "main");
            desk.invoke_with(target, "branch.create-here", Answers::from([("name".into(), PAGING.into())]), None, window, cx);
        });
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let toast = window.find("action-toast-message").label().unwrap().to_owned();
        assert!(toast.contains(&format!("a branch named '{PAGING}' already exists")), "{toast}");
        assert!(window.try_find("action-toast-activity").is_none(), "the branch replaces the Activity link");
        assert_ne!(window.find(format!("work-item-shop-{PAGING}")).selected(), Some(true));
        window.click("action-toast-branch", cx);
        window.render_frame(cx);
        assert_eq!(window.find(format!("work-item-shop-{PAGING}")).selected(), Some(true));
    })
    .unwrap();
}

#[gpui_kit::test]
fn action_notifications_replace_repeated_and_distinct_persistent_failures(cx: &mut TestAppContext) {
    let (handle, desk) = crate::tests::open_demo(cx);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    cx.update_window(handle, |_, window, cx| {
        desk.update(cx, |desk, cx| {
            for error in ["deploy denied", "deploy denied", "deploy denied", "deploy unavailable"] {
                let row = deploy::Row {
                    at: 0,
                    key: TicketKey::parse("ABC-1").unwrap(),
                    repo: "shop".into(),
                    pr: 1,
                    branch: "main".into(),
                    from: None,
                    to: "Done".into(),
                    outcome: Outcome::Failed(error.into()),
                };
                desk.finish_deploy(deploy::Report { rows: vec![row], ..Default::default() }, true, true, window, cx);
                assert_eq!(window.notifications(cx).len(), 1, "{error}");
            }
            for error in ["same error", "same error", "same error", "another error", "latest error"] {
                desk.action_error(error, window, cx);
                assert_eq!(window.notifications(cx).len(), 2, "{error}");
            }
            desk.seed_activity_rows(cx.background_executor().now());
            // Leave enough history below the failure to align it at the top.
            for _ in 0..10 {
                desk.menus.activity.push_back(ActivityLine { time: "".into(), label: "Earlier".into(), step: "Done".into(), failure: None });
            }
            // Put more recent Activity above the failure. Its link should still
            // land on the failure rather than the current top of the log.
            for ix in 0..100 {
                desk.menus.activity.push_front(ActivityLine {
                    time: "".into(),
                    label: format!("Other activity {ix}").into(),
                    step: "Done".into(),
                    failure: None,
                });
            }
        });
    })
    .unwrap();
    cx.run_until_parked();
    cx.executor().advance_clock(Duration::from_millis(6100));
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.notifications(cx).len(), 2);
        assert_eq!(window.find("action-toast-message").label(), Some("latest error"));
        window.click("action-toast-activity", cx);
        window.render_frame(cx);
        let log = window.find("menu-activity-log");
        let error = window.within("menu-activity-log").find_by_label("latest error");
        assert!(error.visible() && error.bounds().top() - log.bounds().top() < px(24.));
    })
    .unwrap();
}

fn add_pay_to_shop(cx: &mut TestAppContext, handle: AnyWindowHandle, desk: &Entity<HjDesk>) {
    let path = cx.read(|cx| desk.read(cx).config_path.clone().unwrap());
    let mut config = Config::load(&path).unwrap();
    config.desk_mut(SHOP).unwrap().repos.push("pay".into());
    config.save(&path).unwrap();
    cx.update_window(handle, |_, window, cx| desk.update(cx, |desk, cx| desk.refresh(RefreshKind::Reload, window, cx))).unwrap();
    cx.run_until_parked();
}

fn click_fetch_all(window: &mut Window, cx: &mut gpui_kit::App) {
    window.render_frame(cx);
    window.click("toolbar-pull-menu", cx);
    window.render_frame(cx);
    let mut menu = window.within("popup-menu");
    menu.find_by_label("Fetch all remotes");
    let item = menu.find_by_label("Fetch all repositories").path().last().unwrap().clone();
    menu.click(item, cx);
}

#[gpui_kit::test]
fn toolbar_fetch_all_repositories_runs_separate_lanes_and_reports_only_failures(cx: &mut TestAppContext) {
    use hj_desk_core::{git::git, run::Runner as _};

    let (handle, desk) = crate::tests::open_demo(cx);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.click("toolbar-pull-menu", cx);
        window.render_frame(cx);
        let menu = window.within("popup-menu");
        menu.find_by_label("Fetch all remotes");
        assert!(menu.try_find_by_label("Fetch all repositories").is_none());
        window.press("escape", cx);
    })
    .unwrap();
    let (runner, shop, pay) = cx.read(|cx| {
        let session = desk.read(cx).session.as_ref().unwrap();
        let repo = |id| session.config.repo(id).unwrap().path.clone();
        (session.backend.demo_runner.as_ref().unwrap().clone(), repo("shop"), repo("pay"))
    });
    let origin = shop.with_file_name("origin.git");
    runner.run(&git(&pay).args(["remote", "add", "origin", origin.to_str().unwrap()])).unwrap().ok().unwrap();
    runner.run(&git(&origin).args(["update-ref", "refs/heads/fetch-all-probe", "refs/heads/main"])).unwrap().ok().unwrap();
    let fetched =
        |path: &std::path::Path| runner.run(&git(path).args(["show-ref", "--verify", "--quiet", "refs/remotes/origin/fetch-all-probe"])).unwrap().code == 0;
    assert!(!fetched(&shop) && !fetched(&pay));
    add_pay_to_shop(cx, handle, &desk);

    let fetch_all = |cx: &mut TestAppContext| {
        cx.update_window(handle, |_, window, cx| {
            click_fetch_all(window, cx);
            let menus = &desk.read(cx).menus;
            assert!(menus.pending.is_empty());
            let running: Vec<_> = menus.running.values().map(|job| (job.action.as_str(), job.lane.clone())).collect();
            assert_eq!(running, [("repo.fetch", Lane::Repo("shop".into())), ("repo.fetch", Lane::Repo("pay".into()))]);
        })
        .unwrap();
        cx.run_until_parked();
    };
    fetch_all(cx);
    cx.update_window(handle, |_, window, cx| assert!(window.notifications(cx).is_empty())).unwrap();
    assert!(fetched(&shop) && fetched(&pay));

    // Both configured remotes now fail in the worker; they must not evict each other's link.
    let missing = origin.with_file_name("missing.git");
    for path in [shop, pay] {
        runner.run(&git(&path).args(["config", "remote.origin.url", missing.to_str().unwrap()])).unwrap().ok().unwrap();
    }
    fetch_all(cx);
    cx.update_window(handle, |_, window, cx| {
        cx.set_reduce_motion(true);
        window.render_frame(cx);
        assert_eq!(window.notifications(cx).len(), 2);
        let messages = window.find_all("action-toast-message");
        for repo in ["shop", "pay"] {
            assert!(messages.iter().any(|toast| toast.label().is_some_and(|text| text.starts_with(&format!("Fetch all remotes · {repo} failed:")))));
        }
        assert_eq!(window.find_all("action-toast-activity").len(), 2);
    })
    .unwrap();
}

#[gpui_kit::test]
fn toolbar_fetch_all_repositories_submits_four_lanes_then_drains_the_rest_once(cx: &mut TestAppContext) {
    use hj_desk_core::{git::git, run::Runner as _};

    let (handle, desk) = crate::tests::open_demo(cx);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    let (runner, path, template) = cx.read(|cx| {
        let session = desk.read(cx).session.as_ref().unwrap();
        (session.backend.demo_runner.as_ref().unwrap().clone(), session.backend.config_path.clone(), session.config.repo("shop").unwrap().clone())
    });
    let root = template.path.parent().unwrap();
    let origin = root.join("origin.git");
    let mut config = Config::load(&path).unwrap();
    let repos: Vec<_> = (0..6)
        .map(|index| {
            let id = format!("fetch-{index}");
            let path = root.join(&id);
            runner.run(&git(root).args(["clone", "--quiet", "--local", origin.to_str().unwrap(), path.to_str().unwrap()])).unwrap().ok().unwrap();
            config.repos.push(hj_desk_core::config::Repo { id: id.clone(), path, forge: None, ..template.clone() });
            id
        })
        .collect();
    config.desk_mut(SHOP).unwrap().repos.clone_from(&repos);
    config.save(&path).unwrap();
    runner.run(&git(&origin).args(["update-ref", "refs/heads/batch-fetch-probe", "refs/heads/main"])).unwrap().ok().unwrap();
    cx.update_window(handle, |_, window, cx| desk.update(cx, |desk, cx| desk.refresh(RefreshKind::Reload, window, cx))).unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        click_fetch_all(window, cx);
        let menus = &desk.read(cx).menus;
        let lanes: Vec<_> = menus.running.values().map(|job| job.lane.clone()).collect();
        assert_eq!(lanes, repos[..4].iter().cloned().map(Lane::Repo).collect::<Vec<_>>());
        assert!(menus.pending.is_empty(), "do not prepare the remaining jobs before a slot opens");
        assert!(menus.queued_fetches.iter().map(|(repo, _)| repo).eq(&repos[4..]));
    })
    .unwrap();
    while cx.read(|cx| desk.read(cx).menus.activity.is_empty()) {
        assert!(cx.executor().tick(), "a submitted fetch should complete");
    }
    cx.read(|cx| {
        let menus = &desk.read(cx).menus;
        assert_eq!(menus.running.len(), 4);
        assert!(menus.running.values().any(|job| job.lane == Lane::Repo(repos[4].clone())));
        assert!(menus.queued_fetches.iter().map(|(repo, _)| repo).eq(&repos[5..]));
    });
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| assert!(window.notifications(cx).is_empty())).unwrap();
    cx.read(|cx| {
        let menus = &desk.read(cx).menus;
        assert!(menus.running.is_empty() && menus.pending.is_empty() && menus.queued_fetches.is_empty());
        for repo in repos {
            let label = format!("Fetch all remotes · {repo}");
            assert_eq!(menus.activity.iter().filter(|line| line.label == label && line.failure.is_none()).count(), 1, "{repo}");
            assert_eq!(runner.run(&git(&root.join(repo)).args(["show-ref", "--verify", "--quiet", "refs/remotes/origin/batch-fetch-probe"])).unwrap().code, 0);
        }
    });
}

#[gpui_kit::test]
fn toolbar_option_fetch_reaches_a_sibling_when_the_active_repository_has_no_remote(cx: &mut TestAppContext) {
    use gpui_kit::Modifiers;
    use hj_desk_core::{git::git, run::Runner as _};

    let (handle, desk) = crate::tests::open_demo(cx);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    add_pay_to_shop(cx, handle, &desk);
    let (runner, shop) = cx.read(|cx| {
        let desk = desk.read(cx);
        assert!(matches!(desk.snapshot.repo_env("pay").unwrap().tracking, action::Tracking::NoRemote));
        let session = desk.session.as_ref().unwrap();
        (session.backend.demo_runner.as_ref().unwrap().clone(), session.config.repo("shop").unwrap().path.clone())
    });
    runner.run(&git(&shop.with_file_name("origin.git")).args(["update-ref", "refs/heads/option-fetch-probe", "refs/heads/main"])).unwrap().ok().unwrap();
    let fetched = || runner.run(&git(&shop).args(["show-ref", "--verify", "--quiet", "refs/remotes/origin/option-fetch-probe"])).unwrap().code == 0;
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.click("toolbar-repo", cx);
        window.render_frame(cx);
        let mut menu = window.within("popup-menu");
        let pay = menu.find_by_label("pay").path().last().unwrap().clone();
        menu.click(pay, cx);
        window.render_frame(cx);
        assert_eq!(window.find("toolbar-repo").label(), Some("Repository pay"));
        window.click("toolbar-fetch", cx);
        assert!(desk.read(cx).menus.running.is_empty());
        assert!(window.notifications(cx).is_empty());
        assert!(!fetched());
        window.click_with_modifiers("toolbar-fetch", Modifiers { alt: true, ..Modifiers::default() }, cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert!(fetched(), "Option-Fetch must reach shop even though pay has no remote");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.notifications(cx).len(), 1);
        assert_eq!(window.find("action-toast-message").label(), Some("Fetch all remotes: no remote · pay"));
        window.find("action-toast-activity");
    })
    .unwrap();
}

#[gpui_kit::test]
fn toolbar_push_toast_names_the_branch_and_repository_only_on_multi_repo_desks(cx: &mut TestAppContext) {
    let (handle, desk) = crate::tests::open_demo(cx);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    let branch = cx.read(|cx| desk.read(cx).snapshot.repo_env("shop").unwrap().head().unwrap().to_owned());
    let push = |cx: &mut TestAppContext, label: &str| {
        cx.update_window(handle, |_, window, cx| {
            cx.set_reduce_motion(true);
            window.render_frame(cx);
            window.click("toolbar-push", cx);
        })
        .unwrap();
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find("action-toast-message").label(), Some(label));
        })
        .unwrap();
    };
    push(cx, "Push — done");
    cx.executor().advance_clock(Duration::from_secs(6));
    cx.run_until_parked();
    add_pay_to_shop(cx, handle, &desk);
    push(cx, &format!("Pushed {branch} · shop"));
}

#[gpui_kit::test]
fn action_notifications_distinguish_a_created_pr_from_a_failed_ticket_move(cx: &mut TestAppContext) {
    let (handle, desk) = crate::tests::open_demo(cx);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    cx.update_window(handle, |_, window, cx| {
        desk.update(cx, |desk, cx| {
            let mut pr = desk.snapshot.repos.iter().flat_map(|repo| &repo.prs).next().unwrap().clone();
            pr.id = 314;
            let seq = desk.menus.sequence;
            desk.menus.sequence += 1;
            desk.menus.running.insert(
                seq,
                Running::new(
                    Target::Repo { repo: "shop".into() },
                    "pr.start".into(),
                    "Create pull request".into(),
                    Lane::Repo("shop".into()),
                    Task::ready(()),
                    cx.background_executor().now(),
                ),
            );
            let report = Report {
                done: vec!["open a pull request in shop".into()],
                failed: Some(("move ABC-1 to In Review".into(), "no matching transition".into())),
                created: vec![pr],
                ..Report::default()
            };
            let completion = ActionCompletion { sync: None, fetch_forge: false, view_repo: None, success_toast: true, on_done: None };
            desk.finish_action(seq, report, completion, window, cx);
        });
        window.render_frame(cx);
        let expected = "Pull request #314 created; could not move ABC-1 to In Review: no matching transition";
        assert_eq!(window.find("menu-action-failed").label(), Some(expected));
        assert_eq!(window.find("action-toast-message").label(), Some(expected));
    })
    .unwrap();
    cx.run_until_parked();
    cx.executor().advance_clock(Duration::from_millis(600));
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.click("action-toast-activity", cx);
        window.render_frame(cx);
        window.within("menu-activity-log").find_by_label("no matching transition");
    })
    .unwrap();
}

#[gpui_kit::test]
fn action_notifications_clear_stale_status_when_switching_desks(cx: &mut TestAppContext) {
    let (handle, desk) = crate::tests::open_demo(cx);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    cx.update_window(handle, |_, window, cx| {
        desk.update(cx, |desk, cx| desk.action_error("Shop action failed", window, cx));
        window.render_frame(cx);
        assert_eq!(window.find("menu-action-failed").label(), Some("Shop action failed"));
        desk.update(cx, |desk, cx| desk.switch_desk(PAY, window, cx));
        window.render_frame(cx);
        assert!(window.find_all("menu-action-failed").is_empty());
    })
    .unwrap();
}

#[gpui_kit::test]
fn action_notifications_keep_clear_of_toolbar_status_and_bulk_controls(cx: &mut TestAppContext) {
    let (handle, desk) = super::super::tickets::open_work_start_fixture(cx);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.click("tickets-row-ABC-1", cx);
        window.click_with_modifiers("tickets-row-ABC-2", gpui_kit::Modifiers { platform: true, ..Default::default() }, cx);
        move_fixture_ticket(&desk, window, cx);
    })
    .unwrap();
    cx.run_until_parked();
    let assert_clear = |window: &mut Window, cx: &mut gpui_kit::App| {
        window.refresh();
        window.render_frame(cx);
        let toast = window.find("notification").bounds();
        let status = window.find("desk-status").bounds();
        assert!((toast.center().x - status.center().x).abs() <= px(1.));
        assert!(toast.bottom() < status.top(), "toast {toast:?}; status {status:?}");
        for id in ["desk-toolbar-row", "desk-status", "tickets-bulk"] {
            assert!(!toast.intersects(&window.find(id).bounds()), "toast overlaps {id}");
        }
    };
    // Sample the visible entrance and the settled card. The old 96 px slide
    // stayed clear only once it had finished.
    cx.update_window(handle, |_, window, cx| window.render_frame(cx)).unwrap();
    for elapsed in [40, 80, 480] {
        cx.executor().advance_clock(Duration::from_millis(elapsed));
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| assert_clear(window, cx)).unwrap();
    }
    cx.update_window(handle, |_, window, cx| {
        window.clear_notifications(cx);
        window.refresh();
        window.render_frame(cx);
    })
    .unwrap();
    cx.executor().advance_clock(Duration::from_millis(80));
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| assert_clear(window, cx)).unwrap();
    cx.executor().advance_clock(Duration::from_millis(240));
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.find_all("notification").is_empty());
    })
    .unwrap();
}

#[gpui_kit::test]
fn cancel_does_not_delete_and_failed_action_opens_activity(cx: &mut TestAppContext) {
    let (handle, desk) = crate::tests::open_demo(cx);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    invoke(cx, handle, &desk, "branch.delete", PAGING);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.find_by_label("Delete");
        let cancel = window.find_by_label("Cancel");
        window.click(cancel.path().last().unwrap().clone(), cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        assert!(!window.has_active_dialog(cx));
        desk.update(cx, |desk, cx| {
            assert!(desk.menus.activity.is_empty());
            let target = branch(desk, "shop", PAGING);
            desk.invoke_with(target, "branch.rename", Answers::from([("name".into(), "dev".into())]), None, window, cx);
        });
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let failure = window.within("desk-status").find("menu-action-failed");
        assert!(failure.label().is_some_and(|label| label.contains(" failed: ") && !label.contains('\n')));
        window.click("menu-action-failed", cx);
        window.render_frame(cx);
        window.find("desk-activity");
        window.find("menu-activity-log");
        let desk = desk.read(cx);
        assert!(desk.menus.activity.front().is_some_and(|line| line.failure.is_some() && line.step.contains("already exists")));
        assert_eq!(desk.menus.last_request.as_ref().unwrap().answers.as_ref().unwrap()["name"], "dev");
        assert!(desk.session.as_ref().unwrap().backend.config_path.parent().unwrap().join("audit.jsonl").is_file());
        branch(desk, "shop", PAGING);
        window.press("cmd-l", cx);
        assert!(window.try_find("desk-activity").is_none());
    })
    .unwrap();
}

fn changed_stash_survives(cx: &mut TestAppContext, refresh: bool) {
    let (handle, desk) = crate::tests::open_demo(cx);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    let (backend, path) = cx.read(|cx| {
        let desk = desk.read(cx);
        (desk.session.as_ref().unwrap().backend.clone(), desk.snapshot.repo_env("shop").unwrap().path.clone())
    });
    let initial = git::stashes(backend.runner.as_ref(), &path).unwrap();
    cx.update_window(handle, |_, window, cx| {
        desk.update(cx, |desk, cx| desk.invoke(Target::Stash { repo: "shop".into(), name: initial[0].name.clone() }, "stash.drop", window, cx));
        assert!(window.has_active_dialog(cx));
    })
    .unwrap();
    std::fs::write(path.join("README.md"), "New change from a second editor\n").unwrap();
    backend.runner.run(&hj_desk_core::run::Cmd::new("git").args(["-C", path.to_str().unwrap(), "stash", "push", "-m", "New stash"])).unwrap().ok().unwrap();
    let changed = git::stashes(backend.runner.as_ref(), &path).unwrap();
    assert_eq!(changed.len(), initial.len() + 1);
    if refresh {
        cx.update_window(handle, |_, window, cx| {
            desk.update(cx, |desk, cx| desk.refresh(RefreshKind::Keep, window, cx));
        })
        .unwrap();
        cx.run_until_parked();
    }
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let delete = window.find_by_label("Delete");
        window.click(delete.path().last().unwrap().clone(), cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert_eq!(git::stashes(backend.runner.as_ref(), &path).unwrap(), changed);
    cx.read(|cx| assert!(desk.read(cx).menus.message.as_ref().is_some_and(|status| status.text().contains("stash@{0} changed"))));
}

#[gpui_kit::test]
fn stash_confirm_rejects_a_selector_changed_in_the_snapshot(cx: &mut TestAppContext) {
    changed_stash_survives(cx, true);
}

#[gpui_kit::test]
fn stash_run_rejects_a_selector_changed_after_the_snapshot(cx: &mut TestAppContext) {
    changed_stash_survives(cx, false);
}

#[gpui_kit::test]
fn undo_and_redo_keep_commit_titles_in_the_menu_and_history_but_not_progress(cx: &mut TestAppContext) {
    let (handle, desk) = crate::tests::open_demo(cx);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    let title = "PRIVATE-COMMIT-SENTINEL";
    cx.update_window(handle, |_, window, cx| {
        desk.update(cx, |desk, cx| {
            let session = desk.session.as_ref().unwrap();
            let dir = &session.config.repo("shop").unwrap().path;
            session.backend.runner.run(&git::git(dir).args(["commit", "--allow-empty", "-m", title])).unwrap().ok().unwrap();
            desk.refresh(RefreshKind::Keep, window, cx);
        });
    })
    .unwrap();
    cx.run_until_parked();
    for (id, verb) in [("repo.undo", "Undo"), ("repo.redo", "Redo")] {
        let menu = format!("{verb} commit \"{title}\"");
        cx.update_window(handle, |_, window, cx| {
            desk.update(cx, |desk, cx| {
                let target = Target::Repo { repo: "shop".into() };
                assert_eq!(desk.action_item(&target, id).unwrap().label, menu);
                desk.invoke(target, id, window, cx);
                let running = desk.menus.running.values_mut().next().unwrap();
                running.started = cx.background_executor().now() - Duration::from_millis(300);
                assert_eq!(running.footer_label, format!("{verb} · shop"));
                assert_eq!(running.git_label, format!("Show Git logs for {verb} in shop"));
            });
            window.render_frame(cx);
            assert!(!window.find("footer-open-activity").label().unwrap().contains(title));
        })
        .unwrap();
        cx.run_until_parked();
        cx.read(|cx| assert_eq!(desk.read(cx).menus.activity.front().unwrap().label, menu));
    }
}

#[gpui_kit::test]
fn commit_footer_shows_only_the_steps_of_a_multi_step_action(cx: &mut TestAppContext) {
    use std::{cell::RefCell, rc::Rc};

    const MESSAGE: &str = "PRIVATE-COMMIT-SENTINEL";
    let (handle, desk) = crate::tests::open_demo(cx);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    let shown = Rc::new(RefCell::new(Vec::new()));
    let _observe = cx.update(|cx| {
        let shown = shown.clone();
        cx.observe(&desk, move |desk, cx| {
            if desk.read(cx).menus.running.values().any(|job| job.phase.is_some()) {
                cx.update_window(handle, |_, window, cx| {
                    window.render_frame(cx);
                    let detail = window.find("footer-activity-detail");
                    shown.borrow_mut().push(detail.label().unwrap().to_owned());
                })
                .unwrap();
            }
        })
    });

    for push in [false, true] {
        cx.update_window(handle, |_, window, cx| {
            desk.update(cx, |desk, cx| {
                let session = desk.session.as_ref().unwrap();
                let dir = session.config.repo("shop").unwrap().path.clone();
                std::fs::write(dir.join("README.md"), format!("local change, push={push}")).unwrap();
                session.backend.runner.run(&git::git(&dir).args(["add", "README.md"])).unwrap().ok().unwrap();
                let answers = Answers::from([("message".into(), MESSAGE.into()), ("push".into(), push.to_string())]);
                desk.invoke_with(Target::Changes { dir }, "changes.commit", answers, None, window, cx);
                let job = desk.menus.running.values_mut().next().unwrap();
                job.started = cx.background_executor().now() - Duration::from_millis(300);
                assert!(job.phases.iter().all(|label| !label.contains(MESSAGE)));
                assert_eq!(job.phases.is_empty(), !push);
            });
            window.render_frame(cx);
            assert!(!window.find("footer-open-activity").label().unwrap().contains(MESSAGE));
            assert!(window.try_find("footer-activity-detail").is_none());
        })
        .unwrap();
        cx.run_until_parked();
        cx.read(|cx| assert!(desk.read(cx).menus.running.is_empty()));
        if !push {
            assert!(shown.borrow().is_empty());
        }
    }
    shown.borrow_mut().dedup();
    assert_eq!(*shown.borrow(), ["Committing", "Pushing"]);
}

#[gpui_kit::test]
fn repo_actions_serialize_and_free_copy_runs_without_waiting(cx: &mut TestAppContext) {
    let (handle, desk) = crate::tests::open_demo(cx);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    cx.update_window(handle, |_, window, cx| {
        desk.update(cx, |desk, cx| {
            let target = branch(desk, "shop", PAGING);
            let dev = branch(desk, "shop", "dev");
            desk.invoke(target.clone(), "worktree.create", window, cx);
            desk.invoke(dev.clone(), "branch.checkout", window, cx);
            desk.invoke(target.clone(), "copy.name", window, cx);
            assert_eq!(desk.menus.running.len(), 2);
            assert_eq!(desk.menus.pending.len(), 1);
            assert!(desk.menus.is_running(&target, "worktree.create"));
            assert!(desk.menus.is_running(&target, "copy.name"));
            assert!(!desk.menus.is_running(&dev, "branch.checkout"));
            assert_eq!(desk.menus.running.first_key_value().unwrap().1.action, "worktree.create");
        });
    })
    .unwrap();
    cx.run_until_parked();
    cx.read(|cx| {
        let desk = desk.read(cx);
        assert!(desk.menus.pending.is_empty() && desk.menus.running.is_empty());
        let mut log = desk.menus.activity.iter();
        let checkout = log.position(|line| line.step.contains("checkout dev"));
        assert!(checkout.is_some() && log.any(|line| line.step.contains("worktree add")));
    });
}

#[gpui_kit::test]
fn comment_launch_waits_for_an_inflight_start_in_the_same_repository(cx: &mut TestAppContext) {
    let (handle, desk) = crate::tests::open_demo(cx);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    let runner = cx.read(|cx| desk.read(cx).session.as_ref().unwrap().backend.demo_runner.clone().unwrap());
    runner.clear_herdr_spaces();
    let offset = runner.commands().len();
    let key = TicketKey::parse(hj_desk_core::fixture::demo_keys::RESET_MAIL).unwrap();
    cx.update_window(handle, |_, window, cx| {
        desk.update(cx, |desk, cx| {
            assert!(desk.show_ticket_detail(key, None, window, cx));
            desk.reveal_detail_comment("1".into());
        });
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.click("detail-comment-herdr-1", cx);
        window.render_frame(cx);
        assert_eq!(window.find("comment-herdr-target").label(), Some("Start new agent"));
        let start = "git.agent:claude";
        desk.update(cx, |desk, cx| {
            let target = branch(desk, "shop", MAIL);
            desk.invoke_with(target.clone(), start, Answers::new(), None, window, cx);
            assert!(desk.menus.is_running(&target, start));
        });
        // Before the GPUI executor polls either worker, the first launch
        // must own the lane and the comment launch must be queued behind it.
        window.click("comment-herdr-submit", cx);
        assert_eq!(desk.read(cx).menus.pending.len(), 1);
    })
    .unwrap();
    cx.run_until_parked();
    let commands = runner.commands();
    let responses: Vec<_> = commands[offset..].iter().filter(|cmd| cmd.program == "herdr-app" && cmd.args.first().is_some_and(|verb| verb == "do")).collect();
    assert_eq!(responses.iter().filter(|cmd| cmd.args[1] == "space.new").count(), 1);
    let tabs: Vec<_> =
        responses.iter().filter(|cmd| cmd.args[1] == "tab.new").map(|cmd| serde_json::from_str::<serde_json::Value>(&cmd.args[2]).unwrap()).collect();
    assert_eq!(tabs.len(), 2);
    assert_eq!(tabs[0]["space"], tabs[1]["space"]);
    assert!(tabs[1]["task"].as_str().unwrap().contains("[Target comment]"));
}

#[gpui_kit::test]
fn view_only_hide_is_immediate_and_scoped_to_the_target_repository(cx: &mut TestAppContext) {
    let (handle, desk) = crate::tests::open_demo(cx);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    let before = cx.read(|cx| desk.read(cx).snapshot.clone());
    invoke(cx, handle, &desk, "view.hide", "main");
    cx.read(|cx| {
        let desk = desk.read(cx);
        let rows = model::rows(&desk.snapshot, &desk.ui);
        let has_main = |id| rows.iter().any(|row| matches!(row, model::Row::Branch { repo, branch } if repo == id && branch.name == "main"));
        assert!(!has_main("shop") && has_main("pay"));
        assert!(Arc::ptr_eq(&before, &desk.snapshot));
        assert!(desk.menus.activity.is_empty());
    });
}
