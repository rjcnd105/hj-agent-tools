use super::row_id;
use crate::{
    demo,
    model::{self, RepoData, Snapshot},
    tests::{open_demo, wait_for_first_snapshot},
};
use gpui_kit::{AnyWindowHandle, App, AppContext as _, Role, TestAppContext, Window, point, px, size, test::TestWindowExt as _};
use hj_desk_core::{
    action::{RepoEnv, Target, Tracking},
    diff::DraftStat,
    git::Worktree,
};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

fn tree(path: &str, main: bool, branch: Option<&str>) -> Worktree {
    Worktree { path: path.into(), sha: "1a2b3c4d5e".repeat(4), is_main: main, branch: branch.map(str::to_owned), locked: false, prunable: false }
}

fn repo(id: &str, worktrees: Vec<Worktree>) -> RepoEnv {
    RepoEnv {
        id: id.into(),
        path: PathBuf::from("/demo").join(id),
        base: "main".into(),
        worktrees,
        undo: Default::default(),
        operations: Default::default(),
        physical_path: None,
        tracking: Tracking::NoRemote,
        forge: None,
        server: None,
    }
}

#[test]
fn worktree_rows_use_desk_order_then_main_then_path_and_match_only_desk_words() {
    let detached = tree("/demo/alternate/same-folder", false, None);
    let linked = tree("/demo/same-folder", false, Some("feature/guide"));
    let snapshot = Snapshot {
        envs: vec![
            repo("shop", vec![linked.clone(), tree("/demo/shop", true, Some("main")), detached.clone(), linked.clone()]),
            repo("pay", vec![linked.clone()]),
            repo("not-in-desk", vec![tree("/demo/outside", true, Some("main"))]),
        ],
        ..Default::default()
    };
    let repos = ["pay".into(), "shop".into()];
    let all = model::worktree_rows(&snapshot, &repos, "");
    assert_eq!(all.total, 4);
    assert_eq!(
        all.rows.iter().map(|row| (row.repo.as_str(), row.tree.path.to_str().unwrap())).collect::<Vec<_>>(),
        [("pay", "/demo/same-folder"), ("shop", "/demo/shop"), ("shop", "/demo/alternate/same-folder"), ("shop", "/demo/same-folder"),]
    );
    assert_ne!(row_id("pay", &linked.path), row_id("shop", &linked.path));
    assert_ne!(row_id("shop", &detached.path), row_id("shop", &linked.path));
    let filtered = model::worktree_rows(&snapshot, &repos, "SHOP same-FOLDER detached 1a2b3c4");
    assert_eq!(filtered.total, 4);
    assert_eq!(filtered.rows.len(), 1);
    assert!(matches!(filtered.rows[0].target(), Target::Worktree { repo, tree } if repo == "shop" && tree == detached));
    assert_eq!(model::worktree_rows(&snapshot, &repos, "feature GUIDE pay").rows.len(), 1);
    assert!(model::worktree_rows(&snapshot, &repos, "outside").rows.is_empty());
}

fn frame<R>(cx: &mut TestAppContext, handle: AnyWindowHandle, f: impl FnOnce(&mut Window, &mut App) -> R) -> R {
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        f(window, cx)
    })
    .unwrap()
}

