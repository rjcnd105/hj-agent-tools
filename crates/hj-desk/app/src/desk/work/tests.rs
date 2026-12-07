use super::*;
use crate::demo::{MAIL, PAGING, PAY, SHOP};
use crate::model::SectionKind;
use gpui_kit::{TestAppContext, test::TestWindowExt as _};
use hj_desk_core::git::RefKind;
use hj_desk_core::{
    config::{Config, Desk},
    forge::MergeStrategy,
};
use std::{cell::Cell, time::Duration};

thread_local! {
    pub(super) static SOLO_REF_PASSES: Cell<usize> = const { Cell::new(0) };
}

fn work_frame<R>(cx: &mut TestAppContext, handle: gpui_kit::AnyWindowHandle, f: impl FnOnce(&mut Window, &mut App) -> R) -> R {
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        f(window, cx)
    })
    .unwrap()
}

#[gpui_kit::test]
fn work_branch_filter_composes_without_filtering_tickets_or_pull_requests(cx: &mut TestAppContext) {
    let (handle, desk) = crate::tests::open_demo(cx);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    let mail = SharedString::from(format!("work-item-shop-{MAIL}"));
    let paging = SharedString::from(format!("work-item-shop-{PAGING}"));
    work_frame(cx, handle, |window, cx| {
        assert_eq!(window.find("work-header").bounds().size.height, px(32.));
        assert_eq!(window.find("work-filter").bounds().size.height, px(20.));
        window.find(mail.clone());
        window.find("tickets-row-ABC-134");
        window.find("pr-shop-7");
        window.click("work-filter", cx);
        window.input("ABC-140 PAGING", cx);
    });
    work_frame(cx, handle, |window, cx| {
        window.find(paging.clone());
        assert!(window.try_find(mail.clone()).is_none());
        window.find("tickets-row-ABC-134");
        window.find("pr-shop-7");
        assert_eq!(window.find("desk-filter").value(), Some(""));

        window.click("desk-filter", cx);
        window.input("ABC-136", cx);
    });
    work_frame(cx, handle, |window, cx| {
        assert_eq!(window.find("work-empty").label(), Some("No branches match"));
        window.click("work-clear-filter", cx);
    });
    work_frame(cx, handle, |window, cx| {
        assert_eq!(window.find("work-filter").value(), Some(""));
        assert_eq!(window.find("desk-filter").value(), Some("ABC-136"));
        window.find(mail.clone());
        assert!(window.try_find(paging.clone()).is_none());

        window.click("work-filter", cx);
        window.input("demo-agent", cx);
    });
    work_frame(cx, handle, |window, cx| {
        assert_eq!(window.find("work-empty").label(), Some("No branches match"), "a terminal address is not a branch name");
        window.press("escape", cx);
    });
    work_frame(cx, handle, |window, _| {
        assert_eq!(window.find("work-filter").value(), Some(""));
        assert_eq!(window.find("work-list").focused(), Some(true));
        window.find(mail);
        assert_eq!(window.find("desk-filter").value(), Some("ABC-136"));
    });
}

#[gpui_kit::test]
fn work_branch_filter_clear_keeps_ticket_only_global_search(cx: &mut TestAppContext) {
    let (handle, desk) = crate::tests::open_demo(cx);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    let global_query = "Product list paging skips a row";
    work_frame(cx, handle, |window, cx| {
        window.click("desk-filter", cx);
        window.input(global_query, cx);
        window.click("work-filter", cx);
        window.input("paging", cx);
    });
    work_frame(cx, handle, |window, cx| {
        assert_eq!(window.find("work-empty").label(), Some("No branches match"));
        window.find("tickets-row-ABC-140");
        assert!(window.try_find("tickets-row-ABC-134").is_none());
        assert!(window.try_find("pr-shop-7").is_none());
        window.click("work-clear-filter", cx);
    });
    work_frame(cx, handle, |window, _| {
        assert_eq!(window.find("work-filter").value(), Some(""));
        assert_eq!(window.find("desk-filter").value(), Some(global_query));
        assert_eq!(window.find("work-empty").label(), Some(format!("No work matches “{global_query}”").as_str()));
        window.find("tickets-row-ABC-140");
        assert!(window.try_find("tickets-row-ABC-134").is_none());
        assert!(window.try_find("pr-shop-7").is_none());
    });
}

#[gpui_kit::test]
fn work_branch_filter_restores_each_desks_input_and_rows(cx: &mut TestAppContext) {
    let (handle, desk) = crate::tests::open_demo_with_refs_visible(cx);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    let paging = SharedString::from(format!("work-item-shop-{PAGING}"));
    let mail = SharedString::from(format!("work-item-shop-{MAIL}"));
    let card_brand = "work-item-pay-feature/PAY-22-card-brand";
    let pay_main = "work-local-pay-main";
    let switch = |window: &mut Window, cx: &mut App, name| {
        let mut tabs = window.within("desk-tabs");
        let id = crate::tests::find_desk_tab(&tabs, name).path().last().unwrap().clone();
        tabs.click(id, cx);
    };
    work_frame(cx, handle, |window, cx| {
        window.click("work-filter", cx);
        window.input("paging", cx);
    });
    work_frame(cx, handle, |window, cx| {
        assert_eq!(window.find("work-filter").value(), Some("paging"));
        window.find(paging.clone());
        assert!(window.try_find(mail.clone()).is_none());
        switch(window, cx, PAY);
    });
    work_frame(cx, handle, |window, cx| {
        assert_eq!(window.find("work-filter").value(), Some(""));
        window.find(card_brand);
        window.find(pay_main);
        window.click("work-filter", cx);
        window.input("card-brand", cx);
    });
    work_frame(cx, handle, |window, cx| {
        assert_eq!(window.find("work-filter").value(), Some("card-brand"));
        window.find(card_brand);
        assert!(window.try_find(pay_main).is_none());
        switch(window, cx, SHOP);
    });
    work_frame(cx, handle, |window, cx| {
        assert_eq!(window.find("work-filter").value(), Some("paging"));
        window.find(paging);
        assert!(window.try_find(mail).is_none());
        switch(window, cx, PAY);
    });
    work_frame(cx, handle, |window, _| {
        assert_eq!(window.find("work-filter").value(), Some("card-brand"));
        window.find(card_brand);
        assert!(window.try_find(pay_main).is_none());
    });
}

