use super::*;
use crate::tests::{open_demo_with_refs_visible, wait_for_first_snapshot};
use gpui_kit::{AnyWindowHandle, Modifiers, TestAppContext, test::TestWindowExt as _};

fn frame(cx: &mut TestAppContext, handle: AnyWindowHandle, draw: impl FnOnce(&mut Window, &mut App)) {
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        draw(window, cx);
    })
    .unwrap();
}

fn add_repositories(cx: &mut TestAppContext, handle: AnyWindowHandle, desk: &Entity<HjDesk>, order: &[&str]) {
    let path = cx.read(|cx| desk.read(cx).config_path.clone().unwrap());
    let mut config = Config::load(&path).unwrap();
    config.desk_mut(demo::SHOP).unwrap().repos = order.iter().map(|repo| (*repo).into()).collect();
    // Dummy links exercise C5 overflow without needing additional Git checkouts.
    let shop = config.repo("shop").unwrap().clone();
    for id in order.iter().filter(|id| config.repo(id).is_none()).copied().collect::<Vec<_>>() {
        config.repos.push(hj_desk_core::config::Repo { id: id.into(), path: shop.path.with_file_name(id), forge: None, ..shop.clone() });
    }
    config.save(&path).unwrap();
    frame(cx, handle, |window, cx| desk.update(cx, |desk, cx| desk.refresh(RefreshKind::Reload, window, cx)));
    cx.run_until_parked();
}

fn link_demo_work(cx: &mut TestAppContext, handle: AnyWindowHandle, desk: &Entity<HjDesk>, extra: &[&str]) {
    frame(cx, handle, |window, cx| {
        desk.update(cx, |desk, cx| {
            let snapshot = Arc::make_mut(&mut desk.snapshot);
            let key = TicketKey::parse("ABC-140").unwrap();
            let mail = snapshot.items.iter().find(|item| item.branch == demo::MAIL).unwrap().clone();
            let pay = snapshot.items.iter_mut().find(|item| item.repo == "pay" && item.prs.iter().any(|pr| pr.id == 11)).unwrap();
            if !pay.tickets.contains(&key) {
                pay.tickets.push(key.clone());
            }
            pay.agents.clone_from(&mail.agents);
            let paging = snapshot.items.iter_mut().find(|item| item.branch == demo::PAGING).unwrap();
            assert_eq!(paging.tickets, vec![key.clone()]);
            paging.prs[0].build = None;
            paging.worktree.clone_from(&mail.worktree);
            for repo in extra {
                snapshot.items.push(WorkItem {
                    repo: (*repo).into(),
                    branch: format!("feature/ABC-140-{repo}"),
                    tickets: vec![key.clone()],
                    local: None,
                    remote: None,
                    worktree: None,
                    prs: vec![],
                    agents: vec![],
                    servers: vec![],
                });
            }
            desk.rebuild(window, cx);
        });
    });
}

#[gpui_kit::test]
fn mr4_marks_follow_the_desk_even_when_work_is_filtered(cx: &mut TestAppContext) {
    let (handle, desk) = open_demo_with_refs_visible(cx);
    wait_for_first_snapshot(cx, &desk);
    frame(cx, handle, |window, _| {
        assert!(window.within("work-repo-shop-shop").try_find("repo-mark").is_none());
        assert!(window.within("tickets-row-ABC-140").try_find("tickets-repo-dots").is_none());
    });
    add_repositories(cx, handle, &desk, &["shop", "pay"]);
    frame(cx, handle, |window, cx| {
        for repo in ["shop", "pay"] {
            assert_eq!(window.within(format!("work-repo-{repo}-{repo}")).find("repo-mark").bounds().size, size(px(8.), px(8.)));
        }
        window.press("cmd-f", cx);
        window.input("pay", cx);
    });
    frame(cx, handle, |window, _| {
        assert!(window.try_find("work-repo-shop-shop").is_none());
        assert_eq!(window.within("work-repo-pay-pay").find("repo-mark").bounds().size, size(px(8.), px(8.)));
        window.find("work-item-pay-feature/PAY-22-card-brand");
        window.find("work-local-pay-main");
        assert!(window.try_find("work-section-pay-Worktrees").is_none());
    });
}

