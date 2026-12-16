//! Headless semantic traversal of the demo. Element paths let GPUI resolve
//! interactions without a hardcoded position; macOS IDs are tested in e2e.

use super::*;
use crate::tests::{find_desk_tab, open_demo, wait_for_first_snapshot};
use gpui_kit::{
    AnyWindowHandle, ElementId, TestAppContext,
    test::{ElementSnapshot, TestQueryExt as _, TestWindowExt as _},
};

fn frame(cx: &mut TestAppContext, handle: AnyWindowHandle, f: impl FnOnce(&mut Window, &mut App)) {
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        f(window, cx);
    })
    .unwrap();
    cx.run_until_parked();
}

fn semantic(window: &Window, id: &'static str, role: Role) -> ElementSnapshot {
    let key = ElementId::from(id);
    let found: Vec<_> = window.elements().into_iter().filter(|node| node.path().last() == Some(&key)).collect();
    assert_eq!(found.len(), 1, "expected one {id}: {found:?}");
    // The path inventory includes component frames; a direct lookup follows
    // the frame's semantic owner (e.g. the text state inside an Input).
    let node = window.find(key);
    assert_eq!(node.role(), Some(role), "{id}");
    assert!(node.label().is_some_and(|label| !label.trim().is_empty()), "unnamed {id}: {node:?}");
    node
}

#[gpui_kit::test]
fn core_landmarks_and_commands_are_uniquely_named(cx: &mut TestAppContext) {
    let (handle, desk) = open_demo(cx);
    wait_for_first_snapshot(cx, &desk);
    frame(cx, handle, |window, _| {
        assert!(window.try_find("detail-pane").is_none(), "startup exposes no empty Detail landmark");
        for id in ["desk-titlebar", "desk-toolbar-row", "tickets-pane", "work-pane", "pull-requests-pane", "graph-pane", "summary-pane", "desk-status"] {
            semantic(window, id, Role::Group);
        }
        for id in [
            "titlebar-bell",
            "desk-settings",
            "titlebar-profile",
            "titlebar-summary",
            "summary-refresh",
            "summary-rules",
            "toolbar-repo",
            "toolbar-fetch",
            "toolbar-pull",
            "toolbar-pull-menu",
            "toolbar-push",
            "toolbar-actions",
            "desk-refresh",
            "graph-show-history",
            "graph-show-refs",
            "graph-show-changes",
            "desk-needs-you",
            "menu-activity-toggle",
        ] {
            semantic(window, id, Role::Button);
        }
        semantic(window, "desk-filter", Role::TextInput);
        assert_eq!(semantic(window, "work-filter", Role::TextInput).label(), Some("Filter Work branches"));
    });
    frame(cx, handle, |window, cx| window.click("tickets-row-ABC-135", cx));
    frame(cx, handle, |window, cx| {
        semantic(window, "detail-pane", Role::Group);
        assert_eq!(semantic(window, "detail-close", Role::Button).label(), Some("Close detail"));
        window.click("detail-close", cx);
    });
    frame(cx, handle, |window, _| assert!(window.try_find("detail-pane").is_none()));
}

fn tab_to(window: &mut Window, cx: &mut App, key: &str, id: &'static str) {
    for _ in 0..100 {
        if window.find(id).focused() == Some(true) {
            return;
        }
        window.press(key, cx);
    }
    panic!("could not reach {id} using {key}");
}

