use super::*;
use crate::demo::{DemoRunner, SHOP};
use gpui_kit::{AnyWindowHandle, TestAppContext, test::TestWindowExt as _};
use hj_desk_core::{
    fixture::{demo_keys, ticket},
    git,
    run::Runner,
};

fn frame(cx: &mut TestAppContext, handle: AnyWindowHandle, f: impl FnOnce(&mut Window, &mut App)) {
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        f(window, cx);
    })
    .unwrap();
    cx.run_until_parked();
}

fn open(cx: &mut TestAppContext, count: usize, read_only: bool) -> (AnyWindowHandle, Arc<DemoRunner>, RepoEnv) {
    let mut tickets = vec![ticket("ABC-241", "Tweak copy", "To Do", None), ticket("ABC-448", "Fix startup crash", "Open", None)];
    tickets[1].kind = "Bug".into();
    tickets.truncate(count);
    open_with_tickets(cx, tickets, read_only)
}

fn open_with_tickets(cx: &mut TestAppContext, tickets: Vec<Ticket>, read_only: bool) -> (AnyWindowHandle, Arc<DemoRunner>, RepoEnv) {
    open_fixture(cx, tickets, read_only, false)
}

fn open_fixture(cx: &mut TestAppContext, tickets: Vec<Ticket>, read_only: bool, linked_repo: bool) -> (AnyWindowHandle, Arc<DemoRunner>, RepoEnv) {
    let (mut config, backend) = crate::demo::build().unwrap();
    config.desk_mut(SHOP).unwrap().read_only = read_only;
    let runner = backend.demo_runner.as_ref().unwrap().clone();
    if linked_repo {
        let repo = config.repos.iter_mut().find(|repo| repo.id == "shop").unwrap();
        let linked = repo.path.with_file_name("shop-linked");
        runner
            .run(&git::git(&repo.path).args(["worktree", "add", "-b", "review/current-checkout"]).arg(linked.to_string_lossy()).arg("main"))
            .unwrap()
            .ok()
            .unwrap();
        repo.path = linked.canonicalize().unwrap();
    }
    let (handle, desk) = super::super::cache_tests::open_with(cx, config, backend, Duration::ZERO);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    let repo = cx.read(|cx| desk.read(cx).snapshot.repo_env("shop").unwrap().clone());
    cx.update_window(handle, |_, window, cx| {
        desk.update(cx, |desk, cx| desk.open_auto_start_work(tickets, window, cx));
    })
    .unwrap();
    cx.run_until_parked();
    (handle, runner, repo)
}

fn new_branches(runner: &DemoRunner, repo: &RepoEnv) -> Vec<String> {
    git::worktrees(runner, &repo.path)
        .unwrap()
        .into_iter()
        .filter_map(|tree| tree.branch)
        .filter(|branch| branch.contains("ABC-241") || branch.contains("ABC-448"))
        .collect()
}

fn launches(runner: &DemoRunner) -> Vec<hj_desk_core::run::Cmd> {
    runner
        .commands()
        .into_iter()
        .filter(|cmd| {
            (cmd.program == "hj-team" && cmd.args[0] == "launch") || (cmd.program == "herdr-app" && cmd.args.starts_with(&["do".into(), "tab.new".into()]))
        })
        .collect()
}

fn tab(cmd: &hj_desk_core::run::Cmd) -> serde_json::Value {
    assert_eq!(cmd.program, "herdr-app");
    serde_json::from_str(&cmd.args[2]).unwrap()
}