#[gpui_kit::test]
fn work_branch_filter_temporarily_opens_matching_refs_and_hides_other_repositories(cx: &mut TestAppContext) {
    let (handle, desk) = crate::tests::open_demo(cx);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    work_frame(cx, handle, |window, cx| {
        desk.update(cx, |desk, cx| {
            Arc::make_mut(&mut desk.session.as_mut().unwrap().config).desk_mut(SHOP).unwrap().repos.push("pay".into());
            desk.ui.collapsed_repos.insert("shop".into());
            desk.ui.collapsed.insert(SectionKind::Remote.key("shop"));
            desk.set_work_visible_only(false, cx);
            desk.rebuild(window, cx);
        });
        window.render_frame(cx);
        window.find("work-repo-pay-pay");
        assert!(window.try_find("work-remote-branch-shop-origin/dev").is_none());
        window.click("work-filter", cx);
        window.input("ORIGIN/DEV", cx);
    });
    work_frame(cx, handle, |window, cx| {
        window.find("work-repo-shop-shop");
        window.find("work-remote-branch-shop-origin/dev");
        assert!(window.try_find("work-repo-pay-pay").is_none());
        window.press("escape", cx);
    });
    work_frame(cx, handle, |window, cx| {
        window.find("work-repo-pay-pay");
        let ui = &desk.read(cx).ui;
        assert!(ui.collapsed_repos.contains("shop"));
        assert!(ui.collapsed.contains(&SectionKind::Remote.key("shop")));
        assert!(!ui.remote_expanded("shop", "origin"));
    });
}

#[gpui_kit::test]
fn work_branch_filter_reads_10k_local_refs_without_git_or_rebuilding_the_solo_index(cx: &mut TestAppContext) {
    let (handle, desk) = crate::tests::open_demo_with_refs_visible(cx);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    work_frame(cx, handle, |_, _| {});
    cx.run_until_parked();
    let (runner, before, ticket_storage) = work_frame(cx, handle, |window, cx| {
        desk.update(cx, |desk, cx| {
            let repo = Arc::make_mut(&mut desk.snapshot).repos.iter_mut().find(|repo| repo.id == "shop").unwrap();
            let template = repo.branches.iter().find(|branch| branch.kind == RefKind::Local).unwrap().clone();
            repo.branches.extend((0..10_000).map(|i| Branch { name: format!("s144-load-{i:04}"), ..template.clone() }));
            // Exercise searching all local refs, including ones not in Graph.
            desk.set_work_visible_only(false, cx);
            desk.rebuild(window, cx);
        });
        let runner = desk.read(cx).session.as_ref().unwrap().backend.demo_runner.as_ref().unwrap().clone();
        let before = runner.commands().len();
        let ticket_storage = desk.read(cx).tickets.row_storage();
        window.render_frame(cx);
        window.click("work-filter", cx);
        window.input("S144 9999", cx);
        (runner, before, ticket_storage)
    });
    let (hidden, count) = work_frame(cx, handle, |window, cx| {
        window.find("work-local-shop-s144-load-9999");
        assert!(window.try_find("work-local-shop-s144-load-0000").is_none());
        assert_eq!(desk.read(cx).tickets.row_storage(), ticket_storage);
        window.press("escape", cx);
        desk.update(cx, |desk, cx| {
            desk.ui.apply("shop", ViewOp::Solo(MAIL.to_owned()));
            desk.rebuild(window, cx);
        });
        let count = SOLO_REF_PASSES.get();
        let hidden = desk.read(cx).work.repos["shop"].hidden.clone().unwrap();
        assert!(hidden.iter().any(|rev| rev == "s144-load-9999"));
        window.render_frame(cx);
        window.click("work-filter", cx);
        window.input("s144-load-9999", cx);
        (hidden, count)
    });
    work_frame(cx, handle, |window, cx| {
        assert_eq!(window.find("work-empty").label(), Some("No branches match"));
        window.press("escape", cx);
    });
    work_frame(cx, handle, |_, cx| {
        assert!(Arc::ptr_eq(&hidden, desk.read(cx).work.repos["shop"].hidden.as_ref().unwrap()));
        assert_eq!(SOLO_REF_PASSES.get(), count, "typing and clearing retain the same Solo ref index");
    });
    cx.run_until_parked();
    assert!(runner.commands()[before..].iter().all(|command| command.program != "git"));
}

#[gpui_kit::test]
fn desk_work_rows_restore_the_selection_and_toolbar(cx: &mut TestAppContext) {
    let (handle, desk) = crate::tests::open_demo(cx);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    let shop = SharedString::from(format!("work-item-shop-{PAGING}"));
    let pay = "work-item-pay-feature/PAY-22-card-brand";
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.find("work-repo-shop-shop");
        assert!(window.try_find("work-repo-pay-pay").is_none());
        window.click(shop.clone(), cx);
        desk.update(cx, |desk, cx| desk.switch_desk(PAY, window, cx));
        window.render_frame(cx);
        window.find("work-repo-pay-pay");
        assert!(window.try_find("work-repo-shop-shop").is_none());
        assert_eq!(desk.read(cx).toolbar.as_ref().unwrap().0, "pay");
        window.click(pay, cx);
        window.render_frame(cx);
        assert_eq!(window.find(pay).selected(), Some(true));
        desk.update(cx, |desk, cx| desk.switch_desk(SHOP, window, cx));
        window.render_frame(cx);
        assert_eq!(window.find(shop).selected(), Some(true));
        assert_eq!(desk.read(cx).toolbar.as_ref().unwrap().0, "shop");
    })
    .unwrap();
}

