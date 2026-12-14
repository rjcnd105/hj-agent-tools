use super::*;
use crate::tests::{open_demo, wait_for_first_snapshot};
use gpui_kit::{
    AnyWindowHandle, TestAppContext,
    test::{TestQueryExt as _, TestWindowExt as _},
};
use std::cell::Cell;

thread_local! {
    pub(super) static DERIVATIONS: Cell<usize> = const { Cell::new(0) };
}

fn frame(cx: &mut TestAppContext, handle: AnyWindowHandle, f: impl FnOnce(&mut Window, &mut App)) {
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        f(window, cx);
    })
    .unwrap();
}

fn file(cx: &TestAppContext, desk: &Entity<HjDesk>) -> PathBuf {
    cx.read(|cx| desk.read(cx).config_path.clone().unwrap())
}

fn desks(path: &Path) -> Vec<String> {
    Config::load(path).unwrap().desks.into_iter().map(|desk| desk.name).collect()
}

#[cfg(unix)]
#[test]
fn settings_contents_distinguish_symlink_targets_with_the_same_mtime() {
    use std::{
        fs::{File, FileTimes},
        os::unix::fs::symlink,
        time::SystemTime,
    };

    let (mut config, backend) = demo::build().unwrap();
    let dir = backend.state_dir.join("config-contents-test");
    std::fs::create_dir(&dir).unwrap();
    for name in ["first", "second"] {
        config.desks.reverse();
        let path = dir.join(name);
        config.save(&path).unwrap();
        File::open(path).unwrap().set_times(FileTimes::new().set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(123))).unwrap();
    }
    let settings = dir.join("config.json");
    let replacement = settings.with_extension("new");
    symlink("first", &settings).unwrap();
    let first = read_settings(&settings).unwrap();
    symlink("second", &replacement).unwrap();
    std::fs::rename(replacement, &settings).unwrap();
    assert_ne!(first.desks[0].name, read_settings(&settings).unwrap().desks[0].name);
}

#[gpui_kit::test]
fn switching_projects_replaces_panes_without_reloading_the_repository_snapshot(cx: &mut TestAppContext) {
    use gpui_kit::{Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PlatformInput};

    let (handle, desk) = open_demo(cx);
    wait_for_first_snapshot(cx, &desk);
    let snapshot = cx.read(|cx| desk.read(cx).snapshot.clone());
    frame(cx, handle, |window, cx| {
        assert!(window.try_find("desk-tabs-row").is_none());
        let row = window.find("title-bar").bounds();
        let toolbar = window.find("desk-toolbar-row").bounds();
        assert_eq!(row.bottom(), toolbar.top());
        assert_eq!(toolbar.bottom(), window.find("desk-panes").bounds().top());
        let tabs = window.within("title-bar");
        assert_eq!(crate::tests::find_desk_tab(&tabs, "Shop").role(), Some(Role::Tab));
        assert_eq!(tabs.find_by_label("Pay").role(), Some(Role::Tab));
        let tabs = window.within("desk-tabs");
        assert_eq!(crate::tests::find_desk_tab(&tabs, "Shop").selected(), Some(true));
        assert_eq!(tabs.find_by_label("Pay").selected(), Some(false));
        assert!(tabs.try_find("desk-Shop-health").is_none());
        assert!(tabs.try_find("desk-Pay-health").is_none());
        tabs.find("desk-close");
        // A slight drift while clicking must not start the title bar's window drag.
        let position = tabs.find_by_label("Pay").bounds().center();
        let after_drift = gpui_kit::point(position.x + px(1.), position.y);
        let modifiers = Modifiers::default();
        window.dispatch_event(
            PlatformInput::MouseDown(MouseDownEvent { button: MouseButton::Left, position, modifiers, click_count: 1, first_mouse: false }),
            cx,
        );
        window.dispatch_event(PlatformInput::MouseMove(MouseMoveEvent { position: after_drift, pressed_button: Some(MouseButton::Left), modifiers }), cx);
        window.dispatch_event(PlatformInput::MouseUp(MouseUpEvent { button: MouseButton::Left, position: after_drift, modifiers, click_count: 1 }), cx);
    });
    cx.run_until_parked();
    frame(cx, handle, |window, cx| {
        assert_eq!(window.within("desk-tabs").find_by_label("Pay").selected(), Some(true));
        window.within("tickets-views").find_by_label("Payments");
        window.find("tickets-row-PAY-21");
        assert!(window.try_find("tickets-row-ABC-134").is_none());
        window.find("work-repo-pay-pay");
        assert!(window.try_find("work-repo-shop-shop").is_none());
        assert!(Arc::ptr_eq(&desk.read(cx).snapshot, &snapshot));
    });
}

#[gpui_kit::test]
fn titlebar_desk_list_switches_repositories_and_profile_opens_active_connections(cx: &mut TestAppContext) {
    let (handle, desk) = open_demo(cx);
    wait_for_first_snapshot(cx, &desk);
    frame(cx, handle, |window, cx| {
        assert_eq!(window.find("title-bar").bounds().size.height, px(32.));
        let bar = window.within("title-bar");
        let add = bar.find("desk-add");
        let list = bar.find("titlebar-desk-list");
        assert_eq!(list.label(), Some("All desk tabs"));
        let pay = bar.find_by_label("Pay");
        let tab_list = "desk-tabs".into();
        assert!(pay.path().contains(&tab_list));
        assert!(!add.path().contains(&tab_list));
        assert!(!list.path().contains(&tab_list));
        assert!(pay.bounds().right() <= add.bounds().left());
        assert!(add.bounds().right() <= list.bounds().left());
        for control in [add, list] {
            assert!((control.bounds().center().y - pay.bounds().center().y).abs() <= px(2.));
        }
        assert_eq!(bar.find("titlebar-profile").label(), Some("Accounts for Shop"));
        window.click("titlebar-desk-list", cx);
    });
    frame(cx, handle, |window, cx| {
        let mut popup = window.within("popup-menu");
        assert_eq!(popup.find_by_label("Shop").checked(), Some(true));
        let pay = popup.find_by_label("Pay");
        assert_ne!(pay.checked(), Some(true));
        popup.click(pay.path().last().unwrap().clone(), cx);
    });
    cx.run_until_parked();
    frame(cx, handle, |window, cx| {
        assert_eq!(window.within("desk-tabs").find_by_label("Pay").selected(), Some(true));
        assert_eq!(window.find("toolbar-repo").label(), Some("Repository pay"));
        assert_eq!(window.find("titlebar-profile").label(), Some("Accounts for Pay"));
        window.click("titlebar-profile", cx);
    });
    frame(cx, handle, |window, _| {
        window.find("settings-nav-connections");
        assert_eq!(window.find("settings-desk").value(), Some("Pay"));
    });
}

#[gpui_kit::test]
fn titlebar_bell_keeps_last_known_attention_while_herdr_is_unreachable(cx: &mut TestAppContext) {
    let (handle, desk) = open_demo(cx);
    wait_for_first_snapshot(cx, &desk);
    cx.run_until_parked();
    frame(cx, handle, |window, cx| {
        assert_eq!(window.find("titlebar-bell").label(), Some("Needs you, 1 blocked, 1 done"));
        assert_eq!(window.find("desk-needs-you").label(), Some("Shop · 1 blocked · 1 done"));
        desk.update(cx, |desk, cx| desk.apply_herdr(&[], &[], Some("unreachable"), window, cx));
        window.click("titlebar-bell", cx);
    });
    frame(cx, handle, |window, _| {
        window.find("inbox-offline");
        assert_eq!(window.find("titlebar-bell").label(), Some("Needs you, 1 blocked, 1 done"));
        assert!(window.try_find("desk-activity").is_none());
    });
}