fn sends_to_existing_agent(cx: &mut TestAppContext, configured: bool) {
    let (mut config, backend) = crate::demo::build().unwrap();
    if !configured {
        config.desk_mut(SHOP).unwrap().repos.clear();
        config.save(&backend.config_path).unwrap();
    }
    let runner = backend.demo_runner.as_ref().unwrap().clone();
    let (handle, desk) = super::super::cache_tests::open_with(cx, config, backend, Duration::ZERO);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    let mut label = String::new();
    frame(cx, handle, |window, cx| {
        label = if configured {
            desk.update(cx, |desk, _| {
                let label = running_agents::fixture_main_agent(desk);
                let terminals = &mut Arc::make_mut(&mut desk.snapshot).terminals;
                let template = terminals.last().unwrap().clone();
                terminals.extend((0..8).map(|idx| herdr::Terminal {
                    address: format!("demo-extra-{idx}"),
                    parent: None,
                    name: Some(format!("Additional running agent {idx}")),
                    ..template.clone()
                }));
                label
            })
        } else {
            let snapshot = &desk.read(cx).snapshot;
            let other = snapshot.terminals.iter().find(|t| t.address == "demo-try").unwrap();
            format!("Refund experiment · Idle · codex · Other Herdr · {}", other.cwd.as_ref().unwrap().display())
        };
        // Go through the real bulk bar, including the empty Repository Desk.
        window.click("tickets-row-ABC-134", cx);
        assert_ne!(window.find("tickets-bulk-start-agent").disabled(), Some(true));
        window.click("tickets-bulk-start-agent", cx);
    });
    let offset = runner.commands().len();
    frame(cx, handle, |window, cx| {
        let existing = window.find("start-auto-existing-agent");
        assert_eq!(existing.label(), Some("Existing agent"));
        assert_eq!(existing.role(), Some(Role::Button));
        if !configured {
            assert!(window.try_find("start-auto-repo").is_none());
            assert_eq!(window.find("start-auto-submit").disabled(), Some(true));
        }
        window.click("start-auto-existing-agent", cx);
    });
    frame(cx, handle, |window, cx| {
        if configured {
            assert!(window.find("popup-menu").bounds().size.height <= px(250.));
        }
        let mut menu = window.within("popup-menu");
        let item = menu.find_by_label(&label);
        if configured {
            assert!(item.bounds().size.height > px(24.), "a scrolling menu must leave space for both text lines");
        }
        let item = item.path().last().unwrap().clone();
        menu.click(item, cx);
    });
    assert_eq!(runner.commands().len(), offset, "classifying or picking does not query Herdr");
    frame(cx, handle, |window, cx| {
        assert!(window.try_find("start-auto-branches").is_none());
        assert!(window.try_find("start-auto-worktree").is_none());
        assert!(window.try_find("start-auto-server").is_none());
        assert_eq!(window.find("start-auto-submit").label(), Some("Send to Herdr"));
        window.click("start-auto-submit", cx);
    });
    let commands = runner.commands();
    let sends: Vec<_> = commands[offset..].iter().filter(|cmd| cmd.program == "hc" && cmd.args.first().is_some_and(|arg| arg == "send")).collect();
    assert_eq!(sends.len(), 1);
    assert_eq!(sends[0].args[..3], ["send", "--", if configured { "demo-main-agent" } else { "demo-try" }]);
    let prompt = &sends[0].args[3];
    for expected in ["[ABC-134]", "Do not create a branch or Worktree", "## Tickets", "read-only"] {
        assert!(prompt.contains(expected), "missing {expected}: {prompt}");
    }
    assert!(launches(&runner).is_empty());
    assert!(!commands[offset..].iter().any(|cmd| cmd.program == "git" && cmd.args.iter().any(|arg| matches!(arg.as_str(), "add" | "push" | "checkout"))));
}

#[gpui_kit::test]
fn auto_start_sends_to_a_project_agent_without_starting_a_branch(cx: &mut TestAppContext) {
    sends_to_existing_agent(cx, true);
}

#[gpui_kit::test]
fn auto_start_sends_to_other_herdr_when_the_desk_has_no_repository(cx: &mut TestAppContext) {
    sends_to_existing_agent(cx, false);
}

#[gpui_kit::test]
fn auto_start_links_only_tickets_from_the_work_items_tracker(cx: &mut TestAppContext) {
    let (mut config, backend) = crate::demo::build_inbox_fixture().unwrap();
    let shop = config.desk_mut(SHOP).unwrap();
    let mut second = shop.trackers[0].clone();
    second.id = "other-jira".into();
    shop.trackers.push(second);
    config.save(&backend.config_path).unwrap();
    let (handle, desk) = super::super::cache_tests::open_with(cx, config, backend, Duration::ZERO);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    let mut foreign = ticket("ABC-140", "Same key from another Tracker", "Open", None);
    foreign.source = Some(TrackerSource::new(SHOP, "other-jira"));
    let mut local = ticket("ABC-136", "Ticket from the Work Item's Tracker", "Open", None);
    local.source = Some(TrackerSource::new(SHOP, "jira"));
    frame(cx, handle, |window, cx| {
        desk.update(cx, |desk, cx| desk.open_auto_start_work(vec![foreign, local], window, cx));
    });
    frame(cx, handle, |window, cx| window.click("start-auto-existing-agent", cx));
    frame(cx, handle, |window, _| {
        let rows = window.within("popup-menu").find_all_by_role(Role::MenuItem);
        let row = |name: &str| rows.iter().find(|row| row.label().is_some_and(|label| label.starts_with(name))).unwrap();
        let foreign_agent = row("Fixture review · ");
        assert!(foreign_agent.label().unwrap().contains(" · This project · "), "{:?}", foreign_agent.label());
        assert_ne!(foreign_agent.disabled(), Some(true));
        assert!(row("Password reset mail · ").label().unwrap().contains(" · Linked · "));
    });
}

