use super::*;
use gpui_kit::{TestAppContext, test::TestWindowExt as _};
use std::{fmt::Write as _, path::Path};

fn branch(name: String, kind: RefKind, committed_at: i64) -> git::Branch {
    git::Branch {
        name,
        kind,
        committed_at,
        sha: String::new(),
        subject: String::new(),
        upstream: None,
        ahead: 0,
        behind: 0,
        gone: false,
        worktree: None,
        is_head: false,
    }
}

#[test]
fn recent_roots_keep_only_bounded_history_plus_active_and_important_refs() {
    use hj_desk_core::action::Tracking;
    let remote = RefKind::Remote { remote: "origin".into() };
    let mut branches: Vec<_> = (0..100).rev().map(|ix| branch(format!("origin/remote-{ix}"), remote.clone(), ix)).collect();
    branches.extend((0..40).map(|ix| branch(format!("local-{ix}"), RefKind::Local, ix)));
    branches.last_mut().unwrap().upstream = Some("origin/remote-1".into());
    branches.push(branch("origin/release".into(), remote, -1));
    branches.push(branch("develop".into(), RefKind::Local, -1));
    let pr = |id, source, state| {
        serde_json::from_value(serde_json::json!({"id": id, "title": "Fixture PR", "source": source, "target": "release", "state": state, "url": ""})).unwrap()
    };
    let data =
        model::RepoData { branches, prs: vec![pr(1, "remote-2", "open"), pr(2, "remote-3", "draft"), pr(3, "remote-4", "merged")], ..Default::default() };
    let detached = "a".repeat(40);
    let tree = |path: &str, branch: Option<&str>, sha: &str, prunable| git::Worktree {
        path: path.into(),
        branch: branch.map(str::to_owned),
        sha: sha.into(),
        is_main: false,
        locked: false,
        prunable,
    };
    let env = RepoEnv {
        id: "fixture".into(),
        path: "/tmp/current".into(),
        base: "release".into(),
        forge: None,
        server: None,
        undo: Default::default(),
        operations: Default::default(),
        physical_path: None,
        tracking: Tracking::Detached,
        worktrees: vec![
            tree("/tmp/active", Some("local-0"), "", false),
            tree("/tmp/detached", None, &detached, false),
            tree("/tmp/prunable", Some("local-1"), "", true),
        ],
    };
    let recent = graph_roots(Some(&data), &env, GraphScope::Recent);
    let mut expected = BTreeSet::from([
        detached.clone(),
        "refs/heads/local-0".into(),
        "refs/heads/develop".into(),
        "refs/heads/release".into(),
        "refs/remotes/origin/release".into(),
    ]);
    expected.extend((20..40).map(|ix| format!("refs/heads/local-{ix}")));
    expected.extend((85..100).chain(1..=3).map(|ix| format!("refs/remotes/origin/remote-{ix}")));
    assert_eq!(recent, git::GraphRoots { all_refs: false, revisions: expected.into_iter().collect() });
    assert_eq!(graph_roots(Some(&data), &env, GraphScope::Current).revisions, ["refs/heads/release", "refs/remotes/origin/release"]);
    assert_eq!(graph_roots(Some(&data), &env, GraphScope::All), git::GraphRoots { all_refs: true, revisions: vec![detached] });
}

fn fill_scale_repo(runner: &dyn Runner, path: &Path) {
    std::fs::create_dir(path).unwrap();
    runner.run(&git::git(path).args(["init", "-qb", "main"])).unwrap().ok().unwrap();
    let mut input = String::new();
    let mut commit = |reference: &str, mark, subject: &str, parent: Option<usize>, merges: &[usize]| {
        writeln!(
            input,
            "commit {reference}\nmark :{mark}\ncommitter Fixture <fixture@example.test> {} +0000\ndata {}\n{subject}",
            1_790_000_000 + mark,
            subject.len()
        )
        .unwrap();
        if let Some(parent) = parent {
            writeln!(input, "from :{parent}").unwrap();
        }
        for merge in merges {
            writeln!(input, "merge :{merge}").unwrap();
        }
        writeln!(input).unwrap();
    };
    commit("refs/heads/main", 1, "Initial fixture", None, &[]);
    for mark in 2..=519 {
        commit("refs/heads/main", mark, &format!("Update fixture {mark}"), Some(mark - 1), &[]);
    }
    for ix in 0..45 {
        commit(&format!("refs/remotes/origin/stale-{ix:02}"), 520 + ix, &format!("Stale branch {ix:02}"), Some(1), &[]);
    }
    let mut merge_tips = Vec::new();
    for ix in 0..15 {
        let name = format!("refs/remotes/origin/recent-{ix:02}");
        let mark = 565 + 2 * ix;
        commit(&name, mark, &format!("Prepare change {ix:02}"), Some(1), &[]);
        commit(&name, mark + 1, &format!("Finish change {ix:02}"), Some(mark), &[]);
        if ix != 0 {
            merge_tips.push(mark + 1);
        }
    }
    commit("refs/heads/main", 595, "Merge parallel fixture changes", Some(519), &merge_tips);
    input.push_str("reset refs/remotes/origin/first\nfrom :1\n\n");
    runner.run(&git::git(path).args(["fast-import", "--quiet"]).stdin(input)).unwrap().ok().unwrap();
}