#[gpui_kit::test]
fn toolbar_previews_commit_recovery_and_the_toast_redoes_that_change(cx: &mut TestAppContext) {
    let (handle, desk) = open_demo(cx);
    wait_for_first_snapshot(cx, &desk);
    let (runner, repo) = cx.read(|cx| {
        let desk = desk.read(cx);
        (desk.session.as_ref().unwrap().backend.runner.clone(), desk.snapshot.repo_env("shop").unwrap().path.clone())
    });
    let git = |args: &[&str]| runner.run(&hj_desk_core::git::git(&repo).args(args.iter().copied())).unwrap().ok().unwrap();
    let parent = git(&["rev-parse", "HEAD"]);
    std::fs::write(repo.join("recovery.txt"), "commit me\n").unwrap();
    git(&["add", "recovery.txt"]);
    git(&["commit", "-qm", "Recover this", "--", "recovery.txt"]);
    let expected = git(&["rev-parse", "HEAD"]);
    std::fs::write(repo.join("recovery.txt"), "keep this edit\n").unwrap();
    frame(cx, handle, |window, cx| {
        cx.set_reduce_motion(true);
        desk.update(cx, |desk, cx| desk.refresh(RefreshKind::Keep, window, cx));
    });
    cx.run_until_parked();
    frame(cx, handle, |window, cx| {
        let undo = window.find("toolbar-undo");
        let tip = undo.description().unwrap();
        assert!(tip.contains(&parent[..8]) && tip.contains("index and files unchanged"), "{tip}");
        window.click("toolbar-undo", cx);
    });
    cx.run_until_parked();
    assert_eq!(git(&["rev-parse", "HEAD"]), parent);
    assert_eq!(git(&["show", ":recovery.txt"]), "commit me\n");
    frame(cx, handle, |window, cx| {
        assert!(window.find("action-toast-message").label().unwrap().contains("Recover this"));
        window.click("history-toast-redo", cx);
    });
    cx.run_until_parked();
    assert_eq!(git(&["rev-parse", "HEAD"]), expected);
    assert_eq!(std::fs::read_to_string(repo.join("recovery.txt")).unwrap(), "keep this edit\n");
}

#[gpui_kit::test]
fn repository_toolbar_undo_and_redo_follow_the_real_checkout(cx: &mut TestAppContext) {
    use hj_desk_core::git::git;

    let (handle, desk) = open_demo(cx);
    wait_for_first_snapshot(cx, &desk);
    let (runner, repo) = cx.read(|cx| {
        let desk = desk.read(cx);
        (desk.session.as_ref().unwrap().backend.runner.clone(), desk.snapshot.repo_env("shop").unwrap().path.clone())
    });
    let git = |args: &[&str]| runner.run(&git(&repo).args(args.iter().copied())).unwrap().ok().unwrap();
    let head = || git(&["branch", "--show-current"]).trim().to_owned();
    let original = head();
    frame(cx, handle, |window, cx| {
        let redo = window.find("toolbar-redo");
        assert_eq!(redo.disabled(), Some(true));
        assert_eq!(redo.label(), Some("Redo"));
        assert_eq!(redo.description(), Some("Redo · No recent undo to redo"));
        assert_eq!(window.find("toolbar-repo").label(), Some("Repository shop"));
        assert_eq!(window.find("toolbar-branch").label(), Some(format!("Branch {original}").as_str()));
        assert!(window.try_find("toolbar-pr").is_none());
        window.click(format!("work-item-shop-{}", crate::demo::MAIL), cx);
        window.render_frame(cx);
        assert_eq!(window.find("toolbar-branch").label(), Some(format!("Branch {original}").as_str()), "the toolbar reads the repo HEAD, not the selected ref");
    });
    git(&["checkout", "-b", "toolbar-demo"]);
    frame(cx, handle, |window, cx| desk.update(cx, |desk, cx| desk.refresh(RefreshKind::Reload, window, cx)));
    cx.run_until_parked();
    frame(cx, handle, |window, cx| {
        assert_eq!(window.find("toolbar-branch").label(), Some("Branch toolbar-demo"));
        let undo = window.find("toolbar-undo");
        assert_ne!(undo.disabled(), Some(true));
        assert_eq!(undo.label(), Some("Undo checkout toolbar-demo"));
        assert_eq!(undo.description(), Some(format!("Undo checkout toolbar-demo · Switch to {original}").as_str()));
        window.press("cmd-f", cx);
        window.input("temporary filter", cx);
        window.press("cmd-z", cx);
        window.render_frame(cx);
        assert_eq!(window.find("desk-filter").value(), Some(""), "text input owns Undo");
        window.press("cmd-shift-z", cx);
        window.render_frame(cx);
        assert_eq!(window.find("desk-filter").value(), Some("temporary filter"), "text input owns Redo");
    });
    cx.run_until_parked();
    assert_eq!(head(), "toolbar-demo", "neither Input shortcut undoes the Git checkout");
    for palette in [false, true] {
        frame(cx, handle, |window, cx| {
            desk.update(cx, |desk, cx| {
                if palette {
                    desk.open_palette(window, cx);
                } else {
                    desk.open_settings(settings::Section::Commit, window, cx);
                }
            });
            window.render_frame(cx);
            assert!(window.has_active_dialog(cx), "palette={palette}");
            // Exercise the guard even if the dialog has no Desk ancestor.
            desk.update(cx, |desk, cx| desk.toolbar_history_action("repo.undo", window, cx));
            window.press("cmd-z", cx);
        });
        cx.run_until_parked();
        assert_eq!(head(), "toolbar-demo", "overlay (palette={palette}) must not cause Git Undo");
        frame(cx, handle, |window, cx| window.close_dialog(cx));
    }
    frame(cx, handle, |window, cx| {
        window.press("cmd-4", cx);
        window.render_frame(cx);
        window.press("cmd-z", cx);
    });
    cx.run_until_parked();
    assert_eq!(head(), original);
    frame(cx, handle, |window, cx| {
        assert_eq!(window.find("toolbar-branch").label(), Some(format!("Branch {original}").as_str()));
        let redo = window.find("toolbar-redo");
        assert_ne!(redo.disabled(), Some(true));
        assert_eq!(redo.label(), Some("Redo checkout toolbar-demo"));
        desk.update(cx, |desk, cx| desk.open_palette(window, cx));
        window.render_frame(cx);
        assert!(window.has_active_dialog(cx));
        desk.update(cx, |desk, cx| desk.toolbar_history_action("repo.redo", window, cx));
        window.press("cmd-shift-z", cx);
    });
    cx.run_until_parked();
    assert_eq!(head(), original, "the palette must not cause Git Redo");
    frame(cx, handle, |window, cx| {
        window.close_dialog(cx);
        window.render_frame(cx);
        window.press("cmd-4", cx);
        window.render_frame(cx);
        window.press("cmd-shift-z", cx);
    });
    cx.run_until_parked();
    assert_eq!(head(), "toolbar-demo");
    frame(cx, handle, |window, _| assert_eq!(window.find("toolbar-redo").description(), Some("Redo · No recent undo to redo")));
}

#[test]
fn toolbar_checkout_options_only_need_refs_and_occupied_worktrees() {
    use hj_desk_core::git::Worktree;

    let branches: Vec<_> = (0..10_001)
        .map(|ix| Branch {
            name: if ix == 10_000 { "origin/remote-only".into() } else { format!("branch-{ix}") },
            kind: if ix == 10_000 { RefKind::Remote { remote: "origin".into() } } else { RefKind::Local },
            sha: "abc123".into(),
            upstream: None,
            ahead: 0,
            behind: 0,
            gone: false,
            worktree: None,
            is_head: ix == 0,
            committed_at: 0,
            subject: String::new(),
        })
        .collect();
    let path = PathBuf::from("/repo");
    let worktrees = branches[..5_000]
        .iter()
        .enumerate()
        .map(|(ix, branch)| Worktree {
            path: if ix == 0 { path.clone() } else { path.join(&branch.name) },
            sha: branch.sha.clone(),
            branch: Some(branch.name.clone()),
            is_main: ix == 0,
            locked: false,
            prunable: false,
        })
        .collect();
    let repo = RepoEnv {
        id: "repo".into(),
        path,
        base: "branch-0".into(),
        forge: None,
        worktrees,
        server: None,
        undo: Default::default(),
        operations: Default::default(),
        physical_path: None,
        tracking: action::Tracking::NoRemote,
    };
    // This is the same iterator the popup consumes; it has no action Env or WorkItem list.
    let mut options = branch_checkout_options(&repo, &branches);
    for ix in 0..10_000 {
        let (branch, reason) = options.next().unwrap();
        assert_eq!(branch.kind, RefKind::Local);
        let expected = match ix {
            0 => Some("already checked out"),
            1..5_000 => Some("checked out in its own worktree"),
            _ => None,
        };
        assert_eq!(reason, expected);
    }
    assert!(options.next().is_none(), "remote refs are not checkout options here");
}