#[gpui_kit::test]
fn auto_start_combined_creates_one_multi_ticket_branch_and_starts_a_team(cx: &mut TestAppContext) {
    let (handle, runner, repo) = open(cx, 2, false);
    frame(cx, handle, |window, cx| {
        let recommendation = window.find("start-auto-recommendation");
        assert!(recommendation.label().unwrap().contains("Team: jira-ticket-delivery"));
        assert_ne!(window.find("start-auto-submit").disabled(), Some(true));
        window.click("start-auto-submit", cx);
    });
    assert_eq!(new_branches(&runner, &repo), ["feature/ABC-241,ABC-448-tweak-copy"]);
    let jobs = launches(&runner);
    assert_eq!(jobs.len(), 1);
    assert_eq!(jobs[0].program, "hj-team");
    assert_eq!(jobs[0].args[1], "jira-ticket-delivery");
    assert!(jobs[0].args.last().unwrap().contains("shared branch `feature/ABC-241,ABC-448-tweak-copy`"));
    assert_ne!(jobs[0].cwd.as_ref(), Some(&repo.path));
}

fn open_named(cx: &mut TestAppContext, summary: &str) -> (AnyWindowHandle, Arc<DemoRunner>, RepoEnv) {
    let (mut config, backend) = crate::demo::build().unwrap();
    config.branch.generator = vec![crate::demo::BRANCH_NAMER.into()];
    let runner = backend.demo_runner.as_ref().unwrap().clone();
    runner.set_branch_summary(summary);
    let (handle, desk) = super::super::cache_tests::open_with(cx, config, backend, Duration::ZERO);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    let repo = cx.read(|cx| desk.read(cx).snapshot.repo_env("shop").unwrap().clone());
    // A Jira search leaves the description out; Start reads it from the Tracker.
    let tickets =
        vec![ticket(demo_keys::RESET_MAIL, "Password reset mail links to staging", "진행 중", None), ticket("ABC-448", "Fix startup crash", "Open", None)];
    frame(cx, handle, |window, cx| desk.update(cx, |desk, cx| desk.open_auto_start_work(tickets, window, cx)));
    (handle, runner, repo)
}

#[gpui_kit::test]
fn auto_start_names_new_branches_from_the_ticket_descriptions(cx: &mut TestAppContext) {
    let reset = demo_keys::RESET_MAIL;
    let (handle, runner, repo) = open_named(cx, &format!("ALL: Mail link host per environment\n{reset}: reset mail link host\nABC-448: startup crash fix\n"));
    let namer = runner.commands().into_iter().filter(|cmd| cmd.program == crate::demo::BRANCH_NAMER).collect::<Vec<_>>();
    assert_eq!(namer.len(), 1, "one generator call names every mode");
    let stdin = namer[0].stdin.as_deref().unwrap();
    for text in
        [format!("## {reset}\nTitle: Password reset mail links to staging"), "takes its link host from the staging settings".into(), "## ABC-448".into()]
    {
        assert!(stdin.contains(&text), "missing {text}: {stdin}");
    }
    assert_eq!(namer[0].cwd.as_ref(), Some(&repo.path));
    let combined = format!("feature/{reset},ABC-448-mail-link-host-per-environment");
    frame(cx, handle, |window, cx| {
        assert!(window.try_find("start-auto-naming").is_none());
        assert!(window.try_find("start-auto-naming-note").is_none());
        assert_ne!(window.find("start-auto-submit").disabled(), Some(true));
        window.click("start-auto-submit", cx);
    });
    assert_eq!(new_branches(&runner, &repo), [combined.as_str()]);
    assert!(launches(&runner)[0].args.last().unwrap().contains(&format!("shared branch `{combined}`")));
}