#[gpui_kit::test]
fn activity_rows_and_more_are_keyboard_accessible_without_elapsed_labels(cx: &mut TestAppContext) {
    let (handle, desk) = open_demo(cx);
    wait_for_first_snapshot(cx, &desk);
    frame(cx, handle, |_, cx| {
        desk.update(cx, |desk, cx| {
            desk.seed_activity_rows(cx.background_executor().now());
            cx.notify();
        });
    });
    frame(cx, handle, |window, cx| {
        assert_eq!(semantic(window, "footer-more-activity", Role::Button).label(), Some("+4"));
        tab_to(window, cx, "shift-tab", "footer-more-activity");
        window.press("enter", cx);
    });
    frame(cx, handle, |window, cx| {
        for (id, name) in [("activity-running-7", "Commit · shop"), ("activity-running-3", "Review · shop"), ("activity-queued-0", "Push · shop")] {
            assert_eq!(semantic(window, id, Role::Button).label(), Some(name));
        }
        tab_to(window, cx, "shift-tab", "activity-queued-0");
        window.press("space", cx);
        window.find("menu-activity-log");
        tab_to(window, cx, "shift-tab", "activity-running-3");
        window.press("enter", cx);
    });
    frame(cx, handle, |window, cx| {
        semantic(window, "menu-reviews-log", Role::Group);
        window.press("cmd-l", cx);
    });
    frame(cx, handle, |window, _| assert!(window.try_find("desk-activity").is_none()));
}

#[gpui_kit::test]
fn stop_buttons_are_separate_keyboard_targets(cx: &mut TestAppContext) {
    use crate::model::git_logs::{GitStatus, RunScope};
    use hj_desk_core::run::{CancelToken, Cmd};

    let (handle, desk) = open_demo(cx);
    wait_for_first_snapshot(cx, &desk);
    desk.update(cx, |desk, cx| {
        desk.seed_activity_rows(cx.background_executor().now());
        desk.show_activity(cx);
    });
    let logs = cx.read(|cx| desk.read(cx).session.as_ref().unwrap().backend.git.logs.clone());
    for (id, key) in [("activity-stop-7", "space"), ("footer-stop-activity", "enter")] {
        let stop = CancelToken::default();
        let scope = RunScope { desks: vec![crate::demo::SHOP.into()], repo: "shop".into(), cwd: ".".into(), action: Some(7) };
        let run = logs.begin_action(scope, &Cmd::new("git").arg("commit"), stop.clone());
        frame(cx, handle, |window, cx| {
            assert_eq!(semantic(window, id, Role::Button).label(), Some("Stop"));
            tab_to(window, cx, "shift-tab", id);
            assert!(!stop.is_cancelled());
            window.press(key, cx);
            assert!(stop.is_cancelled());
        });
        logs.finish(run, GitStatus::Cancelled);
    }
}

#[gpui_kit::test]
fn activity_rows_tab_both_ways_across_the_virtual_viewport(cx: &mut TestAppContext) {
    let (handle, desk) = open_demo(cx);
    wait_for_first_snapshot(cx, &desk);
    frame(cx, handle, |window, cx| {
        // GPUI dispatches focus changes only to the active window.
        window.activate_window();
        desk.update(cx, |desk, cx| {
            desk.seed_activity_rows(cx.background_executor().now());
            for ix in 0..12 {
                desk.enqueue_local_task(
                    menus::LocalAction::new(Target::Repo { repo: "shop".into() }, model::Lane::Repo("shop".into()), "test.local", format!("Waiting {ix}")),
                    |_, _| Ok(|| Ok(())),
                    |_, _, _, _| {},
                    window,
                    cx,
                );
            }
            desk.show_activity(cx);
        });
    });
    frame(cx, handle, |window, cx| {
        assert!(window.try_find("activity-queued-14").is_none());
        tab_to(window, cx, "tab", "activity-queued-0");
    });
    for (key, ix) in (1..=14).map(|ix| ("tab", ix)).chain((0..14).rev().map(|ix| ("shift-tab", ix))) {
        frame(cx, handle, |window, cx| {
            window.press(key, cx);
            window.render_frame(cx);
            let id = format!("activity-queued-{ix}");
            assert!(window.try_find(id.clone()).is_some_and(|row| row.focused() == Some(true) && row.visible()), "{key} to {id}");
        });
    }
    frame(cx, handle, |window, cx| {
        window.press("shift-tab", cx);
        assert_eq!(window.find("activity-running-3").focused(), Some(true));
    });
}