fn work_has_branch(desk: &mut HjDesk, name: &str) -> bool {
    desk.desk_work_rows().iter().any(|row| matches!(row, model::Row::Branch { repo, branch } if repo == "scale" && branch.name == name))
}

fn headings(window: &Window) -> [(Pixels, Pixels); 6] {
    ["graph-column-lanes", "graph-column-refs", "graph-column-description", "graph-author-heading", "graph-column-date", "graph-column-commit"].map(|id| {
        let b = window.find(id).bounds();
        (b.left(), b.size.width)
    })
}

fn log_count(runner: &crate::demo::DemoRunner, path: &Path) -> usize {
    runner
        .commands()
        .into_iter()
        .filter(|cmd| cmd.program == "git" && cmd.args.get(1).is_some_and(|arg| Path::new(arg) == path) && cmd.args.iter().any(|arg| arg == "--date-order"))
        .count()
}

#[gpui_kit::test]
fn stress_graph_pages_on_request_and_repo_switches_keep_all_six_columns_still(cx: &mut TestAppContext) {
    let (mut config, backend) = crate::demo::build().unwrap();
    let mut scale = config.repo("shop").unwrap().clone();
    let shop = scale.path.clone();
    scale.id = "scale".into();
    scale.path = shop.with_file_name("scale");
    scale.base = Some("main".into());
    let path = scale.path.clone();
    let runner = backend.demo_runner.as_ref().unwrap().clone();
    fill_scale_repo(runner.as_ref(), &path);
    config.repos.push(scale);
    config.desk_mut(crate::demo::SHOP).unwrap().repos.push("scale".into());
    config.save(&backend.config_path).unwrap();
    let (handle, desk) = super::super::cache_tests::open_with(cx, config, backend, std::time::Duration::ZERO);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    let columns = cx
        .update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            let columns = headings(window);
            desk.update(cx, |desk, cx| {
                desk.ui.set_remote_expanded("scale", "origin", true);
                desk.choose_active_repository(crate::demo::SHOP, "scale", cx);
            });
            window.render_frame(cx);
            assert_eq!(headings(window), columns, "a cold visit cannot move any header");
            assert_eq!(window.find("graph-commit-count").label(), Some("Loading…"));
            columns
        })
        .unwrap();
    cx.run_until_parked();
    let check = |desk: &HjDesk, n, more| {
        let h = desk.graph.history.as_ref().unwrap();
        assert_eq!((h.rows.len(), h.more), (n, more));
        assert!(h.rows.iter().all(|row| row.lanes.width() <= MAX_RENDERED_LANES));
    };
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(headings(window), columns);
        assert_eq!(window.find("graph-commit-count").label(), Some("500+ commits"));
        let state = desk.read(cx);
        check(state, 500, true);
        let rows = &state.graph.history.as_ref().unwrap().rows;
        assert!(rows.iter().any(|row| row.lanes.overflow));
        for width in [GRAPH_MIN_WIDTH, DEFAULT_LANES_WIDTH, 240.] {
            let count = visible_lanes(width);
            assert!(count <= MAX_RENDERED_LANES);
            assert!(lane_offset(count - 1) + px(4.) <= px(width));
            assert_eq!(lane_offset(1) - lane_offset(0), px(LANE_STEP));
        }
        state.graph.scroll.scroll_to_item(499, ScrollStrategy::Nearest);
        desk.update(cx, |desk, _| {
            assert!(work_has_branch(desk, "origin/recent-00"));
            assert!(!work_has_branch(desk, "origin/first"), "old branch tip is not on the first page");
        });
        window.render_frame(cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        check(desk.read(cx), 500, true);
        assert_eq!(window.find("graph-page-limit").label(), Some("Showing latest 500 commits"));
        window.click("graph-load-more", cx);
    })
    .unwrap();
    cx.run_until_parked();
    let shop_walks = log_count(&runner, &shop);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        check(desk.read(cx), 550, false);
        assert_eq!(window.find("graph-commit-count").label(), Some("550 commits"));
        assert!(window.try_find("graph-load-more").is_none());
        assert_eq!(log_count(&runner, &path), 1);
        desk.update(cx, |desk, cx| {
            assert!(work_has_branch(desk, "origin/first"), "paging installs the old branch decoration");
            desk.choose_active_repository(crate::demo::SHOP, "shop", cx);
        });
        window.render_frame(cx);
        assert_eq!(headings(window), columns, "a warm switch cannot move any header");
        assert_ne!(window.find("graph-commit-count").label(), Some("Loading…"));
        assert!(!desk.read(cx).graph.history.as_ref().unwrap().rows.is_empty());
        desk.update(cx, |desk, _| assert!(work_has_branch(desk, "origin/first"), "Work uses the parked History for the inactive Repository"));
    })
    .unwrap();
    cx.run_until_parked();
    assert_eq!(log_count(&runner, &shop), shop_walks, "A → B → A reuses the loaded walk");

    // Update the inactive repo. The active walk stays installed; visiting the
    // changed repo reuses its painted rows until the replacement page settles.
    runner
        .run(&git::git(&path).args([
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.test",
            "commit",
            "--allow-empty",
            "-qm",
            "New fixture generation",
        ]))
        .unwrap()
        .ok()
        .unwrap();
    cx.update_window(handle, |_, window, cx| {
        desk.update(cx, |desk, cx| {
            let session = desk.session.as_ref().unwrap();
            let update = model::load_git_changes(&session.config, &session.backend, &BTreeSet::from(["scale".into()]), &desk.snapshot);
            desk.apply_git_changes(update, window, cx);
            desk.choose_active_repository(crate::demo::SHOP, "scale", cx);
        });
        window.render_frame(cx);
        assert_eq!(headings(window), columns);
        assert_eq!(window.find("graph-commit-count").label(), Some("550 commits"));
        assert_eq!(desk.read(cx).graph.history.as_ref().unwrap().rows[0].commit.subject, "Merge parallel fixture changes");
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        check(desk.read(cx), 500, true);
        assert_eq!(headings(window), columns);
        assert_eq!(desk.read(cx).graph.history.as_ref().unwrap().rows[0].commit.subject, "New fixture generation");
        window.click("graph-scope", cx);
        let mut menu = window.within("popup-menu");
        let current = menu.find_by_label("Current").path().last().unwrap().clone();
        menu.click(current, cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("graph-scope").label(), Some("Graph scope: Current"));
        check(desk.read(cx), 500, true);
        desk.update(cx, |desk, _| assert!(!work_has_branch(desk, "origin/recent-00"), "Current excludes the unmerged recent tip"));
        window.click("graph-load-more", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.read(|cx| check(desk.read(cx), 549, false));
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.click("graph-scope", cx);
        let mut menu = window.within("popup-menu");
        let all = menu.find_by_label("All").path().last().unwrap().clone();
        menu.click(all, cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("graph-scope").label(), Some("Graph scope: All"));
        check(desk.read(cx), 500, true);
        window.click("graph-load-more", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.read(|cx| check(desk.read(cx), 596, false));
    cx.update_window(handle, |_, _, cx| {
        desk.update(cx, |desk, cx| {
            assert!(work_has_branch(desk, "origin/recent-00"), "All includes the unmerged branch after paging");
            desk.change_graph_authors("scale", Some(("other@example.test", true)), cx);
        });
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, _, cx| {
        desk.update(cx, |desk, _| {
            check(desk, 0, false);
            assert!(!work_has_branch(desk, "origin/recent-00"));
            assert!(!work_has_branch(desk, "origin/first"));
            assert!(work_has_branch(desk, "main"), "keep the checked-out branch even when no author matches");
        });
    })
    .unwrap();
    assert_eq!(log_count(&runner, &shop), shop_walks, "only the changed repository was invalidated");
}