#[gpui_kit::test]
fn auto_start_parallel_names_each_branch_from_its_own_ticket(cx: &mut TestAppContext) {
    let reset = demo_keys::RESET_MAIL;
    let (handle, runner, repo) = open_named(cx, &format!("ALL: mail link host\n{reset}: reset mail link host\nABC-448: startup crash fix\n"));
    frame(cx, handle, |window, cx| window.click("start-auto-mode-parallel", cx));
    frame(cx, handle, |window, cx| window.click("start-auto-submit", cx));
    let trees = git::worktrees(runner.as_ref(), &repo.path).unwrap();
    let mut branches =
        trees.into_iter().filter_map(|tree| tree.branch).filter(|branch| branch.contains("ABC-448") || branch.contains("link-host")).collect::<Vec<_>>();
    branches.sort();
    assert_eq!(branches, [format!("feature/{reset}-reset-mail-link-host"), "feature/ABC-448-startup-crash-fix".to_owned()]);
}

#[gpui_kit::test]
fn auto_start_names_by_title_when_the_generator_gives_no_summary(cx: &mut TestAppContext) {
    let (handle, runner, repo) = open_named(cx, "쿠폰 필터\n");
    let reset = demo_keys::RESET_MAIL;
    frame(cx, handle, |window, cx| {
        let note = window.find("start-auto-naming-note").label().unwrap().to_owned();
        assert_eq!(note, format!("{} gave no branch summary · Named by title", crate::demo::BRANCH_NAMER));
        assert_ne!(window.find("start-auto-submit").disabled(), Some(true));
        window.click("start-auto-submit", cx);
    });
    assert_eq!(new_branches(&runner, &repo), [format!("feature/{reset},ABC-448-password-reset-mail-links-to-staging")]);
}