#[gpui_kit::test]
fn desk_without_repositories_offers_to_connect_them(cx: &mut TestAppContext) {
    let (handle, desk) = crate::tests::open_demo(cx);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    let path = cx.read(|cx| desk.read(cx).config_path.clone().unwrap());
    let mut config = Config::load(&path).unwrap();
    config.desks.push(Desk { name: "Empty desk".into(), trackers: config.desk(SHOP).unwrap().trackers.clone(), ..Desk::default() });
    config.save(&path).unwrap();
    cx.update_window(handle, |_, window, cx| desk.update(cx, |desk, cx| desk.refresh(crate::model::RefreshKind::Reload, window, cx))).unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        desk.update(cx, |desk, cx| desk.switch_desk("Empty desk", window, cx));
        window.render_frame(cx);
        assert_eq!(window.find("work-connect").label(), Some("No repository in Empty desk"));
        assert_eq!(window.find("graph-connect-message").label(), Some("No repository in Empty desk"));
        for (message, button) in [("work-connect", "work-connect-repositories"), ("graph-connect-message", "graph-connect")] {
            let top = window.find(message).bounds();
            let action = window.find(button).bounds();
            assert_eq!(top.left(), action.left());
            assert!(top.bottom() < action.top());
        }
        assert_eq!(window.find("work-connect-repositories").label(), Some("Connect repositories"));
        assert!(window.try_find("work-list").is_none());
        assert!(desk.read(cx).toolbar.is_none());
        window.click("work-connect-repositories", cx);
        window.render_frame(cx);
        assert_eq!(window.find("settings-desk").value(), Some("Empty desk"));
        assert_eq!(window.find("settings-nav-connections").selected(), Some(true));
        assert_eq!(window.find("settings-connections-repos").focused(), Some(true));
        window.press("escape", cx);
        window.render_frame(cx);
        window.click("graph-connect", cx);
        window.render_frame(cx);
        assert_eq!(window.find("settings-connections-repos").focused(), Some(true));
    })
    .unwrap();
}

#[gpui_kit::test]
fn inbox_go_to_agent_switches_to_the_first_tab_that_shows_its_repo(cx: &mut TestAppContext) {
    let (handle, desk) = crate::tests::open_demo(cx);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    cx.update_window(handle, |_, window, cx| {
        desk.update(cx, |desk, cx| desk.switch_desk(PAY, window, cx));
        window.render_frame(cx);
        assert_eq!(desk.read(cx).desk().unwrap().name, PAY);
        window.press("cmd-j", cx);
        window.render_frame(cx);
        assert_eq!(desk.read(cx).desk().unwrap().name, PAY);
        window.click(format!("inbox-card-shop-{MAIL}-go"), cx);
        window.render_frame(cx);
        assert_eq!(desk.read(cx).desk().unwrap().name, SHOP);
        assert_eq!(desk.read(cx).menus.last_request.as_ref().unwrap().id, "agent.focus:demo-agent");
    })
    .unwrap();
}

#[gpui_kit::test]
fn repaint_and_ticket_navigation_reuse_rows_with_10k_solo_refs(cx: &mut TestAppContext) {
    let (handle, desk) = crate::tests::open_demo(cx);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    cx.update_window(handle, |_, window, cx| {
        let before = SOLO_REF_PASSES.get();
        desk.update(cx, |desk, cx| {
            let snapshot = Arc::make_mut(&mut desk.snapshot);
            let data = snapshot.repos.iter_mut().find(|repo| repo.id == "shop").unwrap();
            let template = data.tags[0].clone();
            data.tags.extend((0..10_000).map(|ix| hj_desk_core::git::Tag { name: format!("solo-test-{ix:04}"), ..template.clone() }));
            desk.ui.apply("shop", ViewOp::Solo(MAIL.to_owned()));
            desk.rebuild(window, cx);
        });
        let refs = desk.read(cx).work.repos["shop"].hidden.clone().unwrap();
        assert!(refs.iter().any(|rev| rev == "solo-test-9999"));
        let label = format!("{} hidden", refs.len());
        assert_eq!(SOLO_REF_PASSES.get(), before + 1);
        for _ in 0..5 {
            desk.update(cx, |_, cx| cx.notify());
            window.render_frame(cx);
            assert_eq!(window.find("work-hidden-shop").label(), Some(label.as_str()));
            let mail = SharedString::from(format!("work-item-shop-{MAIL}"));
            assert_eq!(window.within(mail).find("work-srv-indicator").label(), Some(SERVER_STATUS));
            assert!(Arc::ptr_eq(desk.read(cx).work.repos["shop"].hidden.as_ref().unwrap(), &refs));
        }
        assert_eq!(SOLO_REF_PASSES.get(), before + 1, "painting must not enumerate the solo refs again");

        window.click(SharedString::from(format!("work-item-shop-{MAIL}")), cx);
        assert!(desk.read(cx).work.selected_row().is_some());
        let work_rows = desk.read(cx).work.rows.as_ptr();
        let ticket_rows = desk.read(cx).tickets.row_storage();
        let assert_selection = |key, cx: &App| {
            let state = desk.read(cx);
            assert!(matches!(&state.ui.selected, Some(Selection::TicketRow { key: selected, .. }) if selected.as_str() == key));
            assert!(state.work.selected_row().is_none(), "ticket selection clears the work highlight");
            assert_eq!(state.work.rows.as_ptr(), work_rows, "work rows must not be replaced");
            assert_eq!(state.tickets.row_storage(), ticket_rows, "ticket rows must not be regrouped");
            assert_eq!(SOLO_REF_PASSES.get(), before + 1, "selecting a ticket must not enumerate the solo refs again");
        };
        window.click("tickets-row-ABC-134", cx);
        assert_selection("ABC-134", cx);
        for _ in 0..5 {
            window.press("down", cx);
            assert_selection("ABC-135", cx);
            window.press("up", cx);
            assert_selection("ABC-134", cx);
        }
    })
    .unwrap();
}