#[gpui_kit::test]
fn spacing_status_message_is_inset_from_the_left_edge(cx: &mut TestAppContext) {
    let (handle, desk) = open_demo(cx);
    wait_for_first_snapshot(cx, &desk);
    frame(cx, handle, |window, _| {
        let bar = window.find("desk-status").bounds();
        let message = window.find("desk-status-message").bounds();
        let pill = window.find("desk-needs-you").bounds();
        assert_eq!(bar.size.height, px(22.));
        assert_eq!(message.left() - bar.left(), px(8.));
        assert_eq!(pill.size.height, px(15.));
        assert!((pill.center().y - bar.center().y).abs() <= px(1.));
        for id in ["desk-needs-you", "menu-activity-toggle", "desk-updated"] {
            let control = window.find(id).bounds();
            assert!(bar.top() < control.top() && control.bottom() < bar.bottom(), "{id} clips");
        }
    });
}

#[gpui_kit::test]
fn detail_close_clears_ticket_pr_and_work_selection(cx: &mut TestAppContext) {
    let (handle, desk) = open_demo(cx);
    wait_for_first_snapshot(cx, &desk);
    let work = format!("work-item-shop-{}", crate::demo::MAIL);
    for id in ["tickets-row-ABC-135", "pr-shop-7", work.as_str()] {
        frame(cx, handle, |window, cx| {
            window.click(id.to_owned(), cx);
            assert_eq!(window.find(id.to_owned()).selected(), Some(true));
            assert!(window.find("detail-pane").visible());
            assert_eq!(window.find("detail-close").label(), Some("Close detail"));
            let detail_focus = desk.read(cx).detail.pane_focus.clone();
            detail_focus.focus(window, cx);
            window.click("detail-close", cx);
            assert!(window.try_find("detail-pane").is_none());
            let desk = desk.read(cx);
            assert!(desk.ui.selected.is_none());
            assert_eq!(window.find(id.to_owned()).selected(), Some(false));
            let focus = match id {
                "tickets-row-ABC-135" => &desk.tickets.focus,
                "pr-shop-7" => &desk.pull_requests.focus,
                _ => &desk.work.focus,
            };
            assert!(focus.is_focused(window));
        });
        cx.run_until_parked();
    }
}

#[gpui_kit::test]
fn pane_headers_share_one_baseline_with_compact_section_headers(cx: &mut TestAppContext) {
    let (handle, desk) = open_demo(cx);
    wait_for_first_snapshot(cx, &desk);
    cx.simulate_window_resize(handle, size(px(1440.), px(900.)));
    frame(cx, handle, |window, cx| {
        assert!(window.try_find("detail-header").is_none(), "Detail should not allocate an empty header");
        window.click("tickets-row-ABC-135", cx);
        let toolbar = window.find("desk-toolbar-row").bounds();
        let baseline = window.find("graph-header").bounds().bottom();
        for id in ["tickets-header", "graph-header", "detail-header", "summary-header"] {
            let header = window.find(id).bounds();
            assert_eq!(header.top(), toolbar.bottom(), "{id} starts off the shared baseline");
            assert_eq!(header.bottom(), baseline, "{id} ends off the shared baseline");
            assert_eq!(header.size.height, px(32.), "{id}");
        }
        for id in ["work-header", "worktrees-header", "pull-requests-header"] {
            assert_eq!(window.find(id).bounds().size.height, px(32.), "{id}");
        }
        for id in ["tickets-groups", "summary-filters"] {
            assert_eq!(window.find(id).bounds().size.height, px(24.), "{id}");
        }
        let badge = window.find("desk-Shop-needs").bounds();
        let close = window.find("desk-close").bounds();
        assert_eq!(badge.size.height, px(15.));
        assert!(badge.right() <= close.left());
        assert!((badge.center().y - close.center().y).abs() <= px(1.));
    });
}

fn assert_header_clearance(header: gpui_kit::Bounds<gpui_kit::Pixels>, control: gpui_kit::Bounds<gpui_kit::Pixels>, label: &str) {
    let top_gap = control.top() - header.top();
    let bottom_gap = header.bottom() - px(1.) - control.bottom();
    assert!(top_gap >= px(4.) && bottom_gap >= px(4.), "{label}: top {top_gap:?}, bottom {bottom_gap:?} clear of divider");
}

fn assert_inset_header_focus(window: &Window, cx: &App, header_id: &'static str, control_id: &'static str) {
    let scale = window.scale_factor();
    let control = window.find(control_id).bounds().scale(scale);
    let header = window.find(header_id).bounds().scale(scale);
    let stroke = gpui_kit::Edges::all(px(2.)).scale(scale);
    let gap = px(4.).scale(scale);
    let rings: Vec<_> = window
        .painted_quads()
        .into_iter()
        .filter(|quad| {
            quad.bounds.contains(&control.center()) && quad.border_widths.top > px(0.).scale(scale) && quad.border_color.alpha(1.) == cx.theme().ring.alpha(1.)
        })
        .collect();
    let ring = rings.first().unwrap_or_else(|| panic!("{control_id}: focus must paint a border"));
    // The renderer may split one outlined quad into bands with different masks.
    assert!(rings.iter().all(|part| part.bounds == ring.bounds && part.border_widths == stroke), "{control_id}: more than one focus border");
    assert_eq!((ring.bounds.top(), ring.bounds.bottom()), (control.top().round(), control.bottom().round()), "{control_id}: focus escapes the control");
    assert!(
        ring.bounds.top() - header.top() >= gap && header.bottom() - px(1.).scale(scale) - ring.bounds.bottom() >= gap,
        "{control_id}: painted ring {:?} in {header:?}",
        ring.bounds
    );
}

#[gpui_kit::test]
fn graph_tabs_clear_the_header_divider(cx: &mut TestAppContext) {
    let (handle, desk) = open_demo(cx);
    wait_for_first_snapshot(cx, &desk);
    frame(cx, handle, |window, cx| {
        let ids = ["graph-show-history", "graph-show-refs", "graph-show-changes"];
        assert_eq!(window.find(ids[0]).checked(), Some(true));
        for _ in 0..100 {
            if window.find(ids[1]).focused() == Some(true) {
                break;
            }
            window.press("tab", cx);
        }
        assert_eq!(window.find(ids[1]).focused(), Some(true));
        for zoom in [0, 1] {
            desk.update(cx, |desk, cx| desk.apply_zoom(zoom, false, window, cx));
            window.render_frame(cx);
            let header = window.find("graph-header").bounds();
            let track = window.find("graph-tabs").bounds();
            assert_header_clearance(header, track, "graph-tabs");
            for id in ids {
                let control = window.find(id).bounds();
                assert!(control.top() >= track.top() && control.bottom() <= track.bottom(), "{id} exceeds the painted track");
            }
            assert_inset_header_focus(window, cx, "graph-header", ids[1]);
        }
        window.press("space", cx);
        assert_eq!(window.find(ids[1]).checked(), Some(true));
    });
}

#[gpui_kit::test]
fn work_filter_clears_the_header_divider_when_focused(cx: &mut TestAppContext) {
    let (handle, desk) = open_demo(cx);
    wait_for_first_snapshot(cx, &desk);
    frame(cx, handle, |window, cx| {
        let clearance = |window: &Window| assert_header_clearance(window.find("work-header").bounds(), window.find("work-filter").bounds(), "work-filter");
        clearance(window);
        window.click("work-filter", cx);
        for zoom in [0, 1] {
            desk.update(cx, |desk, cx| desk.apply_zoom(zoom, false, window, cx));
            window.render_frame(cx);
            let input = window.find("work-filter");
            assert_eq!(input.focused(), Some(true));
            assert_eq!(input.role(), Some(Role::TextInput));
            assert_eq!(input.label(), Some("Filter Work branches"));
            assert!((input.bounds().size.height - HEADER_CONTROL_H.to_pixels(window.rem_size())).abs() <= px(0.5));
            clearance(window);
            assert_inset_header_focus(window, cx, "work-header", "work-filter");
        }
        window.input("paging", cx);
        assert_eq!(window.find("work-filter").value(), Some("paging"));
        window.within("work-header").click("clean", cx);
        assert_eq!(window.find("work-filter").value(), Some(""));
    });
}