#[gpui_kit::test]
fn mr4_ticket_dots_and_pr_chip_spell_out_all_links(cx: &mut TestAppContext) {
    let (handle, desk) = open_demo_with_refs_visible(cx);
    wait_for_first_snapshot(cx, &desk);
    add_repositories(cx, handle, &desk, &["docs", "shop", "pay", "qa"]);
    // Exactly three marks have no overflow; four marks collapse to 2 +2.
    link_demo_work(cx, handle, &desk, &["docs"]);
    frame(cx, handle, |window, _| {
        let row = window.within("tickets-row-ABC-140");
        row.find("tickets-repo-pay");
        assert!(row.try_find("tickets-repo-overflow").is_none());
    });
    link_demo_work(cx, handle, &desk, &["qa"]);
    let branch_lines =
        ["docs: feature/ABC-140-docs".into(), format!("shop: {}", demo::PAGING), "pay: feature/PAY-22-card-brand".into(), "qa: feature/ABC-140-qa".into()];
    frame(cx, handle, |window, cx| {
        let row = window.within("tickets-row-ABC-140");
        let dots = row.find("tickets-repo-dots");
        assert_eq!(dots.label(), Some(branch_lines.join("\n").as_str()));
        let docs = row.find("tickets-repo-docs").bounds();
        let shop = row.find("tickets-repo-shop").bounds();
        assert_eq!(docs.size, size(px(6.), px(6.)));
        assert_eq!(shop.left() - docs.right(), px(4.));
        assert!(row.try_find("tickets-repo-pay").is_none());
        assert_eq!(row.find("tickets-repo-overflow").label(), Some("+2"));
        let agent = row.find("tickets-agent");
        assert_eq!(agent.label(), Some("Agent blocked"));
        assert_eq!(agent.bounds().size, size(px(15.), px(15.)));
        let pr = row.find("tickets-pr");
        assert_eq!(pr.bounds().size.height, px(15.));
        assert!(pr.label().unwrap().starts_with("#11 +1, Failed\nshop: #7 "));
        assert!(pr.label().unwrap().contains("\npay: #11 "));
        assert!(agent.bounds().left() >= dots.bounds().right() && pr.bounds().left() >= agent.bounds().right());
        window.simulate_mouse_move(dots.bounds().center(), cx);
        window.render_frame(cx);
    });
    cx.executor().advance_clock(Duration::from_secs(1));
    cx.run_until_parked();
    frame(cx, handle, |window, cx| {
        for (index, line) in branch_lines.iter().enumerate() {
            assert_eq!(window.find(("linked-tooltip-line", index)).label(), Some(line.as_str()));
        }
        let pr = window.within("tickets-row-ABC-140").find("tickets-pr").bounds();
        window.simulate_mouse_move(pr.center(), cx);
        window.render_frame(cx);
    });
    cx.executor().advance_clock(Duration::from_secs(1));
    cx.run_until_parked();
    frame(cx, handle, |window, _| {
        assert!(window.find(("linked-tooltip-line", 0usize)).label().unwrap().starts_with("shop: #7 "));
        assert!(window.find(("linked-tooltip-line", 1usize)).label().unwrap().starts_with("pay: #11 "));
    });
    frame(cx, handle, |window, cx| {
        // Reorder settings without touching the Snapshot or its ticket links.
        desk.update(cx, |desk, cx| {
            let config = Arc::make_mut(&mut desk.session.as_mut().unwrap().config);
            config.desk_mut(demo::SHOP).unwrap().repos.reverse();
            cx.notify();
        });
        window.render_frame(cx);
        let row = window.within("tickets-row-ABC-140");
        let qa = row.find("tickets-repo-qa").bounds();
        assert_eq!(row.find("tickets-repo-pay").bounds().left() - qa.right(), px(4.));
        assert!(row.try_find("tickets-repo-shop").is_none());
        assert_eq!(row.find("tickets-repo-overflow").label(), Some("+2"));
        let dots = row.find("tickets-repo-dots");
        let reversed = branch_lines.iter().rev().map(String::as_str).collect::<Vec<_>>().join("\n");
        assert_eq!(dots.label(), Some(reversed.as_str()));
        window.simulate_mouse_move(dots.bounds().center(), cx);
        window.render_frame(cx);
    });
    // Advance past GPUI's 500ms tooltip delay without crossing the 1s test settings watcher poll,
    // which would reload the on-disk config and drop the in-memory reversed repo order above.
    cx.executor().advance_clock(Duration::from_millis(600));
    cx.run_until_parked();
    frame(cx, handle, |window, _| {
        for (index, line) in branch_lines.iter().rev().enumerate() {
            assert_eq!(window.find(("linked-tooltip-line", index)).label(), Some(line.as_str()));
        }
    });
}

#[gpui_kit::test]
fn mr4_open_ticket_follows_live_agent_status(cx: &mut TestAppContext) {
    let (handle, desk) = open_demo_with_refs_visible(cx);
    wait_for_first_snapshot(cx, &desk);
    add_repositories(cx, handle, &desk, &["shop", "pay"]);
    let runner = cx.read(|cx| desk.read(cx).session.as_ref().unwrap().backend.demo_runner.as_ref().unwrap().clone());
    const TICKET: &str = "tickets-row-ABC-136";
    frame(cx, handle, |window, cx| window.click(TICKET, cx));
    cx.run_until_parked();
    for (status, expected) in [("blocked", "Agent blocked"), ("working", "Agent working"), ("done", "Agent done")] {
        if status != "blocked" {
            runner.emit(serde_json::json!({"method":"event","params":{
                "type":"status","terminal":"demo-agent","data":{"status":{"app":"pi","state":status}}
            }}));
            cx.run_until_parked();
        }
        frame(cx, handle, |window, _| {
            assert_eq!(window.find(TICKET).selected(), Some(true));
            assert_eq!(window.within(TICKET).find("tickets-agent").label(), Some(expected));
            assert_eq!(window.within(format!("detail-work-shop-{}", demo::MAIL)).find("detail-work-agent").label(), Some(expected));
            assert!(window.try_find("detail-comment-1").is_some(), "the open Ticket thread stays in place");
        });
    }
}