#[gpui_kit::test]
fn summary_rules_exposes_sources_events_and_save(cx: &mut TestAppContext) {
    let (handle, desk) = open_demo(cx);
    wait_for_first_snapshot(cx, &desk);
    frame(cx, handle, |window, cx| window.click("summary-rules", cx));
    frame(cx, handle, |window, _| {
        assert_eq!(semantic(window, "summary-rules-dialog", Role::Group).label(), Some("Summary collection rules"));
        assert_eq!(semantic(window, "summary-rule-watched", Role::CheckBox).checked(), Some(true));
        assert_eq!(semantic(window, "summary-rule-ticket-status", Role::CheckBox).checked(), Some(true));
        semantic(window, "summary-rule-extra-jql", Role::TextInput);
        semantic(window, "summary-rules-save", Role::Button);
        semantic(window, "summary-rules-cancel", Role::Button);
    });
}

#[gpui_kit::test]
fn an_agent_can_traverse_panes_and_overlays_by_name(cx: &mut TestAppContext) {
    let (handle, desk) = open_demo(cx);
    wait_for_first_snapshot(cx, &desk);
    for desk in ["Pay", "Shop"] {
        frame(cx, handle, |window, cx| {
            let mut tabs = window.within("desk-tabs");
            let tab = find_desk_tab(&tabs, desk);
            tabs.click(tab.path().last().unwrap().clone(), cx);
        });
        frame(cx, handle, |window, _| {
            assert_eq!(find_desk_tab(&window.within("desk-tabs"), desk).selected(), Some(true));
        });
    }
    for view in ["Sprint", "Mine"] {
        frame(cx, handle, |window, cx| {
            let mut views = window.within("tickets-views");
            let tab = views.find_by_label(view);
            assert_eq!(tab.role(), Some(Role::Tab));
            views.click(tab.path().last().unwrap().clone(), cx);
        });
        frame(cx, handle, |window, _| {
            assert_eq!(window.within("tickets-views").find_by_label(view).selected(), Some(true));
        });
    }
    frame(cx, handle, |window, cx| {
        window.click("desk-filter", cx);
        window.input("not-in-the-demo", cx);
    });
    frame(cx, handle, |window, cx| {
        assert_eq!(window.find("desk-filter").value(), Some("not-in-the-demo"));
        window.press("escape", cx);
    });
    frame(cx, handle, |window, _| assert_eq!(window.find("desk-filter").value(), Some("")));
    frame(cx, handle, |window, cx| window.click("tickets-view-add", cx));
    frame(cx, handle, |window, cx| {
        let mut menu = window.within("popup-menu");
        let entry = menu.find_by_label("Write a query…");
        assert_eq!(entry.role(), Some(Role::MenuItem));
        menu.click(entry.path().last().unwrap().clone(), cx);
    });
    frame(cx, handle, |window, cx| {
        semantic(window, "view-form", Role::Group);
        semantic(window, "view-field-name", Role::TextInput);
        semantic(window, "view-form-test", Role::Button);
        window.click("view-form-cancel", cx);
    });
    for (control, surface, role) in [
        ("graph-show-refs", "graph-refs-scroll", Role::List),
        ("graph-show-changes", "changes-pane", Role::Group),
        ("graph-show-history", "graph-scroll", Role::List),
        ("titlebar-bell", "inbox", Role::Group),
        ("toolbar-actions", "desk-palette", Role::Group),
        ("desk-settings", "settings-pane", Role::ScrollView),
    ] {
        frame(cx, handle, |window, cx| window.click(control, cx));
        frame(cx, handle, |window, cx| {
            semantic(window, surface, role);
            if matches!(surface, "inbox" | "desk-palette" | "settings-pane") {
                window.press("escape", cx);
            }
        });
    }
    frame(cx, handle, |window, cx| window.click("titlebar-summary", cx));
    frame(cx, handle, |window, cx| {
        assert!(window.try_find("summary-pane").is_none());
        window.click("titlebar-summary", cx);
    });
    frame(cx, handle, |window, cx| {
        semantic(window, "summary-pane", Role::Group);
        window.click("menu-activity-toggle", cx);
    });
    frame(cx, handle, |window, cx| {
        let mut tabs = window.within("log-tabs");
        let reviews = tabs.find_by_label("Reviews");
        assert_eq!(reviews.role(), Some(Role::Tab));
        tabs.click(reviews.path().last().unwrap().clone(), cx);
    });
    frame(cx, handle, |window, _| {
        assert_eq!(window.within("log-tabs").find_by_label("Reviews").selected(), Some(true));
        semantic(window, "menu-reviews-log", Role::Group);
    });
}