#[gpui_kit::test]
fn shell_filters_collapses_and_keeps_selection_across_refresh(cx: &mut TestAppContext) {
    let (handle, desk) = crate::tests::open_demo(cx);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    let mail = SharedString::from(format!("work-item-shop-{MAIL}"));
    let paging = SharedString::from(format!("work-item-shop-{PAGING}"));
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        for id in ["desk-root", "tickets-pane", "work-pane", "desk-filter", "desk-refresh", "desk-status"] {
            window.find(id);
        }
        assert!(window.try_find("detail-pane").is_none());
        window.find(mail.clone());
        window.press("cmd-f", cx);
        window.input("ABC-140 paging", cx);
    })
    .unwrap();
    cx.update_window(handle, |_, window, cx| {
        assert_eq!(desk.read(cx).ui.filter, "ABC-140 paging");
        window.render_frame(cx);
        assert!(window.try_find(mail).is_none());
        window.click(paging, cx);
        assert!(window.find("detail-pane").visible());
        window.find(SharedString::from(format!("work-local-shop-{PAGING}")));
        window.click("work-section-shop-Local", cx);
    })
    .unwrap();
    let before = cx
        .update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert!(desk.read(cx).ui.collapsed.contains(&SectionKind::Local.key("shop")));
            assert!(window.try_find(SharedString::from(format!("work-local-shop-{PAGING}"))).is_none());
            let desk = desk.read(cx);
            let before = desk.snapshot.clone();
            assert!(before.item("shop", PAGING).unwrap().prs.iter().any(|pr| pr.id == 7 && pr.state == PrState::Open));
            desk.session.as_ref().unwrap().backend.forges["shop"].merge(7, MergeStrategy::Squash).unwrap();
            window.press("cmd-r", cx);
            before
        })
        .unwrap();
    cx.run_until_parked();
    cx.read(|cx| {
        let desk = desk.read(cx);
        assert!(!Arc::ptr_eq(&before, &desk.snapshot));
        assert!(matches!(desk.work.selected_row(), Some(Row::Item { repo, branch }) if repo == "shop" && branch == PAGING));
        assert!(desk.snapshot.item("shop", PAGING).unwrap().prs.iter().any(|pr| pr.id == 7 && pr.state == PrState::Merged));
    });
}

#[gpui_kit::test]
fn settings_cli_view_edit_updates_tabs_without_reloading_work(cx: &mut TestAppContext) {
    let (_, desk) = crate::tests::open_demo(cx);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    let (path, backend) = cx.read(|cx| {
        let desk = desk.read(cx);
        (desk.config_path.clone().unwrap(), desk.session.as_ref().unwrap().backend.clone())
    });
    let args = ["view", "add", "--desk", SHOP, "--name", "New view", "--query", ""].map(str::to_owned);
    hj_desk_core::cli::run(&args, &path).unwrap();
    cx.executor().advance_clock(Duration::from_secs(1));
    cx.run_until_parked();
    cx.read(|cx| {
        let desk = desk.read(cx);
        assert_eq!(desk.config_revision, 1);
        let session = desk.session.as_ref().unwrap();
        assert!(Arc::ptr_eq(&session.backend, &backend));
        assert!(session.config.desk(SHOP).unwrap().views.iter().any(|view| view.id == "new-view"));
        assert_eq!(session.backend.config_path, path);
        assert!(desk.snapshot.item("shop", PAGING).unwrap().prs.iter().any(|pr| pr.id == 7));
    });
}

#[gpui_kit::test]
fn mail_work_item_shows_a_draft_chip_with_its_count(cx: &mut TestAppContext) {
    let (handle, desk) = crate::tests::open_demo(cx);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        // The demo has the staged mail.ts plus the two unstaged README lines.
        assert_eq!(window.find(format!("work-draft-shop-{MAIL}")).label(), Some("2 files +3 −0"));
        assert!(window.try_find(format!("work-draft-shop-{PAGING}")).is_none());
    })
    .unwrap();
}

#[gpui_kit::test]
fn draft_chip_does_not_move_the_other_chips(cx: &mut TestAppContext) {
    let (handle, desk) = crate::tests::open_demo(cx);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    cx.update_window(handle, |_, window, cx| {
        desk.update(cx, |desk, cx| {
            let snapshot = Arc::make_mut(&mut desk.snapshot);
            let item = snapshot.items.iter_mut().find(|item| item.repo == "shop" && item.branch == MAIL).unwrap();
            item.tickets.push(hj_desk_core::ticket::TicketKey::parse("ABC-499").unwrap());
            desk.rebuild(window, cx);
        });
        window.render_frame(cx);
        let before = window.find("work-key-ABC-499").bounds();
        assert!(window.try_find(format!("work-draft-shop-{MAIL}")).is_some());
        desk.update(cx, |desk, cx| {
            let snapshot = Arc::make_mut(&mut desk.snapshot);
            snapshot.repos.iter_mut().find(|repo| repo.id == "shop").unwrap().drafts.clear();
            cx.notify();
        });
        window.render_frame(cx);
        assert!(window.try_find(format!("work-draft-shop-{MAIL}")).is_none());
        assert_eq!(window.find("work-key-ABC-499").bounds(), before);
    })
    .unwrap();
}

#[gpui_kit::test]
fn spacing_work_item_reserves_128_at_352_and_does_not_repeat_links(cx: &mut TestAppContext) {
    use hj_desk_core::ticket::TicketKey;
    const MULTI: &str = "feature/ABC-136,ABC-140-password-reset-mail";
    let (handle, desk) = crate::tests::open_demo(cx);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    cx.update_window(handle, |_, window, cx| {
        desk.update(cx, |desk, cx| {
            // Put the demo PR and agent/server on one branch so the
            // parent-row check exercises all three kinds of sub-row.
            let pr = desk.snapshot.item("shop", PAGING).unwrap().prs[0].clone();
            let snapshot = Arc::make_mut(&mut desk.snapshot);
            let item = snapshot.items.iter_mut().find(|item| item.repo == "shop" && item.branch == MAIL).unwrap();
            item.branch = MULTI.into();
            item.local.as_mut().unwrap().name = MULTI.into();
            item.tickets = TicketKey::find_all("ABC-136,ABC-140,ABC-499,ABC-500");
            item.prs.push(PullRequest { id: 17, source: MULTI.into(), ..pr });
            desk.rebuild(window, cx);
        });
        window.render_frame(cx);
        let pane = window.find("work-pane").bounds();
        assert!((pane.size.width - px(352.)).abs() <= px(1.), "Work pane: {pane:?}");
        let row_id = format!("work-item-shop-{MULTI}");
        let parent = window.find(row_id.clone()).bounds();
        assert_eq!(parent.size.height, px(24.));
        let row = window.within(row_id);
        let name = row.find("work-item-name");
        assert_eq!(name.label(), Some(MULTI));
        assert_eq!(name.bounds().left() - pane.left(), px(NAME_X));
        assert!(name.bounds().size.width >= px(128.), "branch name: {:?}", name.bounds());
        for id in ["work-key-ABC-136", "work-key-ABC-140", "work-key-ABC-500", "work-pr-chip", "work-agent-chip-demo-agent", "work-server-url"] {
            assert!(row.try_find(id).is_none(), "{id} should not appear on the item row");
        }
        let key = row.find("work-key-ABC-499");
        assert_eq!(key.label(), Some("ABC-499"));
        assert!(key.bounds().bottom() <= parent.bottom(), "the external key should fit");
        assert!(row.find("work-more-keys").bounds().bottom() <= parent.bottom());
    })
    .unwrap();
}