#[gpui_kit::test]
fn mr4_linked_work_reveals_the_branch_and_moves_the_graph(cx: &mut TestAppContext) {
    let (handle, desk) = open_demo_with_refs_visible(cx);
    wait_for_first_snapshot(cx, &desk);
    add_repositories(cx, handle, &desk, &["shop", "pay"]);
    link_demo_work(cx, handle, &desk, &[]);
    frame(cx, handle, |window, cx| window.click("tickets-row-ABC-140", cx));
    cx.run_until_parked();
    frame(cx, handle, |window, cx| {
        assert_eq!(window.find("graph-repository").label(), Some("shop"));
        let shop = window.within(format!("detail-work-shop-{}", demo::PAGING));
        assert_eq!(shop.find("repo-mark").bounds().size, size(px(8.), px(8.)));
        assert_eq!(shop.find("detail-work-tree").label(), Some("Worktree"));
        assert!(shop.find("detail-work-pr").label().unwrap().starts_with("#7, Approved"));
        let pay_id = "detail-work-pay-feature/PAY-22-card-brand";
        assert_eq!(window.find(pay_id).label(), Some("pay: feature/PAY-22-card-brand"));
        let pay = window.within(pay_id);
        pay.find("detail-work-repo");
        assert!(pay.find("detail-work-pr").label().unwrap().starts_with("#11, Failed"));
        assert_eq!(pay.find("detail-work-agent").label(), Some("Agent blocked"));
        window.click(pay_id, cx);
    });
    cx.run_until_parked();
    frame(cx, handle, |window, _| {
        assert_eq!(window.find("toolbar-repo").label(), Some("Repository pay"));
        assert_eq!(window.find("graph-repository").label(), Some("pay"));
        assert_eq!(window.find("work-item-pay-feature/PAY-22-card-brand").selected(), Some(true));
    });
}

#[gpui_kit::test]
fn mr8_work_keys_and_option_chevrons_navigate_and_fold_siblings(cx: &mut TestAppContext) {
    let (handle, desk) = open_demo_with_refs_visible(cx);
    wait_for_first_snapshot(cx, &desk);
    let option = Modifiers { alt: true, ..Modifiers::default() };
    frame(cx, handle, |window, cx| {
        window.click(format!("work-item-shop-{}", demo::PAGING), cx);
        window.press("alt-up", cx);
        window.render_frame(cx);
        assert_eq!(window.find(format!("work-item-shop-{}", demo::PAGING)).selected(), Some(true), "Option arrows do not jump in a one-repo Desk");
    });
    add_repositories(cx, handle, &desk, &["shop", "pay"]);
    frame(cx, handle, |window, cx| {
        let last = window
            .within("work-list")
            .find_all_by_role(Role::ListItem)
            .into_iter()
            .max_by(|a, b| a.bounds().top().partial_cmp(&b.bounds().top()).unwrap())
            .unwrap()
            .path()
            .last()
            .unwrap()
            .clone();
        window.press("cmd-2", cx);
        window.press("cmd-down", cx);
        window.render_frame(cx);
        assert_eq!(window.find(last).selected(), Some(true));
        window.press("cmd-up", cx);
        window.render_frame(cx);
        assert_eq!(window.find("work-repo-shop-shop").selected(), Some(true));
        window.press("alt-down", cx);
        window.render_frame(cx);
        assert_eq!(window.find("work-repo-pay-pay").selected(), Some(true));
        window.press("alt-up", cx);
        window.render_frame(cx);
        assert_eq!(window.find("work-repo-shop-shop").selected(), Some(true));
        for expanded in [false, true] {
            window.within("work-repo-shop-shop").click_with_modifiers("work-repo-chevron", option, cx);
            window.render_frame(cx);
            for id in ["work-repo-shop-shop", "work-repo-pay-pay"] {
                assert_eq!(window.find(id).expanded(), Some(expanded));
            }
        }
        for expanded in [false, true] {
            window.within("work-section-shop-Local").click_with_modifiers("work-section-chevron", option, cx);
            window.render_frame(cx);
            for section in ["Local", "Remote", "Stashes", "Tags"] {
                assert_eq!(window.find(format!("work-section-shop-{section}")).expanded(), Some(expanded));
            }
            assert_eq!(window.find("work-section-pay-Local").expanded(), Some(true));
        }
    });
}