#[gpui_kit::test]
fn worktrees_selection_links_detail_and_graph_and_keeps_context_actions(cx: &mut TestAppContext) {
    let (handle, desk) = open_demo(cx);
    wait_for_first_snapshot(cx, &desk);
    frame(cx, handle, |window, cx| {
        desk.update(cx, |desk, cx| {
            Arc::make_mut(&mut desk.session.as_mut().unwrap().config).desk_mut(demo::SHOP).unwrap().repos.push("pay".into());
            desk.rebuild(window, cx);
        });
    });
    cx.run_until_parked();
    let (shop, pay, shop_graph, pay_label, runner) = cx.read(|cx| {
        let desk = desk.read(cx);
        let lookup = |repo| desk.snapshot.repo_env(repo).unwrap().worktrees.iter().find(|tree| tree.is_main).unwrap();
        let (shop, pay) = (lookup("shop"), lookup("pay"));
        (
            row_id("shop", &shop.path),
            row_id("pay", &pay.path),
            format!("graph-commit-{}", shop.sha),
            pay.path.to_string_lossy().into_owned(),
            desk.session.as_ref().unwrap().backend.demo_runner.as_ref().unwrap().clone(),
        )
    });
    let before = runner.commands().len();
    frame(cx, handle, |window, cx| {
        window.click("worktrees-collapse", cx);
        assert_eq!(window.find("worktrees-list").role(), Some(Role::List));
        assert_eq!(window.find(shop.clone()).bounds().size.height, px(24.));
        assert!(window.within(shop.clone()).try_find("worktrees-repository").is_some());
        assert_eq!(window.find(shop.clone()).role(), Some(Role::ListItem));
    });
    cx.run_until_parked();
    assert_eq!(runner.commands().len(), before, "disclosing rows must not read Git");
    frame(cx, handle, |window, cx| window.click(shop.clone(), cx));
    cx.run_until_parked();
    frame(cx, handle, |window, cx| {
        assert_eq!(window.find(shop.clone()).selected(), Some(true));
        assert_eq!(window.find(shop_graph.clone()).selected(), Some(true));
        window.find("detail-actions");
        window.click("worktrees-collapse", cx);
        assert!(window.try_find(shop.clone()).is_none());
        window.find("detail-pane");
        window.click("worktrees-collapse", cx);
        assert_eq!(window.find(shop.clone()).selected(), Some(true));
        window.click("detail-close", cx);
        assert!(window.try_find("detail-pane").is_none());
        assert_eq!(window.find(shop.clone()).selected(), Some(false));
        window.right_click(pay.clone(), cx);
    });
    cx.run_until_parked();
    frame(cx, handle, |window, cx| {
        let popup = window.within("popup-menu");
        popup.find_by_label("Copy path");
        popup.find_by_label("Lock worktree");
        window.press("escape", cx);
        window.click("graph-show-refs", cx);
        let list_focus = desk.read(cx).worktrees.focus.clone();
        list_focus.focus(window, cx);
        window.press("home", cx);
        for _ in 0..3 {
            window.press("down", cx);
        }
        assert!(desk.read(cx).ui.selected.is_none(), "moving the keyboard cursor does not open Detail");
        window.press("enter", cx);
    });
    cx.run_until_parked();
    frame(cx, handle, |window, _| {
        assert_eq!(window.find(pay.clone()).selected(), Some(true));
        assert_eq!(window.find("toolbar-repo").label(), Some("Repository pay"));
        assert_eq!(window.find("detail-title").label(), Some(pay_label.as_str()));
        window.find("graph-refs-scroll");
    });
    assert!(!runner.commands()[before..].iter().any(|cmd| cmd.args.iter().any(|arg| matches!(arg.as_str(), "checkout" | "switch" | "fetch"))));
}