#[gpui_kit::test]
fn spacing_work_agent_server_and_pr_use_the_twelve_pixel_child_indent(cx: &mut TestAppContext) {
    let (handle, desk) = crate::tests::open_demo(cx);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let pane = window.find("work-pane").bounds();
        for id in ["work-agent-shop-demo-agent", "work-server-shop-demo-server", "work-item-pr-shop-7"] {
            assert_eq!(window.find(id).bounds().size.height, px(21.));
            let text = window.within(id).find("work-row-text").bounds();
            assert!((text.left() - pane.left() - px(36.)).abs() <= px(1.), "{id}: {text:?}");
        }
        let counts = window.within("work-item-pr-shop-7").find("work-pr-counts");
        assert_eq!(counts.label(), Some("1 approval, 0 comments"));
        assert!(counts.bounds().size.width < px(64.));
        assert!(counts.bounds().right() <= pane.right() - px(SCROLLBAR_GUTTER));
    })
    .unwrap();
}

#[gpui_kit::test]
fn s135_work_pr_keeps_its_target_and_counts_at_default_width(cx: &mut TestAppContext) {
    let (handle, desk) = crate::tests::open_demo(cx);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    cx.simulate_window_resize(handle, gpui_kit::size(px(1440.), px(900.)));
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let pane = window.find("work-pane").bounds();
        assert_eq!(pane.size.width, px(352.));
        let row = window.within("work-item-pr-shop-7");
        let id = row.find("work-pr-number");
        let title = row.find("work-pr-title").bounds();
        let target = row.find("work-pr-target");
        let counts = row.find("work-pr-counts");
        assert_eq!(id.label(), Some("#7"));
        assert_eq!(target.label(), Some("→ dev"));
        assert_eq!(counts.label(), Some("1 approval, 0 comments"));
        assert!(id.bounds().right() < title.left() && title.size.width > px(100.));
        assert!(title.right() < target.bounds().left() && target.bounds().right() <= counts.bounds().left());
        assert!(counts.bounds().right() <= pane.right() - px(SCROLLBAR_GUTTER));
    })
    .unwrap();
}

#[gpui_kit::test]
fn s135_work_pr_long_target_keeps_its_title_and_count_rail_inside_the_gutter(cx: &mut TestAppContext) {
    let (handle, desk) = crate::tests::open_demo(cx);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    cx.simulate_window_resize(handle, gpui_kit::size(px(1440.), px(900.)));
    let target = format!("release/{}-2027.04", "candidate".repeat(14));
    cx.update_window(handle, |_, window, cx| {
        desk.update(cx, |desk, cx| {
            let snapshot = Arc::make_mut(&mut desk.snapshot);
            let item = snapshot.items.iter_mut().find(|item| item.repo == "shop" && item.branch == PAGING).unwrap();
            let pr = item.prs.iter_mut().find(|pr| pr.id == 7).unwrap();
            pr.target = target.clone();
            pr.comments = 12;
            pr.build = Some(BuildState::Passed);
            desk.rebuild(window, cx);
        });
        window.render_frame(cx);
        let pane = window.find("work-pane").bounds();
        assert_eq!(pane.size.width, px(352.));
        let row = window.within("work-item-pr-shop-7");
        let number = row.find("work-pr-number").bounds();
        let title = row.find("work-pr-title").bounds();
        let target_cell = row.find("work-pr-target");
        let counts = row.find("work-pr-counts");
        assert_eq!(target_cell.label(), Some(format!("→ {target}").as_str()));
        assert_eq!(counts.label(), Some("1 approval, 12 comments"));
        assert!(counts.bounds().right() <= pane.right() - px(SCROLLBAR_GUTTER), "PR counts escaped the scroll gutter");
        assert_eq!(target_cell.bounds().size.width, px(72.));
        assert!(number.right() < title.left() && title.size.width >= px(56.), "PR number and title need separate readable cells: {number:?} {title:?}");
        assert!(title.right() < target_cell.bounds().left() && target_cell.bounds().right() < counts.bounds().left());
    })
    .unwrap();
}

#[gpui_kit::test]
fn spacing_work_ref_sections_use_the_pane_inset_and_align_the_ref_text(cx: &mut TestAppContext) {
    let (handle, desk) = crate::tests::open_demo_with_refs_visible(cx);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let pane = window.find("work-pane").bounds();
        let section = window.within("work-section-shop-Local");
        let chevron = section.find("work-section-chevron").bounds();
        let label = section.find("work-row-text").bounds();
        let count = section.find("work-section-count").bounds();
        assert!(count.right() <= pane.right() - px(SCROLLBAR_GUTTER));
        assert_eq!(chevron.left() - pane.left(), px(8.));
        assert_eq!(chevron.size.width, px(12.));
        assert_eq!(label.left() - pane.left(), px(24.));
        assert_eq!(window.find("work-section-shop-Local").bounds().size.height, px(21.));
        let first_ref = window.within("work-local-shop-dev").find("work-row-text").bounds();
        assert_eq!(first_ref.left(), label.left());
        assert_eq!(window.find("work-local-shop-dev").bounds().size.height, px(21.));
    })
    .unwrap();
}

