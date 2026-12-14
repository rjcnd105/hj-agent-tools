use crate::desk::{self, HjDesk};
use gpui_kit::test::{ScopedWindow, TestEventExt as _, TestWindowExt as _};
use gpui_kit::{AnyWindowHandle, AppContext as _, Bounds, Entity, TestAppContext, WindowBounds, point, px, size};

pub(crate) fn find_desk_tab(tabs: &gpui_kit::test::ScopedWindow<'_>, name: &str) -> gpui_kit::test::ElementSnapshot {
    let prefix = format!("{name}, ");
    tabs.find_all_by_role(gpui_kit::Role::Tab)
        .into_iter()
        .find(|tab| tab.label().is_some_and(|label| label == name || label.starts_with(&prefix)))
        .unwrap_or_else(|| panic!("no Desk tab named {name}"))
}

pub(crate) fn open_submenu<'a>(window: &'a mut gpui_kit::Window, label: &str, cx: &mut gpui_kit::App) -> ScopedWindow<'a> {
    let trigger = window.within("popup-menu").find_by_label(label);
    window.pointer_move(trigger.bounds().center(), None, cx);
    window.within("submenu")
}

pub(crate) fn open_demo(cx: &mut TestAppContext) -> (AnyWindowHandle, Entity<HjDesk>) {
    open_demo_at_height(cx, 900.)
}

/// Keep distant Work refs in one viewport for tests that drag between them.
pub(crate) fn open_demo_with_refs_visible(cx: &mut TestAppContext) -> (AnyWindowHandle, Entity<HjDesk>) {
    open_demo_at_height(cx, 2600.)
}

pub(crate) fn open_demo_at_height(cx: &mut TestAppContext, height: f32) -> (AnyWindowHandle, Entity<HjDesk>) {
    let open = cx.update(|cx| {
        gpui_kit::init(cx);
        desk::init(cx);
        let mut options = desk::window_options(cx);
        options.window_bounds = Some(WindowBounds::Windowed(Bounds::new(point(px(0.), px(0.)), size(px(1440.), px(height)))));
        gpui_kit::open_window(options, cx, |window, cx| cx.new(|cx| HjDesk::new(true, window, cx)))
    });
    cx.foreground_executor().block_test(open).expect("open the demo test window")
}

pub(crate) fn wait_for_first_snapshot(cx: &mut TestAppContext, desk: &Entity<HjDesk>) {
    cx.run_until_parked();
    cx.read(|cx| desk.read(cx).assert_first_snapshot());
}

/// The element that answers each `ui:<name>` in `docs/parity/map.tsv`. The
/// core parity test checks that these names are the only ones the map uses.
const UI: [(&str, &str); 7] = [
    ("activity-log", "desk-activity"),
    ("commit-summary-counter", "detail-commit-counter"),
    ("filter", "desk-filter"),
    ("hidden-refs", "work-hidden-shop"),
    ("refresh", "desk-refresh"),
    ("refs-list", "work-list"),
    ("ticket-column", "tickets-pane"),
];

/// Walks the demo window the way a user would until every `ui:` answer in the
/// GitKraken map is on screen: hide a branch, select a worktree, open the log.
#[gpui_kit::test]
fn every_ui_answer_in_the_parity_map_is_in_the_window(cx: &mut TestAppContext) {
    let named: std::collections::BTreeSet<&str> =
        include_str!("../../docs/parity/map.tsv").lines().filter_map(|line| line.split('\t').nth(2)?.strip_prefix("ui:")).collect();
    assert_eq!(named, UI.iter().map(|(name, _)| *name).collect(), "the map and the UI table name different features");

    let (handle, desk) = open_demo_with_refs_visible(cx);
    wait_for_first_snapshot(cx, &desk);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.right_click("work-local-shop-dev", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let mut popup = open_submenu(window, "Graph", cx);
        let hide = popup.find_by_label("Hide in graph");
        popup.click(hide.path().last().unwrap().clone(), cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.click(format!("work-item-shop-{}", crate::demo::MAIL), cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.press("cmd-l", cx);
        window.render_frame(cx);
        let missing: Vec<_> = UI.iter().filter(|(_, id)| window.try_find(*id).is_none()).collect();
        assert!(missing.is_empty(), "not in the window: {missing:?}");
    })
    .unwrap();
}