#[gpui_kit::test]
fn toolbar_controls_match_the_compact_geometry(cx: &mut TestAppContext) {
    let (handle, desk) = open_demo(cx);
    wait_for_first_snapshot(cx, &desk);
    frame(cx, handle, |window, _| {
        let row = window.find("desk-toolbar-row").bounds();
        assert_eq!(row.size.height, px(28.));
        let fetch = window.find("toolbar-fetch");
        assert_eq!(fetch.label(), Some("Fetch"));
        for id in ["toolbar-current", "toolbar-fetch", "toolbar-pull", "toolbar-pull-menu", "toolbar-push", "toolbar-actions", "desk-filter", "desk-refresh"] {
            let control = window.find(id).bounds();
            assert_eq!(control.size.height, px(24.), "{id}");
            assert!((control.center().y - row.center().y).abs() <= px(1.), "{id}");
            assert!(control.left() >= row.left() && control.right() <= row.right(), "{id} clips");
        }
        let pull = window.find("toolbar-pull").bounds();
        let caret = window.find("toolbar-pull-menu").bounds();
        assert_eq!(pull.right(), caret.left());
        assert_eq!(caret.size.width, px(16.));
        assert_eq!(fetch.bounds().size.width, px(24.));
    });
}

#[gpui_kit::test]
fn toolbar_folds_the_d7_groups_in_narrow_viewports(cx: &mut TestAppContext) {
    let (handle, desk) = open_demo(cx);
    wait_for_first_snapshot(cx, &desk);
    let always = [
        "toolbar-repo",
        "toolbar-branch",
        "toolbar-current",
        "toolbar-fetch",
        "toolbar-pull",
        "toolbar-pull-menu",
        "toolbar-push",
        "toolbar-terminal",
        "toolbar-actions",
        "desk-filter",
        "desk-refresh",
    ];
    let folded = ["toolbar-undo", "toolbar-redo", "toolbar-branch-create", "toolbar-stash", "toolbar-pop"];
    for (width, label, more) in [(1440., true, false), (1100., true, false), (860., false, false), (740., false, true)] {
        cx.simulate_window_resize(handle, size(px(width), px(640.)));
        frame(cx, handle, |window, cx| {
            assert_eq!(window.viewport_size().width, px(width));
            assert_eq!(window.try_find("toolbar-actions-label").is_some(), label);
            assert_eq!(window.find("toolbar-actions").label(), Some("Actions"));
            assert_eq!(window.try_find("toolbar-more").is_some(), more);
            let row = window.find("desk-toolbar-row").bounds();
            for id in always {
                assert!(window.find(id).bounds().right() <= row.right(), "{id} at {width}");
            }
            for id in folded {
                assert_eq!(window.try_find(id).is_none(), more, "{id} at {width}");
            }
            if more {
                window.click("toolbar-more", cx);
                window.render_frame(cx);
                let menu = window.within("popup-menu");
                let redo = menu.find_by_label("Redo: No recent undo to redo");
                let branch = menu.find_by_label("Create branch…");
                let stash = menu.find_by_label("Stash changes…");
                let pop = menu.find_by_label("Pop stash");
                assert!(redo.bounds().bottom() < branch.bounds().top());
                assert!(branch.bounds().top() < stash.bounds().top() && stash.bounds().top() < pop.bounds().top());
                assert_eq!(pop.bounds().size.height, px(22.));
            }
        });
    }
}

#[test]
fn toolbar_kit_controls_use_a_monotonic_text_scale() {
    use gpui_kit::component::{Size, StyleSized as _};
    for (size, expected) in [(Size::XSmall, 10.), (Size::Small, 11.), (Size::Medium, 12.), (Size::Large, 13.)] {
        for mut control in [div().input_text_size(size), div().button_text_size(size), div().table_cell_size(size)] {
            assert_eq!(control.style().text.font_size.map(|s| s.to_pixels(px(BASE_REM))), Some(px(expected)));
        }
    }
}

#[gpui_kit::test]
fn zoom_shortcuts_scale_rem_size_by_eight_percent_and_reset(cx: &mut TestAppContext) {
    let (handle, desk) = open_demo(cx);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.rem_size(), px(BASE_REM));
        assert_eq!(cx.theme().mono_font_size, px(10.));
        assert!(window.try_find("desk-zoom-reset").is_none());

        // Cmd+Shift++ (reported as cmd-+ or cmd-shift-+) steps up by 8%.
        window.press("cmd-shift-+", cx);
        assert_eq!(desk.read(cx).zoom_level, 1);
        assert!((f32::from(window.rem_size()) - BASE_REM * 1.08).abs() < 0.01);
        assert_eq!(window.find("desk-zoom-reset").label(), Some("Zoom 108%"));

        // Cmd+Shift+- (reported as cmd-_ on macOS) steps back to 100%, then down to ~93%.
        window.press("cmd-_", cx);
        assert_eq!(desk.read(cx).zoom_level, 0);
        assert_eq!(window.rem_size(), px(BASE_REM));
        assert_eq!(cx.theme().mono_font_size, px(10.));
        assert!(window.try_find("desk-zoom-reset").is_none());

        window.press("cmd-shift--", cx);
        assert_eq!(desk.read(cx).zoom_level, -1);
        assert!((f32::from(window.rem_size()) - BASE_REM / 1.08).abs() < 0.01);
        assert_eq!(window.find("desk-zoom-reset").label(), Some("Zoom 93%"));

        // Cmd+0 resets immediately to 100%.
        window.press("cmd-0", cx);
        assert_eq!(desk.read(cx).zoom_level, 0);
        assert_eq!(window.rem_size(), px(BASE_REM));
        assert_eq!(cx.theme().mono_font_size, px(10.));
        assert!(window.try_find("desk-zoom-reset").is_none());
    })
    .unwrap();
}

#[gpui_kit::test]
fn toolbar_kit_menu_and_tooltip_type_matches_the_desk(cx: &mut TestAppContext) {
    use std::rc::Rc;

    #[derive(gpui_kit::IntoElement)]
    struct FontProbe(Rc<Cell<gpui_kit::Pixels>>);
    impl gpui_kit::RenderOnce for FontProbe {
        fn render(self, window: &mut Window, _: &mut App) -> impl IntoElement {
            self.0.set(window.text_style().font_size.to_pixels(window.rem_size()));
            "Sample text"
        }
    }
    struct Overlays(Entity<PopupMenu>, gpui_kit::AnyView);
    impl Render for Overlays {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            v_flex().w(px(240.)).child(self.0.clone()).child(self.1.clone())
        }
    }

    let menu_font = Rc::new(Cell::new(px(0.)));
    let tooltip_font = Rc::new(Cell::new(px(0.)));
    let open = cx.update(|cx| {
        gpui_kit::init(cx);
        let menu_probe = menu_font.clone();
        let tooltip_probe = tooltip_font.clone();
        gpui_kit::open_window(WindowOptions::default(), cx, move |window, cx| {
            let menu = PopupMenu::build(window, cx, |popup, window, cx| {
                popup
                    .label("Section")
                    .item(PopupMenuItem::new("Plain row"))
                    .item(PopupMenuItem::new("Disabled row").disabled(true))
                    .item(PopupMenuItem::element(move |_, _| FontProbe(menu_probe.clone())).accessibility_label("Custom row"))
                    .submenu("Submenu row", window, cx, |popup, _, _| popup.item(PopupMenuItem::new("Nested row")))
            });
            let tooltip = Tooltip::element(move |_, _| FontProbe(tooltip_probe.clone())).build(window, cx);
            cx.new(|_| Overlays(menu, tooltip))
        })
    });
    let handle = cx.foreground_executor().block_test(open).unwrap().0;
    frame(cx, handle, |window, _| {
        let menu = window.within("popup-menu");
        assert_eq!(menu_font.get(), px(11.));
        for row in ["Section", "Plain row", "Disabled row", "Custom row", "Submenu row"] {
            assert_eq!(menu.find_by_label(row).bounds().size.height, px(22.), "{row}");
        }
        assert_eq!(tooltip_font.get(), px(11.));
    });
}

