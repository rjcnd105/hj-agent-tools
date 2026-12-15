use super::*;

#[gpui_kit::test]
fn missing_tracking_opens_the_original_branch_form_without_setting_it(cx: &mut TestAppContext) {
    let (handle, desk) = crate::tests::open_demo(cx);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    cx.update_window(handle, |_, window, cx| {
        cx.set_reduce_motion(true);
        let session = desk.read(cx).session.as_ref().unwrap();
        let path = &session.config.repo("shop").unwrap().path;
        session.backend.runner.run(&git::git(path).args(["branch", "--unset-upstream"])).unwrap().ok().unwrap();
        window.render_frame(cx);
        window.click("toolbar-pull", cx);
    })
    .unwrap();
    cx.run_until_parked();
    branch_frame(cx, handle, |window, cx| {
        assert!(window.find("action-toast-message").label().unwrap().contains("Set upstream"));
        window.click("action-toast-upstream", cx);
    });
    branch_frame(cx, handle, |window, _| {
        assert_eq!(window.find("menu-field-upstream").value(), Some("origin/main"));
    });
    cx.read(|cx| {
        let session = desk.read(cx).session.as_ref().unwrap();
        let path = &session.config.repo("shop").unwrap().path;
        assert_eq!(
            session.backend.runner.run(&git::git(path).args(["for-each-ref", "--format=%(upstream:short)", "refs/heads/main"])).unwrap().ok().unwrap().trim(),
            ""
        );
    });
}

#[gpui_kit::test]
fn sync_errors_keep_redacted_details_and_offer_no_retry(cx: &mut TestAppContext) {
    use hj_desk_core::run::GitStream;
    use model::git_logs::{GitStatus, RunScope};

    let (_, desk) = crate::tests::open_demo(cx);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    cx.read(|cx| {
        let session = desk.read(cx).session.as_ref().unwrap();
        let logs = &session.backend.git.logs;
        let path = &session.config.repo("shop").unwrap().path;
        for (seq, (verb, diagnostic, advice)) in [
            ("push", "fatal: Authentication failed for 'https://user:pass-123@host.invalid/shop'", "credentials"),
            ("push", "remote: Permission to team/shop denied to demo.", "permissions"),
            ("pull", "fatal: unable to access 'https://host.invalid/': Could not resolve host: host.invalid", "network"),
            ("push", "! [remote rejected] main -> main (pre-receive hook declined)", "branch rules"),
            ("push", "remote: unknown failure", "Activity"),
        ]
        .into_iter()
        .enumerate()
        {
            let seq = seq as u64;
            let cmd = git::git(path).arg(verb);
            let scope = RunScope { desks: vec![SHOP.into()], repo: "shop".into(), cwd: ".".into(), action: Some(seq) };
            let run = logs.begin(scope, &cmd);
            let output = format!("remote: Authorization: Bearer secret-value\n{diagnostic}\nremote: request id ABC-42\n");
            logs.append(run, GitStream::Stderr, output.as_bytes());
            logs.finish(run, GitStatus::Exit(1));
            let mut report = Report { failed: Some((cmd.display(), output)), ..Default::default() };
            let operation = sync::Operation::capture(&format!("repo.{verb}"), &Target::Repo { repo: "shop".into() }, &desk.read(cx).snapshot).unwrap();
            let failure = operation.failure(&mut report, &[Step::Run(cmd)], session, Some(SHOP), seq, Some("shop")).unwrap();
            assert!(failure.message.contains(advice), "{}", failure.message);
            assert!(failure.recovery.is_none());
            let (_, detail) = report.failed.unwrap();
            assert!(detail.contains("ABC-42") && detail.contains("[redacted]"), "{detail}");
            for secret in ["pass-123", "secret-value"] {
                assert!(!detail.contains(secret) && !failure.message.contains(secret));
            }
        }
    });
}