#[gpui_kit::test]
fn auto_start_launch_options_follow_mode_and_repository_and_submit_the_effective_values(cx: &mut TestAppContext) {
    const WORKTREE: &str = "start-auto-worktree";
    const SERVER: &str = "start-auto-server";
    let (mut config, backend) = crate::demo::build().unwrap();
    config.desk_mut(SHOP).unwrap().repos.push("pay".into());
    let shop = config.repos.iter_mut().find(|repo| repo.id == "shop").unwrap();
    shop.start_server = true;
    let folder = shop.path.clone();
    let pay = config.repos.iter_mut().find(|repo| repo.id == "pay").unwrap();
    pay.worktree = false;
    pay.start_server = true;
    assert!(pay.server.is_none());
    config.save(&backend.config_path).unwrap();
    let runner = backend.demo_runner.as_ref().unwrap().clone();
    let (handle, desk) = super::super::cache_tests::open_with(cx, config, backend, Duration::ZERO);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    let tickets = vec![ticket("ABC-241", "Tweak copy", "To Do", None), ticket("ABC-448", "Fix startup crash", "Open", None)];
    frame(cx, handle, |window, cx| desk.update(cx, |desk, cx| desk.open_auto_start_work(tickets, window, cx)));

    frame(cx, handle, |window, cx| {
        for (id, label) in [(WORKTREE, "Create worktree"), (SERVER, "Start local dev server")] {
            let node = window.find(id);
            assert_eq!(node.label(), Some(label));
            assert_eq!(node.role(), Some(Role::CheckBox));
            assert_eq!(node.checked(), Some(true));
            assert_ne!(node.disabled(), Some(true));
        }
        window.click(WORKTREE, cx);
        assert_eq!(window.find(WORKTREE).checked(), Some(false));
        assert_eq!(window.find("start-auto-checkout-note").label(), Some("Switch the existing checkout to the new branch"));
        window.click("start-auto-mode-current", cx);
    });
    frame(cx, handle, |window, cx| {
        assert_eq!(window.find(WORKTREE).checked(), Some(false));
        assert_eq!(window.find(WORKTREE).disabled(), Some(true));
        assert_ne!(window.find(SERVER).disabled(), Some(true));
        window.click("start-auto-mode-parallel", cx);
    });
    frame(cx, handle, |window, cx| {
        assert_eq!(window.find(WORKTREE).checked(), Some(true));
        assert_eq!(window.find(WORKTREE).disabled(), Some(true));
        assert_eq!(window.find(SERVER).label(), Some("Start a local dev server for each branch"));
        assert_eq!(window.find(SERVER).checked(), Some(true));
        window.click("start-auto-mode-combined", cx);
        assert_eq!(window.find(WORKTREE).checked(), Some(false));
        window.click("start-auto-repo", cx);
    });
    let pick_repo = |window: &mut Window, cx: &mut App, name| {
        let mut menu = window.within("popup-menu");
        let row = menu.find_by_label(name).path().last().unwrap().clone();
        menu.click(row, cx);
    };
    frame(cx, handle, |window, cx| pick_repo(window, cx, "pay"));
    frame(cx, handle, |window, cx| {
        assert_eq!(window.find(SERVER).checked(), Some(false));
        assert_eq!(window.find(SERVER).disabled(), Some(true));
        assert_eq!(window.find(WORKTREE).checked(), Some(false));
        window.click("start-auto-repo", cx);
    });
    frame(cx, handle, |window, cx| pick_repo(window, cx, "shop"));
    let trees_before = git::worktrees(runner.as_ref(), &folder).unwrap().len();
    frame(cx, handle, |window, cx| {
        assert_eq!(window.find(WORKTREE).checked(), Some(true));
        assert_eq!(window.find(SERVER).checked(), Some(true));
        window.click(WORKTREE, cx);
        window.click("start-auto-submit", cx);
    });
    cx.read(|cx| {
        let request = desk.read(cx).menus.last_request.as_ref().unwrap();
        assert_eq!(request.id, action::START_AUTO);
        let input: serde_json::Value = serde_json::from_str(&request.answers.as_ref().unwrap()["request"]).unwrap();
        assert_eq!(input["create_worktree"], false);
        assert_eq!(input["start_server"], true);
    });
    let trees = git::worktrees(runner.as_ref(), &folder).unwrap();
    assert_eq!(trees.len(), trees_before);
    let branch = trees.iter().find(|tree| tree.path == folder).unwrap().branch.as_deref().unwrap();
    assert!(branch.contains("ABC-241,ABC-448"));
    let commands = runner.commands();
    let server = commands.iter().find(|cmd| cmd.args.contains(&format!("hj-desk.server={branch}"))).unwrap();
    assert_eq!(&server.argv()[5..7], ["--cwd", folder.to_str().unwrap()]);
}

#[gpui_kit::test]
fn auto_start_long_combined_ref_is_blocked_but_current_branch_can_start(cx: &mut TestAppContext) {
    // 31 seven-byte keys and 30 commas plus this four-byte suffix exceed the 250-byte lockable leaf limit.
    let tickets = (100..131).map(|n| ticket(&format!("ABC-{n}"), "abc", "To Do", None)).collect();
    let (over_limit, runner, _) = open_with_tickets(cx, tickets, false);
    frame(cx, over_limit, |window, cx| {
        assert_eq!(window.find("start-auto-submit").disabled(), Some(true));
        assert!(window.find("start-auto-error").label().unwrap().contains("Branch name is too long"));
        window.click("start-auto-mode-current", cx);
    });
    frame(cx, over_limit, |window, cx| {
        assert!(window.try_find("start-auto-error").is_none());
        assert_ne!(window.find("start-auto-submit").disabled(), Some(true));
        window.click("start-auto-cancel", cx);
    });
    assert!(launches(&runner).is_empty());
}