#[gpui_kit::test]
fn worktrees_ignores_work_controls_preserves_errors_and_filters_snapshot_rows(cx: &mut TestAppContext) {
    let (handle, desk) = open_demo(cx);
    wait_for_first_snapshot(cx, &desk);
    let synthetic_path = Path::new("/demo/notes/detached-notes");
    let detached_id = row_id("shop", synthetic_path);
    frame(cx, handle, |window, cx| {
        desk.update(cx, |desk, cx| {
            let snapshot = Arc::make_mut(&mut desk.snapshot);
            snapshot.envs.iter_mut().find(|env| env.id == "shop").unwrap().worktrees.push(Worktree {
                locked: true,
                prunable: true,
                ..tree(synthetic_path.to_str().unwrap(), false, None)
            });
            snapshot
                .repos
                .iter_mut()
                .find(|repo| repo.id == "shop")
                .unwrap()
                .drafts
                .insert(synthetic_path.to_owned(), DraftStat { files: 1, added: None, deleted: None, digest: "demo".into() });
            desk.rebuild(window, cx);
        });
        window.click("worktrees-collapse", cx);
        assert_eq!(window.find("worktrees-count").label(), Some("4"));
        let row = window.find(detached_id.clone());
        let label = row.label().unwrap();
        for part in ["Repository shop", "Detached HEAD 1a2b3c4d5e", "/demo/notes/detached-notes", "Linked worktree", "locked", "prunable", "dirty"] {
            assert!(label.contains(part), "{part} missing from {label}");
        }
        let row = window.within(detached_id.clone());
        row.find("worktrees-dirty");
        assert!(row.try_find("worktrees-repository").is_none());
        window.click("work-visible-only", cx);
        window.click("work-filter", cx);
        window.input("no-branch-with-this-name", cx);
        assert_eq!(window.find("worktrees-count").label(), Some("4"));
        window.find(detached_id.clone());
        window.click("desk-filter", cx);
        window.input("notes detached", cx);
    });
    frame(cx, handle, |window, cx| {
        assert_eq!(window.find("desk-filter").value(), Some("notes detached"));
        assert_eq!(window.find("worktrees-count").label(), Some("1"));
        window.find(detached_id.clone());
        window.press("cmd-a", cx);
        window.input("no-worktree-with-this-name", cx);
    });
    frame(cx, handle, |window, cx| {
        assert_eq!(window.find("worktrees-count").label(), Some("0"));
        assert_eq!(window.find("worktrees-empty").label(), Some("No worktrees match “no-worktree-with-this-name”"));
        window.click("worktrees-clear-filter", cx);
    });
    frame(cx, handle, |window, cx| {
        assert_eq!(window.find("worktrees-count").label(), Some("4"));
        assert_eq!(window.find("desk-filter").value(), Some(""));
        assert_eq!(window.find("work-filter").value(), Some("no-branch-with-this-name"));
        desk.update(cx, |desk, cx| {
            let snapshot = Arc::make_mut(&mut desk.snapshot);
            snapshot.envs.iter_mut().find(|env| env.id == "shop").unwrap().worktrees.clear();
            desk.rebuild(window, cx);
        });
    });
    frame(cx, handle, |window, cx| {
        assert_eq!(window.find("worktrees-empty").label(), Some("No worktrees in this Desk."));
        desk.update(cx, |desk, cx| {
            let snapshot = Arc::make_mut(&mut desk.snapshot);
            let RepoData { error, .. } = snapshot.repos.iter_mut().find(|repo| repo.id == "shop").unwrap();
            *error = Some("Worktrees: not readable".into());
            desk.rebuild(window, cx);
        });
    });
    frame(cx, handle, |window, cx| {
        assert_eq!(window.find("worktrees-count").label(), Some("—"));
        assert_eq!(window.find("worktrees-empty").label(), Some("Couldn’t load worktrees."));
        desk.update(cx, |desk, cx| {
            Arc::make_mut(&mut desk.snapshot).repos.iter_mut().find(|repo| repo.id == "shop").unwrap().error = None;
            desk.last_update = None;
            desk.cached_at = None;
            desk.rebuild(window, cx);
        });
    });
    frame(cx, handle, |window, _| {
        assert_eq!(window.find("worktrees-count").label(), Some("Loading worktrees"));
        assert_eq!(window.find("worktrees-empty").label(), Some("Loading worktrees…"));
    });
}

