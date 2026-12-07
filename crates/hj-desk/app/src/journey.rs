use crate::demo::{PAY, SHOP};
use crate::tests::{open_demo, wait_for_first_snapshot};
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AnyWindowHandle, App, AppContext as _, TestAppContext, Window};
use hj_desk_core::git;
use hj_desk_core::run::System;
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};

const KEYS: [&str; 2] = ["ABC-134", "ABC-135"];
const START: &str = "Start one branch for 2 tickets in shop…";

fn frame<R>(cx: &mut TestAppContext, handle: AnyWindowHandle, f: impl FnOnce(&mut Window, &mut App) -> R) -> R {
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        f(window, cx)
    })
    .unwrap()
}

fn click_menu(window: &mut Window, cx: &mut App, label: &str) {
    let mut menu = window.within("popup-menu");
    let item = menu.find_by_label(label).path().last().unwrap().clone();
    menu.click(item, cx);
}

fn demo_sandbox(cx: &mut TestAppContext, handle: AnyWindowHandle) -> PathBuf {
    frame(cx, handle, |window, cx| window.click("desk-settings", cx));
    let sandbox = frame(cx, handle, |window, cx| {
        window.click("settings-copy-path", cx);
        let config = cx.read_from_clipboard().and_then(|item| item.text()).expect("Settings copies the demo config path");
        window.click("settings-close", cx);
        Path::new(&config).parent().unwrap().to_path_buf()
    });
    cx.run_until_parked();
    sandbox
}

#[gpui_kit::test]
fn journey_from_two_tickets_to_one_branch(cx: &mut TestAppContext) {
    let (handle, desk) = crate::tests::open_demo_with_refs_visible(cx);
    wait_for_first_snapshot(cx, &desk);
    let sandbox = demo_sandbox(cx, handle);
    let shop = sandbox.join("shop");
    frame(cx, handle, |window, cx| {
        assert_eq!(crate::tests::find_desk_tab(&window.within("desk-tabs"), SHOP).selected(), Some(true));
        window.click(format!("tickets-row-{}", KEYS[0]), cx);
        window.click_with_modifiers(format!("tickets-row-{}", KEYS[1]), gpui_kit::Modifiers { platform: true, ..Default::default() }, cx);
        for key in KEYS {
            assert_eq!(window.find(format!("tickets-row-{key}")).selected(), Some(true));
        }
        assert_eq!(window.find("tickets-bulk-count").label(), Some("2 selected"));
        window.click("tickets-bulk-actions", cx);
        click_menu(window, cx, START);
    });
    cx.run_until_parked();
    let branch = frame(cx, handle, |window, cx| {
        let branch = window.try_find("menu-field-branch").expect("the bulk menu opens a branch form").value().unwrap().to_owned();
        assert!(KEYS.iter().all(|key| branch.contains(key)), "branch did not carry both keys: {branch}");
        assert_eq!(window.find("menu-field-status").checked(), Some(true));
        // Leave worktree creation for the Work Item's context menu.
        assert_eq!(window.find("menu-field-worktree").checked(), Some(true));
        window.click("menu-field-worktree", cx);
        assert_eq!(window.find("menu-field-worktree").checked(), Some(false));
        window.click("menu-form-submit", cx);
        branch
    });
    cx.run_until_parked();

    let work_id = format!("work-item-shop-{branch}");
    frame(cx, handle, |window, _| {
        for key in KEYS {
            {
                let row = window.within(work_id.clone());
                assert!(row.find("work-item-name").label().unwrap().contains(key));
                assert!(row.try_find(format!("work-key-{key}")).is_none());
            }
            let ticket = window.find(format!("tickets-row-{key}"));
            assert!(ticket.label().unwrap().ends_with(", 진행 중"), "{key} did not move to 진행 중: {ticket:?}");
        }
    });
    let refs = git::branches(&System, &shop).unwrap();
    let matching: Vec<_> = refs.iter().filter(|r| r.kind == git::RefKind::Local && KEYS.iter().any(|key| r.name.contains(key))).collect();
    assert_eq!(matching.iter().map(|r| r.name.as_str()).collect::<Vec<_>>(), [branch.as_str()]);
    let audit = fs::read_to_string(sandbox.join("audit.jsonl")).unwrap();
    let result = audit
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .find(|entry| entry["kind"] == "action" && entry["what"] == START)
        .expect("the demo audit records bulk branch creation");
    let result = result["result"].as_str().unwrap();
    assert!(!result.contains("Failed:"), "{result}");
    for key in KEYS {
        assert!(result.contains(&format!("move {key} to 진행 중")), "{result}");
    }

    // The form leaves the new branch checked out in the main checkout.
    // Switch the checkout back to main before creating a separate worktree.
    frame(cx, handle, |window, cx| {
        let wt = window.within(work_id.clone()).find("work-wt-indicator");
        assert_eq!(wt.label(), Some("Main worktree"));
        window.right_click("work-local-shop-main", cx);
    });
    cx.run_until_parked();
    frame(cx, handle, |window, cx| {
        assert!(window.try_find("popup-menu").is_some(), "right-clicking local main opens its menu");
        click_menu(window, cx, "Checkout main");
    });
    cx.run_until_parked();
    let trees = git::worktrees(&System, &shop).unwrap();
    assert!(trees.iter().any(|tree| tree.is_main && tree.branch.as_deref() == Some("main")));
    assert!(!trees.iter().any(|tree| tree.branch.as_deref() == Some(branch.as_str())));
    frame(cx, handle, |window, cx| {
        assert!(window.within(work_id.clone()).try_find("work-wt-indicator").is_none());
        window.right_click(work_id.clone(), cx);
    });
    cx.run_until_parked();
    frame(cx, handle, |window, cx| click_menu(window, cx, "Create worktree"));
    cx.run_until_parked();
    frame(cx, handle, |window, _| {
        let row = window.within(work_id.clone());
        assert_eq!(row.find("work-wt-indicator").label(), Some("Worktree"));
    });
    let trees = git::worktrees(&System, &shop).unwrap();
    let tree = trees.iter().find(|tree| tree.branch.as_deref() == Some(branch.as_str())).expect("the context menu creates a worktree for the branch");
    assert!(!tree.is_main && tree.path.starts_with(sandbox.join("shop.worktrees")) && tree.path.is_dir());
}