#[gpui_kit::test]
fn auto_start_current_runs_in_place_with_manual_override_and_scoped_commit_protocol(cx: &mut TestAppContext) {
    let (handle, runner, repo) = open(cx, 2, true);
    let before_branches = git::branches(runner.as_ref(), &repo.path).unwrap();
    let before_trees = git::worktrees(runner.as_ref(), &repo.path).unwrap();
    frame(cx, handle, |window, cx| window.click("start-auto-mode-current", cx));
    frame(cx, handle, |window, cx| {
        assert!(window.try_find("start-auto-base").is_none());
        assert!(window.find("start-auto-commit-note").label().unwrap().contains("scoped [KEY] commits"));
        window.click("start-auto-agent-pi", cx);
    });
    frame(cx, handle, |window, cx| {
        assert!(window.find("start-auto-recommendation").label().unwrap().contains("Manual → Single agent (pi)"));
        window.click("start-auto-submit", cx);
    });
    assert_eq!(git::branches(runner.as_ref(), &repo.path).unwrap().len(), before_branches.len());
    assert_eq!(git::worktrees(runner.as_ref(), &repo.path).unwrap(), before_trees);
    let jobs = launches(&runner);
    assert_eq!(jobs.len(), 1);
    let job = tab(&jobs[0]);
    assert_eq!(job["folder"], repo.path.to_str().unwrap());
    assert_eq!(job["argv"][0], "pi");
    let prompt = job["task"].as_str().unwrap();
    for expected in ["[ABC-241]", "[ABC-448]", "read-only", "parallel", "never use `git add -A`"] {
        assert!(prompt.contains(expected), "{expected}: {prompt}");
    }
    assert!(!runner.commands().iter().any(|cmd| cmd.program == "git" && cmd.args.iter().any(|arg| arg == "checkout" || arg == "push")));
}

#[gpui_kit::test]
fn auto_start_current_uses_the_configured_linked_checkout_not_the_main_worktree(cx: &mut TestAppContext) {
    let tickets = vec![ticket("ABC-241", "Tweak copy", "To Do", None)];
    let (handle, runner, linked) = open_fixture(cx, tickets, false, true);
    let before_trees = git::worktrees(runner.as_ref(), &linked.path).unwrap();
    frame(cx, handle, |window, cx| window.click("start-auto-mode-current", cx));
    frame(cx, handle, |window, cx| window.click("start-auto-submit", cx));
    let jobs = launches(&runner);
    assert_eq!(jobs.len(), 1);
    let job = tab(&jobs[0]);
    assert_eq!(job["folder"], linked.path.to_str().unwrap());
    assert!(job["task"].as_str().unwrap().contains("current branch `review/current-checkout`"));
    assert_eq!(git::worktrees(runner.as_ref(), &linked.path).unwrap(), before_trees);
}

#[gpui_kit::test]
fn auto_start_parallel_uses_per_ticket_branch_and_staffing(cx: &mut TestAppContext) {
    let (handle, runner, repo) = open(cx, 2, true);
    frame(cx, handle, |window, cx| window.click("start-auto-mode-parallel", cx));
    frame(cx, handle, |window, cx| {
        assert!(window.find("start-auto-recommendation").label().unwrap().contains("1 single agent · 1 team"));
        window.click("start-auto-submit", cx);
    });
    let mut branches = new_branches(&runner, &repo);
    branches.sort();
    assert_eq!(branches, ["feature/ABC-241-tweak-copy", "feature/ABC-448-fix-startup-crash"]);
    let jobs = launches(&runner);
    assert_eq!(jobs.len(), 2);
    let job = tab(&jobs[0]);
    let prompt = job["task"].as_str().unwrap();
    assert!(prompt.contains("[ABC-241]") && !prompt.contains("ABC-448"));
    assert_eq!(jobs[1].program, "hj-team");
    assert_eq!(jobs[1].args[1], "bugfix-triage");
    let prompt = jobs[1].args.last().unwrap();
    assert!(prompt.contains("[ABC-448]") && !prompt.contains("ABC-241"));
}

#[gpui_kit::test]
fn auto_start_parallel_leaves_an_existing_branch_intact_and_still_launches_others(cx: &mut TestAppContext) {
    let (handle, runner, repo) = open(cx, 2, false);
    let branch = "feature/ABC-241-tweak-copy";
    runner.run(&git::git(&repo.path).args(["branch", branch])).unwrap().ok().unwrap();
    frame(cx, handle, |window, cx| window.click("start-auto-mode-parallel", cx));
    frame(cx, handle, |window, cx| window.click("start-auto-submit", cx));
    assert_eq!(new_branches(&runner, &repo), ["feature/ABC-448-fix-startup-crash"]);
    assert!(git::branches(runner.as_ref(), &repo.path).unwrap().iter().any(|entry| entry.name == branch));
    assert_eq!(launches(&runner).len(), 1);
}