#[gpui_kit::test]
fn worktrees_projection_only_rebuilds_when_its_inputs_change(cx: &mut TestAppContext) {
    let (handle, desk) = open_demo(cx);
    wait_for_first_snapshot(cx, &desk);
    let initial = frame(cx, handle, |window, cx| {
        assert_eq!(window.find("worktrees-collapse").expanded(), Some(false));
        // The startup feed may install a newer Snapshot without rebuilding
        // Worktrees. Start with the current Snapshot projected before folding.
        desk.update(cx, |desk, _| desk.rebuild_worktrees());
        let before = Arc::downgrade(&desk.read(cx).snapshot);
        let initial = desk.read(cx).worktrees.projection_builds;
        window.within("work-repo-shop-shop").click("work-repo-chevron", cx);
        assert_eq!(window.find("work-repo-shop-shop").expanded(), Some(false));
        assert!(std::ptr::eq(before.as_ptr(), Arc::as_ptr(&desk.read(cx).snapshot)));
        let actual = desk.read(cx).worktrees.projection_builds;
        eprintln!("Worktree projections after folding Work: {}", actual - initial);
        assert_eq!(actual, initial, "folding Work leaves all Worktrees inputs unchanged");
        window.click("desk-filter", cx);
        window.input("projection-fixture", cx);
        initial
    });
    frame(cx, handle, |window, cx| {
        assert_eq!(desk.read(cx).worktrees.projection_builds, initial + 1);
        assert_eq!(window.find("worktrees-count").label(), Some("0"));
        desk.update(cx, |desk, cx| {
            let fresh = Arc::make_mut(&mut desk.snapshot);
            for repo in ["shop", "pay"] {
                fresh.envs.iter_mut().find(|env| env.id == repo).unwrap().worktrees.push(tree("/demo/projection-fixture", false, None));
            }
            desk.rebuild(window, cx);
        });
    });
    frame(cx, handle, |window, cx| {
        assert_eq!(desk.read(cx).worktrees.projection_builds, initial + 2);
        assert_eq!(window.find("worktrees-count").label(), Some("1"));
        desk.update(cx, |desk, cx| {
            Arc::make_mut(&mut desk.session.as_mut().unwrap().config).desk_mut(demo::SHOP).unwrap().repos.push("pay".into());
            desk.rebuild(window, cx);
        });
    });
    frame(cx, handle, |window, cx| {
        assert_eq!(desk.read(cx).worktrees.projection_builds, initial + 3);
        assert_eq!(window.find("worktrees-count").label(), Some("2"));
        desk.update(cx, |desk, cx| {
            let mut next = (*desk.snapshot).clone();
            next.envs.iter_mut().find(|env| env.id == "shop").unwrap().worktrees.retain(|tree| tree.path != Path::new("/demo/projection-fixture"));
            desk.snapshot = Arc::new(next);
            desk.rebuild(window, cx);
        });
    });
    frame(cx, handle, |window, cx| {
        let actual = desk.read(cx).worktrees.projection_builds;
        eprintln!("Worktree projections after four input changes: {}", actual - initial);
        assert_eq!(actual, initial + 4);
        assert_eq!(window.find("worktrees-count").label(), Some("1"));
    });
}

#[gpui_kit::test]
fn worktrees_cursor_visits_at_most_one_list_per_frame(cx: &mut TestAppContext) {
    use hj_desk_core::ticket::TicketKey;
    const ROWS: usize = 1024;
    let (handle, desk) = open_demo(cx);
    wait_for_first_snapshot(cx, &desk);
    frame(cx, handle, |window, cx| {
        desk.update(cx, |desk, cx| {
            Arc::make_mut(&mut desk.snapshot).envs.iter_mut().find(|env| env.id == "shop").unwrap().worktrees =
                (0..ROWS).map(|ix| tree(&format!("/demo/cursor-{ix:04}"), ix == 0, Some("main"))).collect();
            desk.rebuild(window, cx);
        });
        window.click("worktrees-collapse", cx);
        desk.read(cx).worktrees.focus.clone().focus(window, cx);
    });
    frame(cx, handle, |window, cx| {
        let frame_visits = |selection, window: &mut Window, cx: &mut App| {
            desk.update(cx, |desk, cx| {
                desk.ui.selected = Some(selection);
                desk.worktrees.clear_selection();
                desk.worktrees.cursor_visits.set(0);
                cx.notify();
            });
            window.render_frame(cx);
            desk.read(cx).worktrees.cursor_visits.get()
        };
        assert_eq!(window.find("worktrees-list").focused(), Some(true));
        window.find(row_id("shop", Path::new("/demo/cursor-0000")));
        window.find(row_id("shop", Path::new("/demo/cursor-0001")));
        let worktree = desk.read(cx).worktrees.list.rows.last().unwrap().selection();
        let ticket_visits = frame_visits(model::Selection::Ticket(TicketKey::parse("ABC-136").unwrap()), window, cx);
        let worktree_visits = frame_visits(worktree, window, cx);
        eprintln!("{ROWS} rows; cursor row visits per frame: Ticket={ticket_visits}, last Worktree={worktree_visits}");
        assert_eq!(ticket_visits, 0, "Ticket selection does not compare any Worktree rows");
        assert!((1..=ROWS).contains(&worktree_visits), "the selected Worktree is resolved once, not once per visible row");
        assert_eq!(desk.read(cx).worktree_cursor(), ROWS - 1);
    });
}