#[gpui_kit::test]
fn toolbar_hover_tooltip_uses_compact_padding_and_qualifies_multi_repo_actions(cx: &mut TestAppContext) {
    let (handle, desk) = open_demo(cx);
    wait_for_first_snapshot(cx, &desk);
    let hover = |cx: &mut TestAppContext, id: &str, expected: &str, single_line: bool| {
        frame(cx, handle, |window, cx| {
            cx.set_reduce_motion(true);
            window.hover(id.to_owned(), cx);
        });
        cx.run_until_parked();
        cx.executor().advance_clock(Duration::from_millis(800));
        cx.run_until_parked();
        frame(cx, handle, |window, cx| {
            let tooltip = window.find("tooltip-content");
            assert_eq!(tooltip.label(), Some(expected));
            let scale = window.scale_factor();
            let content = tooltip.bounds().scale(scale);
            let fill: gpui_kit::Background = cx.theme().tokens.popover.into();
            let surface = window
                .painted_quads()
                .into_iter()
                .find(|quad| {
                    quad.background == fill
                        && quad.bounds.origin.x + px(9.).scale(scale) == content.origin.x
                        && quad.bounds.origin.y + px(5.).scale(scale) == content.origin.y
                })
                .expect("8×4px leading padding inside a 1px border")
                .bounds;
            assert_eq!(surface.size.width - content.size.width, px(18.).scale(scale));
            assert_eq!(surface.size.height - content.size.height, px(10.).scale(scale));
            assert!(surface.size.width <= px(280.).scale(scale));
            if single_line {
                assert_eq!(surface.size.height, px(22.).scale(scale));
            }
            window.hover("desk-status", cx);
        });
        cx.run_until_parked();
    };
    let tips = [
        ("toolbar-fetch", "Fetch (⌥-click: Fetch all repositories)"),
        ("toolbar-pull", "Pull (fast-forward only)"),
        ("toolbar-push", "Push"),
        ("toolbar-branch-create", "Create branch…"),
        ("toolbar-stash", "Stash changes…"),
        ("toolbar-pop", "Pop stash"),
        ("toolbar-terminal", "Open in Herdr"),
    ];
    for (id, tip) in tips {
        hover(cx, id, tip, id != "toolbar-fetch");
    }
    let path = file(cx, &desk);
    let mut config = Config::load(&path).unwrap();
    config.desk_mut(demo::SHOP).unwrap().repos.push("pay".into());
    config.save(&path).unwrap();
    frame(cx, handle, |window, cx| desk.update(cx, |desk, cx| desk.refresh(RefreshKind::Reload, window, cx)));
    cx.run_until_parked();
    for (id, tip) in tips {
        hover(cx, id, &format!("{tip} · shop"), id != "toolbar-fetch");
    }
}

#[test]
fn repository_marks_follow_declared_order_and_theme() {
    let repos = ["shop", "pay", "catalog", "login", "search", "images", "web"];
    let light = [0x4F46E5, 0x9333EA, 0x0D9488, 0xC2410C, 0xBE185D, 0x4D7C0F, 0x4F46E5];
    let dark = [0x818CF8, 0xC084FC, 0x2DD4BF, 0xFB923C, 0xF472B6, 0xA3E635, 0x818CF8];
    let mut desk = Desk { repos: repos.map(str::to_owned).into(), ..Desk::default() };
    for ((id, light), dark) in repos.into_iter().zip(light).zip(dark) {
        assert_eq!(repo_mark_color(&desk, id, false), Some(gpui_kit::rgb(light).into()));
        assert_eq!(repo_mark_color(&desk, id, true), Some(gpui_kit::rgb(dark).into()));
    }
    assert_eq!(repo_mark_color(&desk, "outside-desk", false), None);
    desk.repos.truncate(1);
    assert_eq!(repo_mark_color(&desk, "shop", false), None);
    assert_eq!(repo_mark_color(&desk, "shop", true), None);
}

#[gpui_kit::test]
fn toolbar_repository_picker_marks_the_trigger_and_every_menu_item_only_on_multi_repo_desks(cx: &mut TestAppContext) {
    let (handle, desk) = open_demo(cx);
    wait_for_first_snapshot(cx, &desk);
    frame(cx, handle, |window, cx| {
        assert!(window.within("toolbar-repo").try_find("repo-mark").is_none());
        window.click("toolbar-repo", cx);
        window.render_frame(cx);
        let menu = window.within("popup-menu");
        menu.find_by_label("shop");
        assert!(menu.try_find("repo-mark").is_none());
        window.press("escape", cx);
    });
    let path = file(cx, &desk);
    let mut config = Config::load(&path).unwrap();
    config.desk_mut(demo::SHOP).unwrap().repos.push("pay".into());
    config.save(&path).unwrap();
    frame(cx, handle, |window, cx| desk.update(cx, |desk, cx| desk.refresh(RefreshKind::Reload, window, cx)));
    cx.run_until_parked();
    frame(cx, handle, |window, cx| {
        assert_eq!(window.within("toolbar-repo").find("repo-mark").bounds().size, size(px(8.), px(8.)));
        window.click("toolbar-repo", cx);
        window.render_frame(cx);
        let menu = window.within("popup-menu");
        for repo in ["shop", "pay"] {
            let row = menu.find_by_label(repo).bounds();
            let mark = menu.find_all("repo-mark").into_iter().find(|mark| row.contains(&mark.bounds().center())).unwrap();
            assert_eq!(mark.bounds().size, size(px(8.), px(8.)));
        }
    });
}

#[gpui_kit::test]
fn toolbar_fetch_runs_git_fetch_for_the_selected_repository(cx: &mut TestAppContext) {
    let (handle, desk) = open_demo(cx);
    wait_for_first_snapshot(cx, &desk);
    let (runner, path) = cx.read(|cx| {
        let session = desk.read(cx).session.as_ref().unwrap();
        (session.backend.demo_runner.as_ref().unwrap().clone(), session.config.repo("shop").unwrap().path.clone())
    });
    use hj_desk_core::{git::git, run::Runner as _};
    let origin = path.with_file_name("origin.git");
    runner.run(&git(&origin).args(["update-ref", "refs/heads/feature/ABC-1-fetch-test", "refs/heads/main"])).unwrap().ok().unwrap();
    let fetched = || runner.run(&git(&path).args(["show-ref", "--verify", "--quiet", "refs/remotes/origin/feature/ABC-1-fetch-test"])).unwrap().code == 0;
    assert!(!fetched());
    frame(cx, handle, |window, cx| window.click("toolbar-fetch", cx));
    cx.run_until_parked();
    assert!(fetched(), "Fetch must update the selected repository's remote-tracking ref");
}

#[gpui_kit::test]
fn titlebar_and_toolbar_menus_open_below_their_trigger(cx: &mut TestAppContext) {
    use gpui_kit::{Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, PlatformInput};

    let (handle, desk) = open_demo(cx);
    wait_for_first_snapshot(cx, &desk);
    for trigger in ["titlebar-desk-list", "toolbar-repo", "toolbar-branch", "toolbar-pull-menu"] {
        frame(cx, handle, |window, cx| {
            let bounds = window.find(trigger).bounds();
            let position = bounds.center();
            // GPUI's AccessKit Click sends these events without first moving the pointer.
            let down = MouseDownEvent { button: MouseButton::Left, position, modifiers: Modifiers::default(), click_count: 1, first_mouse: false };
            window.dispatch_event(PlatformInput::MouseDown(down), cx);
            window.dispatch_event(
                PlatformInput::MouseUp(MouseUpEvent { button: MouseButton::Left, position, modifiers: Modifiers::default(), click_count: 1 }),
                cx,
            );
            window.render_frame(cx);
            // The branch picker is a searchable Select, not a registry menu.
            let menu = window.find(if trigger == "toolbar-branch" { "branch-option-main" } else { "popup-menu" }).bounds();
            let size = window.viewport_size();
            assert!(menu.top() >= bounds.bottom(), "{trigger}: menu {menu:?} covers its trigger {bounds:?}");
            assert!(menu.right() <= size.width && menu.bottom() <= size.height, "{trigger}: menu {menu:?} leaves the window {size:?}");
            window.press("escape", cx);
            window.render_frame(cx);
        });
    }
}

