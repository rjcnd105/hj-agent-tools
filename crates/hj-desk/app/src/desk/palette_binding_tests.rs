use super::*;
use crate::tests::{open_demo, wait_for_first_snapshot};
use gpui_kit::{TestAppContext, test::TestWindowExt as _};

#[gpui_kit::test]
fn copy_branch_name_shortcut_invokes_the_registry_action(cx: &mut TestAppContext) {
    let (handle, desk) = open_demo(cx);
    wait_for_first_snapshot(cx, &desk);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.click(SharedString::from(format!("work-item-shop-{}", demo::PAGING)), cx);
        window.press("cmd->", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.read(|cx| {
        let request = desk.read(cx).menus.last_request.as_ref().unwrap();
        assert_eq!(request.id, "copy.name");
        assert!(matches!(&request.target, Target::Branch { repo, name, .. } if repo == "shop" && name == demo::PAGING));
    });
}

#[gpui_kit::test]
fn copy_branch_name_shortcut_gives_a_hint_for_a_ticket(cx: &mut TestAppContext) {
    let (handle, desk) = open_demo(cx);
    wait_for_first_snapshot(cx, &desk);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.click("tickets-row-ABC-134", cx);
        window.press("cmd->", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(desk.read(cx).menus.last_request.is_none());
        assert_eq!(window.find("desk-status-message").label(), Some("Select a branch to copy its name"));
    })
    .unwrap();
}

#[gpui_kit::test]
fn palette_shortcut_does_not_open_a_second_dialog_over_settings(cx: &mut TestAppContext) {
    let (handle, desk) = open_demo(cx);
    wait_for_first_snapshot(cx, &desk);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.click("desk-settings", cx);
        window.press("cmd-k", cx);
        desk.update(cx, |desk, cx| desk.open_palette(window, cx));
        window.render_frame(cx);
        window.find("settings-commit-template");
        assert!(window.try_find("desk-palette").is_none());
        window.click("settings-close", cx);
        assert!(!window.has_active_dialog(cx));
    })
    .unwrap();
}