#[gpui_kit::test]
fn auto_start_small_ticket_allows_a_manual_team_and_keeps_edited_prompt_across_modes(cx: &mut TestAppContext) {
    let (handle, runner, _) = open(cx, 1, false);
    frame(cx, handle, |window, cx| {
        assert_eq!(window.find("start-auto-mode-parallel").disabled(), Some(true));
        assert!(window.find("start-auto-recommendation").label().unwrap().contains("Small single-ticket scope"));
        window.click("start-auto-team", cx);
    });
    frame(cx, handle, |window, cx| {
        let mut menu = window.within("popup-menu");
        let team = menu.find_by_label("test-and-review");
        menu.click(team.path().last().unwrap().clone(), cx);
    });
    frame(cx, handle, |window, cx| {
        let mut prompt = window.within("start-auto-prompt");
        let input = prompt.find_by_label("Prompt");
        prompt.click(input.path().last().unwrap().clone(), cx);
        window.press("cmd-down", cx);
        window.input("Verify the edited copy in the mobile view.", cx);
        window.click("start-auto-mode-current", cx);
    });
    frame(cx, handle, |window, cx| window.click("start-auto-submit", cx));
    let jobs = launches(&runner);
    assert_eq!(jobs.len(), 1);
    assert_eq!(jobs[0].args[1], "test-and-review");
    let prompt = jobs[0].args.last().unwrap();
    assert!(prompt.contains("Verify the edited copy in the mobile view."));
    assert!(prompt.contains("ABC-241") && prompt.contains("Tweak copy"));
    assert!(prompt.contains("current branch `main`") && prompt.contains("[ABC-241]"));
    assert!(!prompt.contains("feature/ABC-241") && !prompt.contains("Work mode: One branch"), "{prompt}");
}

#[gpui_kit::test]
fn auto_start_existing_branch_blocks_create_and_switches_to_existing_branch_or_running_agent(cx: &mut TestAppContext) {
    let (config, backend) = crate::demo::build().unwrap();
    let runner = backend.demo_runner.as_ref().unwrap().clone();
    let repo_path = config.repos.iter().find(|repo| repo.id == "shop").unwrap().path.clone();
    let branch = "feature/ABC-241-tweak-copy";
    let existing_tree = repo_path.with_file_name("shop-existing-241");
    runner.run(&git::git(&repo_path).args(["worktree", "add", "-b", branch]).arg(existing_tree.to_string_lossy()).arg("main")).unwrap().ok().unwrap();
    let existing_tree = existing_tree.canonicalize().unwrap();
    let (handle, desk) = super::super::cache_tests::open_with(cx, config, backend, Duration::ZERO);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    let tickets = vec![ticket("ABC-241", "Tweak copy", "To Do", None)];
    frame(cx, handle, |window, cx| {
        desk.update(cx, |desk, cx| {
            let terminal: herdr::Terminal = serde_json::from_value(serde_json::json!({
                "address": "demo-existing-241", "agent": "pi", "cwd": existing_tree,
                "state": "live", "status": "idle", "name": "Existing 241"
            }))
            .unwrap();
            let snapshot = Arc::make_mut(&mut desk.snapshot);
            snapshot.terminals.push(terminal);
            hj_desk_core::workitem::link_terminals(&mut snapshot.items, &snapshot.terminals);
            desk.open_auto_start_work(tickets, window, cx);
        });
    });

    frame(cx, handle, |window, cx| {
        assert_eq!(window.find("start-auto-submit").disabled(), Some(true));
        assert_eq!(window.find("start-auto-existing-branch-note").label(), Some("Branch already exists · Checked out in worktree · 1 running agent"));
        assert_eq!(window.find("start-auto-send-existing-branch").label(), Some("Send to Existing 241"));
        window.click("start-auto-send-existing-branch", cx);
    });
    frame(cx, handle, |window, cx| {
        assert_eq!(window.find("start-auto-submit").label(), Some("Send to Herdr"));
        assert_ne!(window.find("start-auto-submit").disabled(), Some(true));
        window.click("start-auto-back-to-new", cx);
    });
    frame(cx, handle, |window, cx| {
        assert_eq!(window.find("start-auto-submit").disabled(), Some(true));
        window.click("start-auto-use-existing-branch", cx);
    });
    frame(cx, handle, |window, cx| {
        assert!(window.try_find("start-auto-existing-branch").is_none());
        assert!(window.try_find("start-auto-base").is_none());
        assert_eq!(window.find("start-auto-mode-existing").label(), Some("Existing branch"));
        assert_eq!(window.find("start-auto-worktree").checked(), Some(false));
        assert_eq!(window.find("start-auto-worktree").disabled(), Some(true));
        assert_ne!(window.find("start-auto-submit").disabled(), Some(true));
        window.click("start-auto-team", cx);
    });
    frame(cx, handle, |window, cx| {
        let mut menu = window.within("popup-menu");
        let team = menu.find_by_label("jira-ticket-delivery").path().last().unwrap().clone();
        menu.click(team, cx);
    });
    let offset = runner.commands().len();
    frame(cx, handle, |window, cx| {
        let mut prompt = window.within("start-auto-prompt");
        let input = prompt.find_by_label("Prompt").path().last().unwrap().clone();
        prompt.click(input, cx);
        window.press("cmd-down", cx);
        window.input("Reuse the existing worktree.", cx);
        window.click("start-auto-submit", cx);
    });

    let after = &runner.commands()[offset..];
    assert!(
        !after.iter().any(|cmd| cmd.program == "git" && cmd.args.iter().any(|arg| arg == "-b")),
        "must not attempt to create an existing branch: {:?}",
        after.iter().map(hj_desk_core::run::Cmd::argv).collect::<Vec<_>>()
    );
    let jobs = launches(&runner);
    assert_eq!(jobs.len(), 1);
    assert_eq!(jobs[0].program, "hj-team");
    assert_eq!(jobs[0].args[1], "jira-ticket-delivery");
    assert_eq!(jobs[0].cwd.as_deref(), Some(existing_tree.as_path()));
    assert!(jobs[0].args.last().unwrap().contains("Reuse the existing worktree."));
    assert!(
        after.iter().any(|cmd| {
            cmd.argv() == ["hc", "label", "--", "demo-team-1-dev", "herdr.space=demo-mail", &format!("hj-desk.branch={branch}"), "hj-desk.tickets=ABC-241"]
        }),
        "launched team role must be attached to the repository Herdr space: {:?}",
        after.iter().map(hj_desk_core::run::Cmd::argv).collect::<Vec<_>>()
    );
}