#[gpui_kit::test]
fn work_remote_groups_fold_independently_and_keep_full_ref_identity(cx: &mut TestAppContext) {
    use hj_desk_core::git::Remote;

    let (handle, desk) = crate::tests::open_demo_with_refs_visible(cx);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    const BARE: &str = "feature/ABC-1";
    const ORIGIN: &str = "origin/feature/ABC-1";
    const BACKUP: &str = "backup/feature/ABC-1";
    let origin_row = format!("work-remote-branch-shop-{ORIGIN}");
    let backup_row = format!("work-remote-branch-shop-{BACKUP}");
    cx.update_window(handle, |_, window, cx| {
        desk.update(cx, |desk, cx| {
            let data = Arc::make_mut(&mut desk.snapshot).repos.iter_mut().find(|data| data.id == "shop").unwrap();
            data.remotes = vec![Remote { name: "origin".into(), url: "https://example.test/shop.git".into() }];
            data.branches.retain(|branch| branch.kind == RefKind::Local);
            let branch = data.branches.iter().find(|branch| branch.kind == RefKind::Local).unwrap().clone();
            for (remote, name) in [("origin", ORIGIN), ("backup", BACKUP)] {
                data.branches.push(Branch { name: name.into(), kind: RefKind::Remote { remote: remote.into() }, is_head: false, ..branch.clone() });
            }
            desk.ui.filter = BARE.into();
            desk.set_work_visible_only(false, cx);
            desk.rebuild(window, cx);
            let target =
                |name| desk.work.rows.iter().find(|row| matches!(&row.row, Row::Remote { name: remote, .. } if remote == name)).unwrap().target(&desk.snapshot);
            assert!(matches!(target("origin"), Some(Target::Remote { name, .. }) if name == "origin"));
            assert!(target("backup").is_none(), "a tracking ref alone cannot configure a remote");
        });
        window.render_frame(cx);
        assert_eq!(window.find("work-section-shop-Remote").label(), Some("Remote (2)"));
        assert!(window.try_find("work-section-shop-Remotes").is_none());
        assert_eq!(window.find("work-remote-shop-origin").expanded(), Some(false));
        assert_eq!(window.find("work-remote-shop-backup").expanded(), Some(false));
        assert!(window.try_find(origin_row.clone()).is_none());

        window.click("work-remote-shop-origin", cx);
        assert_eq!(window.find("work-remote-shop-origin").expanded(), Some(true));
        assert_eq!(window.find("work-remote-shop-backup").expanded(), Some(false));
        assert!(window.try_find(backup_row.clone()).is_none());
        assert_eq!(window.find(origin_row.clone()).label(), Some(ORIGIN));
        let remote_name_x = window.within("work-remote-shop-origin").find("work-row-text").bounds().left();
        let branch_label = window.within(origin_row).find("work-row-text");
        assert_eq!(branch_label.label(), Some(BARE));
        assert_eq!(branch_label.bounds().left(), remote_name_x);

        desk.update(cx, |desk, cx| {
            desk.ui.collapsed.insert(SectionKind::Remote.key("shop"));
            desk.apply_view("shop", ViewOp::Reveal(BACKUP.into()), window, cx);
            assert!(!desk.ui.collapsed.contains(&SectionKind::Remote.key("shop")));
            assert!(desk.ui.remote_expanded("shop", "backup"));
            assert!(matches!(&desk.ui.selected, Some(Selection::InRepo { name, .. }) if name == BACKUP));
        });
    })
    .unwrap();
}

#[gpui_kit::test]
fn spacing_work_ticket_chip_is_15_pixels_high(cx: &mut TestAppContext) {
    use hj_desk_core::ticket::TicketKey;
    let (handle, desk) = crate::tests::open_demo(cx);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    cx.update_window(handle, |_, window, cx| {
        desk.update(cx, |desk, cx| {
            let snapshot = Arc::make_mut(&mut desk.snapshot);
            let item = snapshot.items.iter_mut().find(|item| item.repo == "shop" && item.branch == MAIL).unwrap();
            item.tickets.push(TicketKey::parse("ABC-499").unwrap());
            desk.rebuild(window, cx);
        });
        window.render_frame(cx);
        let chip = window.within(format!("work-item-shop-{MAIL}")).find("work-key-ABC-499").bounds();
        assert_eq!(chip.size.height, px(15.));
        let scale = window.scale_factor();
        assert!(window.painted_quads().iter().any(|quad| quad.bounds == chip.scale(scale) && quad.border_color == cx.theme().border));
    })
    .unwrap();
}

#[gpui_kit::test]
fn spacing_work_status_rail_clears_the_scrollbar(cx: &mut TestAppContext) {
    let (handle, desk) = crate::tests::open_demo(cx);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let pane = window.find("work-pane").bounds();
        let row = window.within(format!("work-item-shop-{MAIL}"));
        let name = row.find("work-item-name");
        assert_eq!(name.bounds().left() - pane.left(), px(24.));
        assert!(row.try_find("work-wt").is_none());
        assert!(row.try_find("work-srv").is_none());
        let tree = row.find("work-wt-indicator");
        let server = row.find("work-srv-indicator");
        assert_eq!(tree.label(), Some("Worktree"));
        assert_eq!(server.label(), Some(SERVER_STATUS));
        assert_eq!(tree.bounds().size, gpui_kit::size(px(16.), px(16.)));
        assert_eq!(server.bounds().size, tree.bounds().size);
        assert!(name.bounds().right() <= tree.bounds().left());
        assert_eq!(server.bounds().left() - tree.bounds().right(), px(4.));
        assert_eq!(pane.right() - server.bounds().right(), px(16.));
        let label = window.find(format!("work-item-shop-{MAIL}"));
        assert!(label.label().unwrap().ends_with("Worktree, Dev server running"));
        let plain = window.within(format!("work-item-shop-{PAGING}"));
        assert!(plain.try_find("work-wt-indicator").is_none());
        assert!(plain.try_find("work-srv-indicator").is_none());
        let reserved = plain.find("work-status-rail").bounds();
        assert_eq!(reserved.size.width, px(36.));
        assert_eq!(reserved.left(), tree.bounds().left());
        let repo = window.within("work-repo-shop-shop");
        assert_eq!(repo.find("work-repo-name").bounds().left(), name.bounds().left());
        assert!(repo.try_find("work-wt-header").is_none());
        assert!(repo.try_find("work-srv-header").is_none());

        let row_id = format!("work-item-shop-{MAIL}");
        window.within(row_id.clone()).click("work-srv-indicator", cx);
        assert_eq!(window.find(row_id).selected(), Some(true));
        assert!(desk.read(cx).menus.last_request.is_none());
    })
    .unwrap();
}

#[gpui_kit::test]
fn work_status_icons_show_the_folder_and_url_on_hover(cx: &mut TestAppContext) {
    let (handle, desk) = crate::tests::open_demo(cx);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    for (id, expected) in
        [("work-wt-indicator", "Worktree · feature-abc-136-password-reset-mail"), ("work-srv-indicator", "Dev server running · https://shop-local.test:3394/")]
    {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            let center = window.within(format!("work-item-shop-{MAIL}")).find(id).bounds().center();
            window.simulate_mouse_move(center, cx);
            window.render_frame(cx);
        })
        .unwrap();
        cx.executor().advance_clock(Duration::from_secs(1));
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find("work-status-tooltip").label(), Some(expected));
        })
        .unwrap();
    }
}