// The demo's bare origin already has dev, one commit ahead of main, with src/images.ts added.
fn assert_sync_language(desk: &HjDesk, verb: &str) {
    let runner = desk.session.as_ref().unwrap().backend.demo_runner.as_ref().unwrap();
    let cmd = runner.commands().into_iter().rev().find(|cmd| cmd.program == "git" && cmd.args.get(2).is_some_and(|arg| arg == verb)).unwrap();
    assert!(cmd.env.iter().any(|(key, value)| key == "LANGUAGE" && value == "C"), "Git's {verb} diagnostics must be recognizable on localized systems");
}

fn advance_origin(desk: &HjDesk) -> PathBuf {
    let session = desk.session.as_ref().unwrap();
    let shop = session.config.repo("shop").unwrap().path.clone();
    let origin = shop.with_file_name("origin.git");
    session.backend.runner.run(&git::git(&origin).args(["update-ref", "refs/heads/main", "refs/heads/dev"])).unwrap().ok().unwrap();
    shop
}

#[gpui_kit::test]
fn rejected_push_offers_fetch_for_the_original_repository(cx: &mut TestAppContext) {
    let (handle, desk) = crate::tests::open_demo(cx);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    add_pay_to_shop(cx, handle, &desk);
    let fetched = |cx: &TestAppContext| {
        cx.read(|cx| {
            let session = desk.read(cx).session.as_ref().unwrap();
            let shop = &session.config.repo("shop").unwrap().path;
            let rev = |name: &str| session.backend.runner.run(&git::git(shop).args(["rev-parse", name])).unwrap().ok().unwrap();
            rev("origin/main") == rev("dev")
        })
    };
    cx.update_window(handle, |_, window, cx| {
        cx.set_reduce_motion(true);
        advance_origin(desk.read(cx));
        window.render_frame(cx);
        window.click("toolbar-push", cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert!(!fetched(cx));
    cx.update_window(handle, |_, window, cx| {
        desk.update(cx, |desk, cx| desk.choose_active_repository(SHOP, "pay", cx));
        window.render_frame(cx);
        let toast = window.find("action-toast-message");
        let message = toast.label().unwrap();
        assert!(message.contains("shop") && message.contains("remote") && message.contains("Fetch"), "{message}");
        assert_sync_language(desk.read(cx), "push");
        assert_eq!(desk.read(cx).active_repository().unwrap().id, "pay");
        window.click("action-toast-activity", cx);
        window.render_frame(cx);
        window.find("menu-activity-log");
        window.click("action-toast-fetch", cx);
        let request = desk.read(cx).menus.last_request.as_ref().unwrap();
        assert_eq!(request.id, "repo.fetch");
        assert!(matches!(&request.target, Target::Repo { repo } if repo == "shop"));
    })
    .unwrap();
    cx.run_until_parked();
    assert!(fetched(cx));
}

#[gpui_kit::test]
fn pull_preserves_blocking_untracked_file_and_opens_changes(cx: &mut TestAppContext) {
    blocked_pull(cx, false, "untracked");
}

#[gpui_kit::test]
fn pull_preserves_blocking_staged_file_and_opens_changes(cx: &mut TestAppContext) {
    blocked_pull(cx, true, "commit or stash");
}

fn blocked_pull(cx: &mut TestAppContext, stage: bool, expected: &str) {
    let (handle, desk) = crate::tests::open_demo(cx);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    let shop = cx.read(|cx| advance_origin(desk.read(cx)));
    let file = shop.join("src/images.ts");
    std::fs::write(&file, "keep me").unwrap();
    if stage {
        cx.read(|cx| {
            let session = desk.read(cx).session.as_ref().unwrap();
            session.backend.runner.run(&git::git(&shop).args(["add", "src/images.ts"])).unwrap().ok().unwrap();
        });
    }
    cx.update_window(handle, |_, window, cx| {
        cx.set_reduce_motion(true);
        window.render_frame(cx);
        window.click("toolbar-pull", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let toast = window.find("action-toast-message");
        assert!(toast.label().unwrap().contains(expected), "{:?}", toast.label());
        let detail = &desk.read(cx).menus.activity.front().unwrap().failure.as_ref().unwrap().1;
        assert!(detail.contains("src/images.ts"));
        assert_sync_language(desk.read(cx), "pull");
        window.click("action-toast-changes", cx);
        assert!(desk.read(cx).changes.active);
    })
    .unwrap();
    cx.run_until_parked();
    assert_eq!(std::fs::read_to_string(file).unwrap(), "keep me");
}

#[gpui_kit::test]
fn divergent_pull_reveals_the_branch_without_merging(cx: &mut TestAppContext) {
    use hj_desk_core::run::Runner;
    use serde_json::json;

    let (handle, desk) = crate::tests::open_demo(cx);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    let (shop, runner) = cx.read(|cx| {
        let desk = desk.read(cx);
        (advance_origin(desk), desk.session.as_ref().unwrap().backend.demo_runner.as_ref().unwrap().clone())
    });
    let git = |args: &[&str]| runner.run(&git::git(&shop).args(args.iter().copied())).unwrap().ok().unwrap();
    git(&["commit", "--allow-empty", "-m", "local"]);
    let snapshot = || {
        json!({
            "head": git(&["rev-parse", "HEAD"]).trim(),
            "index": git(&["write-tree"]).trim(),
            "worktree": git(&["diff", "--binary"]),
            "status": git(&["status", "--porcelain"]),
        })
    };

    let mut cases = Vec::new();
    for config in ["unset", "pull.rebase=true", "pull.ff=only", "pull.ff=false"] {
        let setting = config.split_once('=');
        if let Some((key, value)) = setting {
            git(&["config", "--local", key, value]);
        }
        if config == "pull.ff=false" {
            let file = shop.join("README.md");
            std::fs::write(&file, "staged").unwrap();
            git(&["add", "README.md"]);
            std::fs::write(&file, "in progress").unwrap();
        }
        let before = snapshot();
        let start = runner.commands().len();
        cx.update_window(handle, |_, window, cx| {
            cx.set_reduce_motion(true);
            window.render_frame(cx);
            window.click("toolbar-pull", cx);
        })
        .unwrap();
        cx.run_until_parked();
        let pulls: Vec<_> = runner
            .commands()
            .into_iter()
            .skip(start)
            .filter(|cmd| cmd.program == "git" && cmd.args.get(2).is_some_and(|arg| arg == "pull"))
            .map(|cmd| cmd.args[2..].to_vec())
            .collect();
        assert_eq!(pulls, [["pull", "--ff-only"]], "{config}");
        let after = snapshot();
        assert_eq!(before, after, "{config}");
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            let toast = window.find("action-toast-message");
            assert!(toast.label().unwrap().contains("diverged"), "{config}: {:?}", toast.label());
            window.click("action-toast-branch", cx);
            window.render_frame(cx);
            assert_eq!(window.find("work-item-shop-main").selected(), Some(true));
        })
        .unwrap();
        cx.run_until_parked();
        cases.push(json!({ "config": config, "argv": pulls[0], "before": before, "after": after }));
        if let Some((key, _)) = setting {
            git(&["config", "--local", "--unset", key]);
        }
    }
    if let Some(path) = std::env::var_os("HJ_DESK_PULL_EVIDENCE") {
        std::fs::write(path, serde_json::to_vec_pretty(&cases).unwrap()).unwrap();
    }
}

#[gpui_kit::test]
fn commit_then_rejected_push_reports_partial_success(cx: &mut TestAppContext) {
    let (handle, desk) = crate::tests::open_demo(cx);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    cx.update_window(handle, |_, window, cx| {
        cx.set_reduce_motion(true);
        desk.update(cx, |desk, cx| {
            let dir = advance_origin(desk);
            std::fs::write(dir.join("README.md"), "local").unwrap();
            desk.session.as_ref().unwrap().backend.runner.run(&git::git(&dir).args(["add", "README.md"])).unwrap().ok().unwrap();
            let answers = Answers::from([("message".into(), "local change".into()), ("push".into(), "true".into())]);
            desk.invoke_with(Target::Changes { dir }, "changes.commit", answers, None, window, cx);
        });
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let toast = window.find("action-toast-message");
        let message = toast.label().unwrap();
        assert!(message.contains("Committed locally") && message.contains("push failed"), "{message}");
        window.find("action-toast-fetch");
    })
    .unwrap();
}