fn switch_desk(cx: &mut TestAppContext, handle: AnyWindowHandle, name: &str) {
    frame(cx, handle, |window, cx| {
        let mut tabs = window.within("desk-tabs");
        let id = crate::tests::find_desk_tab(&tabs, name).path().last().unwrap().clone();
        tabs.click(id, cx);
    });
    cx.run_until_parked();
    frame(cx, handle, |window, _| assert_eq!(crate::tests::find_desk_tab(&window.within("desk-tabs"), name).selected(), Some(true)));
}

#[gpui_kit::test]
fn journey_restores_detail_for_each_desk(cx: &mut TestAppContext) {
    let (handle, desk) = open_demo(cx);
    wait_for_first_snapshot(cx, &desk);
    frame(cx, handle, |window, cx| {
        assert_eq!(crate::tests::find_desk_tab(&window.within("desk-tabs"), SHOP).selected(), Some(true));
        window.click("tickets-row-ABC-136", cx);
    });
    cx.run_until_parked();
    frame(cx, handle, |window, _| assert_eq!(window.find("detail-title").label(), Some("ABC-136")));

    switch_desk(cx, handle, PAY);
    frame(cx, handle, |window, cx| {
        assert!(window.try_find("detail-pane").is_none(), "a Desk without a remembered selection does not open Detail");
        assert!(window.find("graph-pane").visible());
        window.click("tickets-row-PAY-22", cx);
    });
    cx.run_until_parked();
    frame(cx, handle, |window, _| assert_eq!(window.find("detail-title").label(), Some("PAY-22")));

    switch_desk(cx, handle, SHOP);
    frame(cx, handle, |window, _| {
        assert_eq!(window.find("detail-title").label(), Some("ABC-136"));
        assert_eq!(window.within("detail-comment-1").find("detail-comment-body").label(), Some("Seen again on the 2.14 build."));
    });
    switch_desk(cx, handle, PAY);
    frame(cx, handle, |window, _| assert_eq!(window.find("detail-title").label(), Some("PAY-22")));
}