#[gpui_kit::test]
fn branch_picker_virtualizes_500_refs_and_searches_without_git(cx: &mut TestAppContext) {
    use hj_desk_core::herdr;

    let (handle, desk) = open_demo(cx);
    wait_for_first_snapshot(cx, &desk);
    let runner = cx.read(|cx| desk.read(cx).session.as_ref().unwrap().backend.demo_runner.as_ref().unwrap().clone());
    let terminal: herdr::Terminal = serde_json::from_value(serde_json::json!({"address":"s131-background", "agent":"pi", "status":"working"})).unwrap();
    let emit_herdr = |cx: &mut TestAppContext, terminal: &herdr::Terminal| {
        frame(cx, handle, |window, cx| {
            desk.update(cx, |desk, cx| {
                let spaces = desk.snapshot.herdr_spaces.clone();
                desk.apply_herdr(std::slice::from_ref(terminal), &spaces, None, window, cx);
            });
        });
        cx.run_until_parked();
    };
    emit_herdr(cx, &terminal);
    frame(cx, handle, |window, cx| {
        desk.update(cx, |desk, cx| {
            let mut snapshot = desk.snapshot.as_ref().clone();
            let data = snapshot.repos.iter_mut().find(|data| data.id == "shop").unwrap();
            let template = data.branches.iter().find(|b| b.kind == RefKind::Local && b.worktree.is_none()).unwrap().clone();
            data.branches.extend((0..500).map(|ix| Branch { name: format!("scale/branch-{ix:04}"), ..template.clone() }));
            desk.apply_snapshot(snapshot, window, cx);
        });
    });
    cx.run_until_parked();
    let git_count = || runner.commands().iter().filter(|cmd| cmd.program == "git").count();
    let before = git_count();
    frame(cx, handle, |window, cx| {
        window.click("toolbar-branch", cx);
        window.render_frame(cx);
        let rendered = (0..500).filter(|ix| window.try_find(format!("branch-option-scale/branch-{ix:04}")).is_some()).count();
        assert!(rendered > 0 && rendered < 25, "only the virtual viewport is rendered: {rendered} rows");
        window.input("0499", cx);
    });
    cx.run_until_parked();
    frame(cx, handle, |window, cx| {
        let hit = window.find("branch-option-scale/branch-0499").bounds();
        assert!(hit.size.height > px(0.) && hit.bottom() < window.viewport_size().height);
        assert!(window.try_find("branch-option-scale/branch-0498").is_none());
        window.press("cmd-a", cx);
        window.input("pag", cx);
    });
    cx.run_until_parked();
    let paging = format!("branch-option-{}", demo::PAGING);
    let focus = cx.read(|cx| desk.read(cx).toolbar_branch.as_ref().unwrap().picker.focus_handle(cx));
    emit_herdr(cx, &herdr::Terminal { status: Some("idle".into()), ..terminal });
    frame(cx, handle, |window, cx| {
        assert_eq!(desk.read(cx).snapshot.terminals[0].status.as_deref(), Some("idle"));
        assert!(window.try_find(paging.clone()).is_some(), "the filtered row survives the Herdr status update");
        assert!(window.try_find("branch-option-main").is_none());
        assert_eq!(window.find("toolbar-branch").label(), Some("Branch main"));
        assert_eq!(desk.read(cx).toolbar_branch.as_ref().unwrap().picker.focus_handle(cx), focus, "do not recreate the picker");
        assert!(focus.is_focused(window) || focus.contains_focused(window, cx), "the search keeps keyboard focus");
        assert_eq!(git_count(), before);
        window.press("enter", cx);
    });
    cx.run_until_parked();
    frame(cx, handle, |window, _| {
        assert!(window.try_find(paging).is_none());
        assert_eq!(window.find("toolbar-branch").label(), Some(format!("Branch {}", demo::PAGING).as_str()));
    });
}

#[gpui_kit::test]
fn branch_picker_refreshes_for_active_repo_checkout_changes(cx: &mut TestAppContext) {
    let (handle, desk) = open_demo(cx);
    wait_for_first_snapshot(cx, &desk);
    let key = |cx: &TestAppContext| cx.read(|cx| desk.read(cx).toolbar_branch.as_ref().unwrap().checkout.clone());
    frame(cx, handle, |_, _| {});
    let initial = key(cx);
    let update = |cx: &mut TestAppContext, id: &str, change: fn(&mut RepoEnv, &mut model::RepoData)| {
        frame(cx, handle, |window, cx| {
            desk.update(cx, |desk, cx| {
                let mut env = desk.snapshot.repo_env(id).unwrap().clone();
                let mut data = desk.snapshot.repos.iter().find(|data| data.id == id).unwrap().clone();
                change(&mut env, &mut data);
                let items = desk.snapshot.items.iter().filter(|item| item.repo == id).cloned().collect();
                desk.apply_git_changes(Snapshot { envs: vec![env], repos: vec![data], items, ..Snapshot::default() }, window, cx);
            });
        });
        frame(cx, handle, |_, _| {});
    };
    update(cx, "pay", |_, data| data.branches[0].name.push_str("-unrelated"));
    update(cx, "shop", |_, data| data.branches[0].subject.push_str(" after pull"));
    assert!(Arc::ptr_eq(&initial, &key(cx)), "non-checkout data reuses the picker data even after rebuilding the toolbar");

    update(cx, "shop", |_, data| {
        let branch = data.branches.iter().find(|branch| branch.kind == RefKind::Local).unwrap();
        data.branches.push(Branch { name: "new-checkout-option".into(), ..branch.clone() });
    });
    let added = key(cx);
    assert!(!Arc::ptr_eq(&initial, &added));
    frame(cx, handle, |window, cx| window.click("toolbar-branch", cx));
    frame(cx, handle, |window, cx| window.input("new-checkout", cx));
    cx.run_until_parked();
    frame(cx, handle, |window, cx| {
        window.find("branch-option-new-checkout-option");
        window.press("escape", cx);
    });

    update(cx, "shop", |env, _| {
        let main = env.worktrees.iter().find(|tree| tree.is_main).unwrap();
        env.worktrees.push(hj_desk_core::git::Worktree {
            path: main.path.join("occupied"),
            branch: Some("new-checkout-option".into()),
            is_main: false,
            ..main.clone()
        });
    });
    let occupied = key(cx);
    assert!(!Arc::ptr_eq(&added, &occupied));
    assert!(occupied.branches.iter().any(|(name, reason)| name == "new-checkout-option" && reason.is_some()));
    frame(cx, handle, |window, cx| window.click("toolbar-branch", cx));
    frame(cx, handle, |window, cx| window.input("new-checkout", cx));
    cx.run_until_parked();
    frame(cx, handle, |window, cx| {
        let branch = "branch-option-new-checkout-option";
        window.find(branch);
        window.press("enter", cx);
        assert!(window.try_find(branch).is_some(), "an occupied branch cannot be confirmed");
    });
}