#[gpui_kit::test]
fn right_click_dispatches_worktree_and_server_actions_for_the_clicked_branch(cx: &mut TestAppContext) {
    let (handle, desk) = crate::tests::open_demo(cx);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    for (branch, label, id) in [
        (PAGING, "Create worktree", "worktree.create"),
        (PAGING, "Start dev server", "server.start"),
        (MAIL, "Stop dev server", "server.stop-here"),
        (MAIL, "Remove worktree", "worktree.remove"),
    ] {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            window.right_click(format!("work-item-shop-{branch}"), cx);
        })
        .unwrap();
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            if id == "worktree.remove" {
                // The destructive section is below the first viewport in this menu.
                window.scroll("popup-menu", gpui_kit::ScrollDelta::Pixels(point(px(0.), px(-900.))), cx);
                window.render_frame(cx);
            }
            let mut menu = window.within("popup-menu");
            if id == "worktree.create" {
                let start = menu.find_by_label("Start dev server: create a worktree first");
                assert_eq!(start.disabled(), Some(true));
            }
            if id == "server.stop-here" {
                menu.find_by_label("Open dev server");
            }
            let action = menu.find_by_label(label);
            assert_ne!(action.disabled(), Some(true));
            menu.click(action.path().last().unwrap().clone(), cx);
        })
        .unwrap();
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| {
            let request = desk.read(cx).menus.last_request.as_ref().unwrap_or_else(|| panic!("{id} was not dispatched"));
            assert_eq!(request.id, id);
            assert!(matches!(&request.target, Target::Branch { repo, name, kind: RefKind::Local, .. } if repo == "shop" && name == branch));
            if id == "worktree.remove" {
                window.render_frame(cx);
                window.find("cancel");
            }
        })
        .unwrap();
        cx.run_until_parked();
    }
}

#[gpui_kit::test]
fn return_opens_detached_worktree_actions_and_explains_when_a_server_cannot_start(cx: &mut TestAppContext) {
    let (handle, desk) = crate::tests::open_demo(cx);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    cx.update_window(handle, |_, window, cx| {
        desk.update(cx, |desk, cx| desk.switch_desk(PAY, window, cx));
        let detached = desk
            .read(cx)
            .snapshot
            .items
            .iter()
            .find(|item| item.repo == "pay" && item.worktree.as_ref().is_some_and(|tree| tree.path.ends_with("try-refund")))
            .unwrap();
        let row = format!("work-item-pay-{}", detached.branch);
        window.render_frame(cx);
        window.click(row, cx);
        window.press("enter", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let menu = window.within("popup-menu");
        assert_eq!(menu.find_by_label("Start dev server: no dev server command configured").disabled(), Some(true));
        assert_ne!(menu.find_by_label("Remove worktree").disabled(), Some(true));
    })
    .unwrap();
}

#[gpui_kit::test]
fn right_click_dispatches_for_the_ref_and_the_hidden_chip_can_reveal_it(cx: &mut TestAppContext) {
    let (handle, desk) = crate::tests::open_demo_with_refs_visible(cx);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.right_click("work-local-shop-dev", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let mut popup = window.within("popup-menu");
        let item = popup.find_by_label("Hide in graph");
        popup.click(item.path().last().unwrap().clone(), cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        let request = desk.read(cx).menus.last_request.as_ref().unwrap();
        assert_eq!(request.id, "view.hide");
        assert!(matches!(&request.target, Target::Branch { repo, name, .. } if repo == "shop" && name == "dev"));
        window.render_frame(cx);
        assert_eq!(window.find("work-hidden-shop").label(), Some("1 hidden"));
        assert!(window.try_find("work-local-shop-dev").is_none());
        window.click("work-hidden-shop", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let mut popup = window.within("popup-menu");
        let item = popup.find_by_label("Reveal dev");
        popup.click(item.path().last().unwrap().clone(), cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("work-hidden-shop").is_none());
        window.find("work-local-shop-dev");
    })
    .unwrap();
}

#[gpui_kit::test]
fn clearing_work_selection_removes_the_painted_selection(cx: &mut TestAppContext) {
    let (handle, desk) = crate::tests::open_demo(cx);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    cx.update_window(handle, |_, window, cx| {
        let row = "work-section-pay-Local";
        desk.update(cx, |desk, cx| {
            desk.switch_desk(PAY, window, cx);
            let ix = desk.work.rows.iter().position(|entry| entry.id == row).unwrap();
            desk.select_work(ix, false, window, cx);
            desk.work.scroll_to_selected();
        });
        window.render_frame(cx);
        assert_eq!(window.find(row).selected(), Some(true));
        desk.update(cx, |desk, cx| {
            assert!(desk.work.selected_section.is_some());
            desk.work.clear_selection();
            assert!(desk.work.selected_section.is_none());
            cx.notify();
        });
        window.render_frame(cx);
        assert_eq!(window.find(row).selected(), Some(false));
    })
    .unwrap();
}

#[gpui_kit::test]
fn work_keys_navigate_fold_scroll_and_keep_selection_after_refresh(cx: &mut TestAppContext) {
    let (handle, desk) = crate::tests::open_demo(cx);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    let selection = cx
        .update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            window.press("cmd-2", cx);
            window.press("home", cx);
            assert!(matches!(desk.read(cx).work.selected_row(), Some(Row::Repo { repo }) if repo == "shop"));
            window.press("left", cx);
            assert!(desk.read(cx).ui.collapsed_repos.contains("shop"));
            window.press("right", cx);
            assert!(!desk.read(cx).ui.collapsed_repos.contains("shop"));
            window.press("down", cx);
            assert!(matches!(desk.read(cx).work.selected_row(), Some(Row::Item { repo, .. }) if repo == "shop"));
            window.press("up", cx);
            assert!(matches!(desk.read(cx).work.selected_row(), Some(Row::Repo { repo }) if repo == "shop"));
            let last_id = desk.read(cx).work.rows.iter().rfind(|row| row.key.is_some() || row.collapse.is_some()).unwrap().id.clone();
            window.press("end", cx);
            window.render_frame(cx);
            let last = window.find(last_id.clone());
            assert_eq!(last.selected(), Some(true), "End must select the last selectable row: {last_id}");
            assert!(last.visible());
            window.press("home", cx);
            window.press("down", cx);
            let selected = desk.read(cx).ui.selected.clone().unwrap();
            window.press("cmd-r", cx);
            selected
        })
        .unwrap();
    cx.run_until_parked();
    cx.read(|cx| {
        assert_eq!(desk.read(cx).work.selected_row().and_then(Row::selection), Some(selection));
    });
}