#[gpui_kit::test]
fn auto_start_existing_local_branch_without_worktree_attaches_worktree_when_reused(cx: &mut TestAppContext) {
    let (config, backend) = crate::demo::build().unwrap();
    let runner = backend.demo_runner.as_ref().unwrap().clone();
    let repo_path = config.repos.iter().find(|repo| repo.id == "shop").unwrap().path.clone();
    let branch = "feature/ABC-241-tweak-copy";
    runner.run(&git::git(&repo_path).args(["branch", branch])).unwrap().ok().unwrap();
    let (handle, desk) = super::super::cache_tests::open_with(cx, config, backend, Duration::ZERO);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    let tickets = vec![ticket("ABC-241", "Tweak copy", "To Do", None)];
    frame(cx, handle, |window, cx| {
        desk.update(cx, |desk, cx| desk.open_auto_start_work(tickets, window, cx));
    });

    frame(cx, handle, |window, cx| {
        assert_eq!(window.find("start-auto-submit").disabled(), Some(true));
        assert_eq!(window.find("start-auto-existing-branch-note").label(), Some("Branch already exists · Local branch"));
        assert!(window.try_find("start-auto-send-existing-branch").is_none());
        window.click("start-auto-use-existing-branch", cx);
    });
    frame(cx, handle, |window, cx| {
        assert_eq!(window.find("start-auto-worktree").checked(), Some(true));
        assert_eq!(window.find("start-auto-worktree").disabled(), Some(true));
        assert_ne!(window.find("start-auto-submit").disabled(), Some(true));
        window.click("start-auto-submit", cx);
    });
    let trees = git::worktrees(runner.as_ref(), &repo_path).unwrap();
    let attached = trees.iter().find(|tree| tree.branch.as_deref() == Some(branch)).expect("existing local branch must receive a worktree");
    let jobs = launches(&runner);
    assert_eq!(jobs.len(), 1);
    let launched = tab(&jobs[0]);
    assert_eq!(launched["folder"], attached.path.to_str().unwrap());
    assert!(launched["task"].as_str().unwrap().contains("Work mode: Existing branch"));
}