#[gpui_kit::test]
fn toolbar_pickers_route_actions_to_the_repo_and_its_head(cx: &mut TestAppContext) {
    use gpui_kit::{Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, PlatformInput};

    let (handle, desk) = open_demo(cx);
    wait_for_first_snapshot(cx, &desk);
    let path = file(cx, &desk);
    let mut config = Config::load(&path).unwrap();
    config.desk_mut("Shop").unwrap().repos.push("pay".into());
    config.save(&path).unwrap();
    frame(cx, handle, |window, cx| desk.update(cx, |desk, cx| desk.refresh(RefreshKind::Reload, window, cx)));
    cx.run_until_parked();
    let press = |window: &mut Window, cx: &mut App, trigger: &'static str| {
        let position = window.find(trigger).bounds().center();
        // GPUI's AccessKit Click sends these events without first moving the pointer.
        window.dispatch_event(
            PlatformInput::MouseDown(MouseDownEvent {
                button: MouseButton::Left,
                position,
                modifiers: Modifiers::default(),
                click_count: 1,
                first_mouse: false,
            }),
            cx,
        );
        window
            .dispatch_event(PlatformInput::MouseUp(MouseUpEvent { button: MouseButton::Left, position, modifiers: Modifiers::default(), click_count: 1 }), cx);
    };
    let choose = |window: &mut Window, cx: &mut App, trigger, option| {
        press(window, cx, trigger);
        window.render_frame(cx);
        let mut menu = window.within("popup-menu");
        let item = menu.find_by_label(option);
        menu.click(item.path().last().unwrap().clone(), cx);
    };
    frame(cx, handle, |window, cx| {
        window.click("desk-filter", cx);
        window.input("pay", cx);
    });
    frame(cx, handle, |window, cx| {
        window.click("work-item-pay-main", cx);
        window.render_frame(cx);
        assert_eq!(window.find("work-item-pay-main").selected(), Some(true));
        assert_eq!(window.find("toolbar-repo").label(), Some("Repository pay"));
        choose(window, cx, "toolbar-repo", "shop");
    });
    frame(cx, handle, |window, cx| {
        assert_eq!(window.find("toolbar-repo").label(), Some("Repository shop"));
        assert_eq!(window.find("toolbar-repo").role(), Some(Role::Button));
        assert_eq!(window.find("toolbar-branch").label(), Some("Branch main"));
        window.click("toolbar-branch", cx);
    });
    frame(cx, handle, |window, cx| window.input("pag", cx));
    cx.run_until_parked();
    frame(cx, handle, |window, cx| {
        window.find(format!("branch-option-{}", demo::PAGING));
        assert!(window.try_find("branch-option-main").is_none());
        window.press("enter", cx);
    });
    cx.run_until_parked();
    frame(cx, handle, |window, cx| {
        assert_eq!(window.find("toolbar-branch").label(), Some(format!("Branch {}", demo::PAGING).as_str()));
        assert_eq!(window.find("toolbar-pr").label(), Some("Pull request #7 · open"));
        window.click("toolbar-pr", cx);
        let request = desk.read(cx).menus.last_request.as_ref().unwrap();
        assert!(matches!(&request.target, Target::PullRequest { repo, pr } if repo == "shop" && pr.id == 7));
        assert!(request.id.starts_with("open.url:"));
        press(window, cx, "toolbar-pull-menu");
        window.render_frame(cx);
        let menu = window.within("popup-menu");
        for label in ["Fetch all remotes", "Pull (fast-forward only)", "Pull (merge if needed)", "Pull (rebase)"] {
            menu.find_by_label(label);
        }
        assert!(menu.try_find_by_label("Push").is_none());
        window.press("escape", cx);
        window.click("toolbar-actions", cx);
        window.render_frame(cx);
        window.find("desk-palette");
    });
}

#[gpui_kit::test]
fn project_health_is_reused_until_settings_reload(cx: &mut TestAppContext) {
    let (handle, desk) = open_demo(cx);
    wait_for_first_snapshot(cx, &desk);
    let path = file(cx, &desk);
    let cached = cx.read(|cx| desk.read(cx).session.as_ref().unwrap().desk_tabs.clone());
    assert!(cached["Pay"].tooltip.contains("Repositories: pay"));
    let before = DERIVATIONS.with(Cell::get);
    frame(cx, handle, |window, cx| {
        window.press("cmd-}", cx);
        for _ in 0..3 {
            window.render_frame(cx);
            assert_eq!(window.within("desk-tabs").find_by_label("Pay").selected(), Some(true));
            assert!(Arc::ptr_eq(&cached, &desk.read(cx).session.as_ref().unwrap().desk_tabs));
        }
        assert_eq!(DERIVATIONS.with(Cell::get), before);
    });

    let mut config = Config::load(&path).unwrap();
    let pay = config.desk_mut("Pay").unwrap();
    pay.remove_tracker("jira").unwrap();
    pay.repos.clear();
    config.save(&path).unwrap();
    frame(cx, handle, |window, cx| desk.update(cx, |desk, cx| desk.refresh(RefreshKind::Reload, window, cx)));
    cx.run_until_parked();
    let after_reload = DERIVATIONS.with(Cell::get);
    assert_eq!(after_reload, before + config.desks.len());
    frame(cx, handle, |window, cx| {
        let current = &desk.read(cx).session.as_ref().unwrap().desk_tabs;
        assert!(!Arc::ptr_eq(&cached, current));
        assert_eq!(current["Pay"].tooltip.as_ref(), "Trackers: not connected\nRepositories: none\nSlack: no deploy rule");
        assert_eq!(window.within("desk-tabs").find_by_label("Pay, no tracker connected").selected(), Some(true));
        window.find("desk-Pay-health");
        window.find("desk-setup");
        assert_eq!(DERIVATIONS.with(Cell::get), after_reload);
    });
}

#[gpui_kit::test]
fn desk_filter_names_its_scope_and_shortcut(cx: &mut TestAppContext) {
    let (handle, desk) = open_demo(cx);
    wait_for_first_snapshot(cx, &desk);
    frame(cx, handle, |window, cx| {
        let field = window.find("desk-filter");
        assert_eq!(field.label(), Some(FILTER_LABEL));
        assert_eq!(field.placeholder(), Some(FILTER_PLACEHOLDER));
        cx.set_reduce_motion(true);
        window.hover("desk-filter", cx);
    });
    cx.run_until_parked();
    cx.executor().advance_clock(Duration::from_millis(800));
    cx.run_until_parked();
    frame(cx, handle, |window, cx| {
        assert_eq!(window.find("tooltip-content").label(), Some(FILTER_LABEL));
        window.press("cmd-f", cx);
        assert!(desk.read(cx).filter.read(cx).focus_handle(cx).is_focused(window));
    });
}

#[gpui_kit::test]
fn project_shortcuts_wrap_and_restore_the_shared_filter_and_selection(cx: &mut TestAppContext) {
    let (handle, desk) = open_demo(cx);
    wait_for_first_snapshot(cx, &desk);
    frame(cx, handle, |window, cx| {
        window.click("tickets-row-ABC-134", cx);
        window.click("desk-filter", cx);
        window.input("Refund", cx);
    });
    frame(cx, handle, |window, cx| {
        assert_eq!(desk.read(cx).ui.filter, "Refund");
        window.press("ctrl-tab", cx);
        assert_eq!(desk.read(cx).desk().unwrap().name, "Pay");
        assert!(desk.read(cx).ui.filter.is_empty());
        assert!(desk.read(cx).ui.selected.is_none());
        assert!(desk.read(cx).filter.read(cx).focus_handle(cx).is_focused(window));
        window.press("cmd-}", cx);
        assert_eq!(desk.read(cx).desk().unwrap().name, "Shop");
        assert_eq!(desk.read(cx).ui.filter, "Refund");
        assert_eq!(desk.read(cx).filter.read(cx).value().as_ref(), "Refund");
        assert!(desk.read(cx).ui.selected.is_some());
        window.press("cmd-{", cx);
        assert_eq!(desk.read(cx).desk().unwrap().name, "Pay");
        window.press("ctrl-shift-tab", cx);
        assert_eq!(desk.read(cx).desk().unwrap().name, "Shop");
    });
}

#[gpui_kit::test]
fn new_desk_name_groups_label_input_and_help(cx: &mut TestAppContext) {
    let (handle, desk) = open_demo(cx);
    wait_for_first_snapshot(cx, &desk);
    frame(cx, handle, |window, cx| {
        window.click("desk-add", cx);
        let label = window.find("desk-name-label").bounds();
        let input = window.find("desk-name").bounds();
        let help = window.find("desk-name-help").bounds();
        assert_eq!(input.top() - label.bottom(), px(4.));
        assert_eq!(help.top() - input.bottom(), px(4.));
        assert_eq!(label.left(), input.left());
        assert_eq!(help.left(), input.left());
    });
}

#[gpui_kit::test]
fn close_tab_confirmation_spaces_its_paragraphs(cx: &mut TestAppContext) {
    let (handle, desk) = open_demo(cx);
    wait_for_first_snapshot(cx, &desk);
    frame(cx, handle, |window, cx| {
        window.click("desk-close", cx);
        let paragraphs = (0..3usize).map(|ix| window.find(("desk-close-description", ix))).collect::<Vec<_>>();
        assert!(paragraphs[0].label().unwrap().starts_with("This removes from settings:"));
        assert!(paragraphs[1].label().unwrap().starts_with("Kept:"));
        assert!(paragraphs[2].label().unwrap().starts_with("shop is shown only in this tab."));
        for pair in paragraphs.windows(2) {
            assert_eq!(pair[1].bounds().top() - pair[0].bounds().bottom(), px(8.));
        }
    });
}