#[gpui_kit::test]
fn dropping_a_branch_opens_the_core_menu_and_merges_on_selection(cx: &mut TestAppContext) {
    let (handle, desk) = crate::tests::open_demo_with_refs_visible(cx);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    let source = SharedString::from(format!("work-local-shop-{PAGING}"));
    let (tip, choices) = cx
        .update_window(handle, |_, window, cx| {
            let owner = desk.read(cx);
            let tip = owner.snapshot.item("shop", PAGING).unwrap().local.as_ref().unwrap().sha.clone();
            assert_ne!(owner.snapshot.item("shop", "dev").unwrap().local.as_ref().unwrap().sha, tip);
            let target = Target::Drop {
                repo: "shop".into(),
                dragged: RefTarget::Branch { name: PAGING.into(), kind: RefKind::Local },
                onto: RefTarget::Branch { name: "dev".into(), kind: RefKind::Local },
            };
            let choices = hj_desk_core::action::menu(&target, &owner.snapshot.env(&owner.session.as_ref().unwrap().config));
            window.drag_to(source, "work-local-shop-dev", cx);
            (tip, choices)
        })
        .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let mut popup = window.within("popup-menu");
        for choice in &choices {
            assert!(choice.disabled.is_none());
            popup.find_by_label(choice.submenu.unwrap_or(&choice.label));
        }
        let merge = choices.iter().find(|choice| choice.id == "drop.merge").unwrap();
        let item = popup.find_by_label(&merge.label);
        popup.click(item.path().last().unwrap().clone(), cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.read(|cx| {
        let desk = desk.read(cx);
        let request = desk.menus.last_request.as_ref().unwrap();
        assert_eq!(request.id, "drop.merge");
        assert!(matches!(&request.target, Target::Drop {
            repo, dragged: RefTarget::Branch { name: from, .. }, onto: RefTarget::Branch { name: to, .. },
        } if repo == "shop" && from == PAGING && to == "dev"));
        assert_eq!(desk.snapshot.item("shop", "dev").unwrap().local.as_ref().unwrap().sha, tip);
    });
}

#[gpui_kit::test]
fn work_drop_rejects_the_same_ref_and_cross_repo_targets(cx: &mut TestAppContext) {
    let (handle, desk) = crate::tests::open_demo_with_refs_visible(cx);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    cx.update_window(handle, |_, window, cx| {
        desk.update(cx, |desk, cx| {
            // Show the pay repository in the active desk too.
            let config = Arc::make_mut(&mut desk.session.as_mut().unwrap().config);
            config.desk_mut(SHOP).unwrap().repos.push("pay".into());
            desk.ui.filter = "main".into();
            desk.ui.set_remote_expanded("shop", "origin", true);
            desk.rebuild(window, cx);
        });
        window.render_frame(cx);
        let owner = desk.read(cx);
        let drag_of = |id: &str| owner.work.rows.iter().find(|row| row.id == id).and_then(|row| row.drag(&owner.snapshot)).unwrap();
        let source = drag_of("work-item-shop-main");
        let valid = drag_of("work-remote-branch-shop-origin/main");
        assert!(drop_highlight(StyleRefinement::default(), &source, &valid, cx).background.is_some());
        for id in ["work-local-shop-main", "work-local-pay-main"] {
            let onto = drag_of(id);
            assert!(drop_highlight(StyleRefinement::default(), &source, &onto, cx).background.is_none());
        }
    })
    .unwrap();
    for id in ["work-local-shop-main", "work-local-pay-main"] {
        cx.update_window(handle, |_, window, cx| {
            window.drag_to("work-item-shop-main", id, cx);
        })
        .unwrap();
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find("popup-menu").is_none());
        })
        .unwrap();
    }
}

#[gpui_kit::test]
fn dropping_a_work_item_onto_a_remote_offers_create_pr(cx: &mut TestAppContext) {
    let (handle, desk) = crate::tests::open_demo_with_refs_visible(cx);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    cx.update_window(handle, |_, window, cx| {
        desk.update(cx, |desk, cx| desk.set_work_visible_only(false, cx));
        window.render_frame(cx);
        window.click("work-remote-shop-origin", cx);
        window.drag_to(SharedString::from(format!("work-item-shop-{PAGING}")), "work-remote-branch-shop-origin/dev", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let popup = window.within("popup-menu");
        let start = popup.find_by_label(&format!("Start a pull request from {PAGING} to origin/dev…"));
        assert_ne!(start.disabled(), Some(true));
    })
    .unwrap();
}

#[gpui_kit::test]
fn detail_commit_drop_offers_cherry_pick_onto_a_local_branch(cx: &mut TestAppContext) {
    let (handle, desk) = crate::tests::open_demo_with_refs_visible(cx);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    let sha = cx
        .update_window(handle, |_, window, cx| {
            window.click(SharedString::from(format!("work-local-shop-{PAGING}")), cx);
            desk.read(cx).snapshot.item("shop", PAGING).unwrap().local.as_ref().unwrap().sha.clone()
        })
        .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.drag_to(SharedString::from(format!("detail-commit-{sha}")), "work-local-shop-dev", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.within("popup-menu").find_by_label(&format!("Cherry-pick {} onto dev", &sha[..7]));
    })
    .unwrap();
}

#[gpui_kit::test]
fn only_the_work_item_with_a_blocked_agent_is_marked(cx: &mut TestAppContext) {
    let (handle, desk) = crate::tests::open_demo(cx);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let mail = SharedString::from(format!("work-item-shop-{MAIL}"));
        let paging = SharedString::from(format!("work-item-shop-{PAGING}"));
        assert!(window.find(mail.clone()).label().unwrap().contains("blocked agent"));
        let bar = window.within(mail).find("work-blocked").bounds();
        assert_eq!(bar.size.width, px(2.));
        assert_eq!(bar.left(), window.find("work-pane").bounds().left());
        assert!(window.within(paging).try_find("work-blocked").is_none());
    })
    .unwrap();
}