#[gpui_kit::test]
fn comment_herdr_form_exposes_named_controls_without_submitting(cx: &mut TestAppContext) {
    let (handle, desk) = open_demo(cx);
    wait_for_first_snapshot(cx, &desk);
    frame(cx, handle, |window, cx| {
        desk.update(cx, |desk, cx| {
            desk.show_ticket_detail(TicketKey::parse(hj_desk_core::fixture::DOCUMENT_KEY).unwrap(), None, window, cx);
            desk.reveal_detail_comment("document-2".into());
        });
    });
    frame(cx, handle, |window, cx| {
        semantic(window, "detail-comment-herdr-document-2", Role::Button);
        window.click("detail-comment-herdr-document-2", cx);
    });
    frame(cx, handle, |window, cx| {
        semantic(window, "comment-herdr-dialog", Role::Group);
        semantic(window, "comment-herdr-target", Role::Button);
        let request = window.within("comment-herdr-request").find_by_label("Optional instruction");
        assert_eq!(request.role(), Some(Role::MultilineTextInput));
        semantic(window, "comment-herdr-submit", Role::Button);
        window.click("comment-herdr-cancel", cx);
    });
    frame(cx, handle, |window, _| assert!(window.try_find("comment-herdr-dialog").is_none()));
}

#[gpui_kit::test]
fn start_form_exposes_named_controls_without_submitting(cx: &mut TestAppContext) {
    let (handle, _) = tickets::open_work_start_fixture(cx);
    frame(cx, handle, |window, cx| window.click("tickets-row-ABC-1", cx));
    frame(cx, handle, |window, cx| {
        assert_eq!(semantic(window, "tickets-row-ABC-1", Role::ListItem).selected(), Some(true));
        semantic(window, "tickets-bulk", Role::Group);
        semantic(window, "tickets-bulk-count", Role::Label);
        semantic(window, "tickets-bulk-actions", Role::Button);
        semantic(window, "tickets-bulk-start-agent", Role::Button);
        semantic(window, "detail-start-work", Role::Button);
        window.click("detail-start-work", cx);
    });
    frame(cx, handle, |window, cx| {
        semantic(window, "menu-form", Role::Group);
        semantic(window, "menu-field-team", Role::Button);
        semantic(window, "menu-form-submit", Role::Button);
        semantic(window, "menu-form-cancel", Role::Button);
        window.click("menu-form-cancel", cx);
    });
    frame(cx, handle, |window, cx| {
        assert!(window.try_find("menu-form").is_none());
        window.click("tickets-bulk-start-agent", cx);
    });
    frame(cx, handle, |window, cx| {
        for id in ["start-auto-dialog", "start-auto-mode", "start-auto-sizing", "start-auto-branches"] {
            semantic(window, id, Role::Group);
        }
        for id in [
            "start-auto-mode-combined",
            "start-auto-mode-current",
            "start-auto-mode-parallel",
            "start-auto-repo",
            "start-auto-sizing-auto",
            "start-auto-team",
            "start-auto-submit",
            "start-auto-cancel",
        ] {
            semantic(window, id, Role::Button);
        }
        semantic(window, "start-auto-recommendation", Role::Label);
        assert_eq!(window.within("start-auto-prompt").find_by_label("Prompt").role(), Some(Role::MultilineTextInput));
        window.click("start-auto-cancel", cx);
    });
    frame(cx, handle, |window, _| assert!(window.try_find("start-auto-dialog").is_none()));
}