#[gpui_kit::test]
fn setup_provider_rows_have_equal_insets_and_gaps(cx: &mut TestAppContext) {
    let (handle, desk) = open_demo(cx);
    wait_for_first_snapshot(cx, &desk);
    frame(cx, handle, |window, cx| {
        window.click("desk-add", cx);
        window.input("Empty desk", cx);
        window.press("enter", cx);
    });
    cx.run_until_parked();
    frame(cx, handle, |window, _| {
        let mut last_bottom = None;
        for id in ["tracker", "repos", "slack"] {
            let row_id = format!("desk-setup-{id}");
            let row = window.find(row_id.clone()).bounds();
            let group = window.within(row_id);
            let title = group.find("desk-setup-provider").bounds();
            let description = group.find("desk-setup-description").bounds();
            let button = group.find(format!("desk-setup-{id}-connect")).bounds();
            // Insets include the one-pixel border.
            assert_eq!(title.top() - row.top(), px(13.));
            assert_eq!(title.left() - row.left(), px(13.));
            assert_eq!(row.bottom() - description.bottom(), px(13.));
            assert_eq!(row.right() - button.right(), px(13.));
            if let Some(last_bottom) = last_bottom {
                assert_eq!(row.top() - last_bottom, px(12.));
            }
            last_bottom = Some(row.bottom());
        }
    });
}

#[gpui_kit::test]
fn adding_and_closing_a_project_tab_updates_the_demo_file_and_setup_card(cx: &mut TestAppContext) {
    let (handle, desk) = open_demo(cx);
    wait_for_first_snapshot(cx, &desk);
    let path = file(cx, &desk);
    frame(cx, handle, |window, cx| {
        window.click("desk-add", cx);
        assert_eq!(window.find_by_label("Desk name").value(), Some(""));
        window.click("desk-add-confirm", cx);
        assert_eq!(window.find("desk-problem").label(), Some("Enter a desk name"));
        window.input("Shop", cx);
        window.click("desk-add-confirm", cx);
        assert_eq!(window.find("desk-problem").label(), Some("A tab named Shop already exists"));
        window.press("cmd-a", cx);
        window.input("A/B", cx);
        window.click("desk-add-confirm", cx);
        assert_eq!(window.find("desk-problem").label(), Some("Use 1–40 letters, digits, spaces, -, . or _"));
        assert_eq!(desks(&path), ["Shop", "Pay"]);
        window.press("cmd-a", cx);
        window.input("XYZ", cx);
        window.press("enter", cx);
    });
    cx.run_until_parked();
    frame(cx, handle, |window, cx| {
        assert!(!window.has_active_dialog(cx));
        assert_eq!(window.within("desk-tabs").find_by_label("XYZ, no tracker connected").selected(), Some(true));
        window.find("desk-XYZ-health");
        for id in ["desk-setup", "desk-setup-tracker", "desk-setup-repos", "desk-setup-slack"] {
            window.find(id);
        }
        let repositories = window.find("desk-setup-repos").bounds();
        let description = window.within("desk-setup-repos").find("desk-setup-description").bounds();
        assert!(description.bottom() <= repositories.bottom() - px(8.), "the complete description needs bottom padding inside the card");
        assert!(window.try_find("desk-panes").is_none());
        let config = Config::load(&path).unwrap();
        assert_eq!(config.desks.last().unwrap(), &Desk { name: "XYZ".into(), ..Desk::default() });
        window.click("desk-close", cx);
        assert_eq!(window.find("desk-close-cancel").focused(), Some(true));
        window.press("escape", cx);
        assert_eq!(desks(&path), ["Shop", "Pay", "XYZ"]);
    });
    frame(cx, handle, |window, cx| {
        window.click("desk-close", cx);
        window.click("desk-close-confirm", cx);
    });
    cx.run_until_parked();
    frame(cx, handle, |window, cx| {
        assert_eq!(window.within("desk-tabs").find_by_label("Pay").selected(), Some(true));
        assert!(window.try_find("desk-XYZ-health").is_none());
        window.click("desk-refresh", cx);
    });
    cx.run_until_parked();
    frame(cx, handle, |window, _| {
        assert_eq!(desks(&path), ["Shop", "Pay"]);
        window.within("tickets-views").find_by_label("Payments");
    });
}

#[gpui_kit::test]
fn project_save_does_not_overwrite_an_unseen_file_edit(cx: &mut TestAppContext) {
    let (handle, desk) = open_demo(cx);
    wait_for_first_snapshot(cx, &desk);
    let path = file(cx, &desk);
    frame(cx, handle, |window, cx| window.click("desk-add", cx));
    let mut external = Config::load(&path).unwrap();
    external.commit.template = "external edit".into();
    external.save(&path).unwrap();
    frame(cx, handle, |window, cx| {
        window.input("XYZ", cx);
        window.click("desk-add-confirm", cx);
    });
    cx.run_until_parked();
    frame(cx, handle, |window, cx| {
        assert!(window.has_active_dialog(cx));
        assert_eq!(window.find("desk-problem").label(), Some("Could not save: the settings file changed on disk. Reopen and try again."));
        assert_eq!(Config::load(&path).unwrap(), external);
        assert_eq!(desk.read(cx).desk().unwrap().name, "Shop");
    });
}

#[gpui_kit::test]
fn reorder_persists_and_closing_tabs_preserves_repository_membership(cx: &mut TestAppContext) {
    let (handle, desk) = open_demo(cx);
    wait_for_first_snapshot(cx, &desk);
    let path = file(cx, &desk);
    frame(cx, handle, |window, cx| {
        let mut tabs = window.within("desk-tabs");
        let pay = tabs.find_by_label("Pay");
        tabs.right_click(pay.path().last().unwrap().clone(), cx);
    });
    frame(cx, handle, |window, cx| {
        let mut popup = window.within("popup-menu");
        assert_eq!(popup.find_by_label("Move right").disabled(), Some(true));
        let left = popup.find_by_label("Move left");
        popup.click(left.path().last().unwrap().clone(), cx);
    });
    cx.run_until_parked();
    frame(cx, handle, |window, cx| {
        assert_eq!(desks(&path), ["Pay", "Shop"]);
        let tabs = window.within("desk-tabs");
        let pay = tabs.find_by_label("Pay");
        let abc = crate::tests::find_desk_tab(&tabs, "Shop");
        assert!(pay.bounds().left() < abc.bounds().left());
        assert_eq!(abc.selected(), Some(true));
        window.click("desk-close", cx);
        assert_eq!(
            window.find(("desk-close-description", 0usize)).label(),
            Some("This removes from settings: the tracker connection, 2 views, the automation steps and 1 deploy rule of Shop.")
        );
        assert_eq!(
            window.find(("desk-close-description", 2usize)).label(),
            Some("shop is shown only in this tab. It stays in Settings › Repositories and is hidden until you add it to another tab.")
        );
        window.click("desk-close-confirm", cx);
    });
    cx.run_until_parked();
    frame(cx, handle, |window, cx| {
        assert_eq!(desks(&path), ["Pay"]);
        let config = Config::load(&path).unwrap();
        assert_eq!(config.repo("shop").unwrap().projects, ["ABC"]);
        window.click("desk-close", cx);
        window.click("desk-close-confirm", cx);
    });
    cx.run_until_parked();
    frame(cx, handle, |window, _| {
        assert!(desks(&path).is_empty());
        window.find("desk-no-desks");
        window.find("desk-add-first");
        assert!(window.try_find("desk-panes").is_none());
        let bar = window.within("title-bar");
        bar.find("desk-add");
        bar.find("titlebar-bell");
        bar.find("desk-settings");
        assert_eq!(bar.find("titlebar-profile").disabled(), Some(true));
        assert!(bar.try_find("titlebar-desk-list").is_none());
        assert!(bar.try_find("desk-tabs").is_none());
    });
}