#[gpui_kit::test]
fn worktrees_retains_rows_and_shows_stale_warning_on_failed_refresh(cx: &mut TestAppContext) {
    let (handle, desk) = open_demo(cx);
    wait_for_first_snapshot(cx, &desk);
    let (count, row) = cx.read(|cx| {
        let desk = desk.read(cx);
        let row = &desk.worktrees.list.rows[0];
        (desk.worktrees.list.total.to_string(), row_id(&row.repo, &row.tree.path))
    });
    frame(cx, handle, |window, cx| {
        assert!(window.try_find("worktrees-stale").is_none());
        assert!(window.try_find("worktrees-list").is_none());
        desk.update(cx, |desk, cx| {
            let mut failed = (*desk.snapshot).clone();
            failed.envs.iter_mut().find(|env| env.id == "shop").unwrap().worktrees.clear();
            failed.repos.iter_mut().find(|repo| repo.id == "shop").unwrap().error = Some("Worktrees: not readable".into());
            failed.keep_stale_from(&desk.snapshot);
            desk.snapshot = Arc::new(failed);
            desk.rebuild(window, cx);
        });
    });
    frame(cx, handle, |window, cx| {
        assert_eq!(window.find("worktrees-count").label(), Some(count.as_str()));
        assert_eq!(window.find("worktrees-stale").label(), Some("Stale: shop: Worktrees: not readable"));
        assert!(window.try_find("worktrees-list").is_none());
        window.click("worktrees-collapse", cx);
        window.find(row.clone());
        window.find("worktrees-stale");
    });
}

#[gpui_kit::test]
fn worktrees_adapts_to_window_height_without_overwriting_its_preferred_size(cx: &mut TestAppContext) {
    let (handle, desk) = open_demo(cx);
    wait_for_first_snapshot(cx, &desk);
    cx.simulate_window_resize(handle, size(px(1280.), px(900.)));
    let (manual, pulls) = frame(cx, handle, |window, cx| {
        window.click("worktrees-collapse", cx);
        let trees = window.find("worktrees-pane").bounds();
        let edge = point(trees.center().x, trees.top());
        window.drag(edge, point(edge.x, edge.y - px(160.)), cx);
        window.render_frame(cx);
        (window.find("worktrees-pane").bounds().size.height, window.find("pull-requests-pane").bounds().size.height)
    });
    assert!(manual > px(290.));
    cx.simulate_window_resize(handle, size(px(1280.), px(640.)));
    frame(cx, handle, |window, _| {
        let clamped = window.find("worktrees-pane").bounds().size.height;
        assert!(clamped > px(32.) && clamped < manual);
        assert_eq!(window.find("pull-requests-pane").bounds().size.height, pulls);
    });
    cx.simulate_window_resize(handle, size(px(1280.), px(900.)));
    frame(cx, handle, |window, _| assert_eq!(window.find("worktrees-pane").bounds().size.height, manual));
}

#[gpui_kit::test]
fn worktrees_and_pulls_keep_their_headers_at_minimum_window_height(cx: &mut TestAppContext) {
    let (handle, desk) = open_demo(cx);
    wait_for_first_snapshot(cx, &desk);
    cx.simulate_window_resize(handle, size(px(1100.), px(640.)));
    frame(cx, handle, |window, cx| {
        window.click("worktrees-collapse", cx);
        for id in ["tickets-header", "work-header", "worktrees-header", "pull-requests-header"] {
            assert!(window.find(id).visible());
            assert_eq!(window.find(id).bounds().size.height, px(32.));
        }
        assert_eq!(window.find("worktrees-pane").bounds().size.height, px(152.));
        assert_eq!(window.find("pull-requests-pane").bounds().size.height, px(208.));
        assert_eq!(window.find("pull-requests-pane").bounds().bottom(), window.find("desk-status").bounds().top());
    });
}
