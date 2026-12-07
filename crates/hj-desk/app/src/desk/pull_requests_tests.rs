use super::super::*;
use super::ROW;
use crate::model::{PrGroup, PrListRow, RepoData};
use crate::tests::{open_demo, wait_for_first_snapshot};
use gpui_kit::{AnyWindowHandle, ScrollDelta, TestAppContext, point, test::TestWindowExt as _};
use hj_desk_core::forge::{PullRequest, ReviewState, Reviewer};

fn pr(id: u64, state: PrState, user: Option<&str>, updated_at: Option<i64>) -> PullRequest {
    PullRequest {
        id,
        title: format!("ABC-{id} Refine checkout"),
        source: format!("feature/ABC-{id}-checkout"),
        target: "main".into(),
        state,
        url: format!("https://example.test/pull-requests/{id}"),
        author: "Demo".into(),
        author_id: user.map(str::to_owned),
        description: String::new(),
        reviewers: Vec::new(),
        approvals: 0,
        comments: 0,
        build: None,
        merged_at: None,
        updated_at,
    }
}

#[test]
fn groups_multiple_repositories_by_forge_account_and_activity() {
    let mut unapproved = pr(11, PrState::Open, Some("other"), None);
    unapproved.reviewers.push(Reviewer { name: "Someone".into(), account_id: Some("bb-me".into()), state: Some(ReviewState::ChangesRequested) });
    let mut approved = pr(40, PrState::Open, Some("other"), None);
    approved.reviewers.push(Reviewer { name: "Demo".into(), account_id: Some("bb-me".into()), state: Some(ReviewState::Approved) });
    let snapshot = Snapshot {
        repos: vec![
            RepoData {
                id: "shop".into(),
                forge_account: Some("gh-me".into()),
                prs: vec![
                    pr(1, PrState::Open, Some("gh-me"), Some(20)),
                    pr(30, PrState::Draft, Some("gh-me"), Some(10)),
                    pr(20, PrState::Open, None, None), // Same display name, no matching Forge account.
                    pr(8, PrState::Merged, Some("gh-me"), Some(30)),
                ],
                ..Default::default()
            },
            RepoData {
                id: "pay".into(),
                forge_account: Some("bb-me".into()),
                prs: vec![pr(1, PrState::Draft, Some("bb-me"), Some(25)), unapproved, approved],
                ..Default::default()
            },
            RepoData { id: "other-desk".into(), prs: vec![pr(50, PrState::Open, None, None)], ..Default::default() },
        ],
        ..Default::default()
    };
    let rows = |ui: &UiState| model::pull_request_rows(&snapshot, ui, |id| id != "other-desk");
    let labels = |rows: &[PrListRow]| {
        rows.iter()
            .map(|row| match row {
                PrListRow::Group(group, count) => format!("{} {count}", group.label()),
                PrListRow::PullRequest(row) => {
                    let (repo, pr) = row.data(&snapshot);
                    format!("{} #{}", repo.id, pr.id)
                }
            })
            .collect::<Vec<_>>()
    };
    let mut ui = UiState::default();
    ui.collapsed_repos.insert("pay".into()); // A Work-only fold cannot hide the Desk's PRs.
    let list = rows(&ui);
    assert_eq!((list.open, list.total), (6, 7));
    assert_eq!(
        labels(&list.rows),
        ["Yours 3", "pay #1", "shop #1", "shop #30", "Review requested 1", "pay #11", "Others 2", "pay #40", "shop #20", "Recently closed 1"]
    );
    assert!(matches!(list.rows.last(), Some(PrListRow::Group(PrGroup::RecentlyClosed, 1))));
    ui.pr_closed_expanded = true;
    assert_eq!(labels(&rows(&ui).rows).last().unwrap(), "shop #8");
    ui.filter = "PAY checkout #1".into();
    assert_eq!(labels(&rows(&ui).rows), ["Yours 1", "pay #1", "Review requested 1", "pay #11"]);
    ui.filter = "main refine #40".into();
    assert_eq!(labels(&rows(&ui).rows), ["Others 1", "pay #40"]);
}

fn frame(cx: &mut TestAppContext, handle: AnyWindowHandle, f: impl FnOnce(&mut Window, &mut App)) {
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        f(window, cx);
    })
    .unwrap();
}

fn switch(window: &mut Window, cx: &mut App, name: &str) {
    let mut tabs = window.within("desk-tabs");
    let id = crate::tests::find_desk_tab(&tabs, name).path().last().unwrap().clone();
    tabs.click(id, cx);
}

fn click_menu_item(window: &mut Window, cx: &mut App, label: &str) {
    let mut popup = window.within("popup-menu");
    let id = popup.find_by_label(label).path().last().unwrap().clone();
    popup.click(id, cx);
}

fn replace_demo_pr_link(desk: &mut HjDesk, source: &str, title: &str, cx: &mut Context<HjDesk>) {
    let snapshot = Arc::make_mut(&mut desk.snapshot);
    let repo = snapshot.repos.iter_mut().find(|repo| repo.id == "shop").unwrap();
    let pr = repo.prs.iter_mut().find(|pr| pr.id == 7).unwrap();
    pr.source = source.into();
    pr.title = title.into();
    let env = snapshot.envs.iter().find(|env| env.id == "shop").unwrap();
    snapshot.items.retain(|item| item.repo != "shop");
    snapshot.items.extend(hj_desk_core::workitem::build("shop", &repo.branches, &env.worktrees, &repo.prs, &snapshot.terminals));
    desk.rebuild_pull_requests();
    cx.notify();
}

#[gpui_kit::test]
fn ticket_pr_cross_navigation_does_not_scan_links_when_detail_repaints(cx: &mut TestAppContext) {
    let (handle, desk) = open_demo(cx);
    wait_for_first_snapshot(cx, &desk);
    let mut scans = Vec::new();
    for (row, control) in [("tickets-row-ABC-134", "detail-start-work"), ("pr-shop-7", "detail-pr-approve")] {
        frame(cx, handle, |window, cx| window.click(row, cx));
        cx.run_until_parked();
        let before = action::cross_link_scans();
        frame(cx, handle, |window, cx| {
            window.find(control);
            for _ in 0..3 {
                desk.update(cx, |_, cx| cx.notify());
                window.render_frame(cx);
            }
        });
        scans.push((row, action::cross_link_scans() - before));
    }
    assert_eq!(scans, [("tickets-row-ABC-134", 0), ("pr-shop-7", 0)], "Detail repaint must not look up context-menu links");
    let before = action::cross_link_scans();
    frame(cx, handle, |window, cx| window.right_click("pr-shop-7", cx));
    cx.run_until_parked();
    frame(cx, handle, |window, _| {
        window.within("popup-menu").find_by_label("View Ticket (ABC-140)");
    });
    assert!(action::cross_link_scans() > before, "the counter must observe actual context-menu link searches");
}

#[gpui_kit::test]
fn ticket_pr_cross_navigation_uses_the_tracker_of_an_unrouted_ticket_row(cx: &mut TestAppContext) {
    use hj_desk_core::{
        config::{DeskTracker, Tracker},
        fixture,
    };

    let (mut config, mut backend) = crate::demo::build().unwrap();
    let shop = config.desk_mut(crate::demo::SHOP).unwrap();
    shop.trackers.push(DeskTracker::new("linear", Tracker::Linear { workspace: "demo".into() }));
    shop.views[0].query = "XYZ-12".into();
    let reconnect = backend.reconnect.clone();
    backend.reconnect = Arc::new(move |config| {
        let mut backend = reconnect(config);
        let jira = fixture::Tickets::new(vec![fixture::ticket("XYZ-12", "Visible Jira Ticket", "Open", None)]);
        backend.trackers.connect_tracker(crate::demo::SHOP, "jira", Ok(Arc::new(jira)));
        backend.trackers.connect_tracker(crate::demo::SHOP, "linear", Ok(Arc::new(fixture::Tickets::default())));
        backend
    });
    let (handle, desk) = super::super::cache_tests::open_with(cx, config, backend, std::time::Duration::ZERO);
    wait_for_first_snapshot(cx, &desk);
    frame(cx, handle, |_, cx| {
        desk.update(cx, |desk, cx| {
            let key = TicketKey::parse("XYZ-12").unwrap();
            assert!(desk.session.as_ref().unwrap().backend.trackers.source_for_ticket(&key, None).is_err());
            replace_demo_pr_link(desk, "docs/guide", "XYZ-12 Update guide", cx);
        });
    });
    frame(cx, handle, |window, cx| window.right_click("tickets-row-XYZ-12", cx));
    cx.run_until_parked();
    frame(cx, handle, |window, cx| click_menu_item(window, cx, "View PR"));
    cx.run_until_parked();
    frame(cx, handle, |window, cx| {
        assert_eq!(window.find("detail-pr-title").label(), Some("XYZ-12 Update guide"));
        window.right_click("pr-shop-7", cx);
    });
    cx.run_until_parked();
    frame(cx, handle, |window, cx| click_menu_item(window, cx, "View Ticket (XYZ-12)"));
    cx.run_until_parked();
    frame(cx, handle, |window, _| {
        assert_eq!(window.find("detail-ticket-title").label(), Some("Visible Jira Ticket"));
        assert_eq!(window.find("tickets-row-XYZ-12").selected(), Some(true));
    });
}

#[gpui_kit::test]
fn ticket_pr_cross_navigation_opens_detail_and_reveals_both_rows_without_a_browser(cx: &mut TestAppContext) {
    let (handle, desk) = open_demo(cx);
    wait_for_first_snapshot(cx, &desk);
    frame(cx, handle, |window, cx| switch(window, cx, "Pay"));
    cx.run_until_parked();
    let runner = cx.read(|cx| desk.read(cx).session.as_ref().unwrap().backend.demo_runner.as_ref().unwrap().clone());
    let first_command = runner.commands().len();
    frame(cx, handle, |window, cx| window.right_click("tickets-row-PAY-21", cx));
    cx.run_until_parked();
    frame(cx, handle, |window, cx| {
        window.within("popup-menu").find_by_label("Open #12 in browser");
        click_menu_item(window, cx, "View PR");
    });
    cx.run_until_parked();
    frame(cx, handle, |window, cx| {
        assert_eq!(window.find("detail-title").label(), Some("Pull request #12"));
        assert_eq!(window.find("detail-pr-title").label(), Some("PAY-21 Retry refund webhooks safely"));
        assert_eq!(window.find("pr-pay-12").selected(), Some(true));
        window.right_click("pr-pay-12", cx);
    });
    cx.run_until_parked();
    frame(cx, handle, |window, cx| click_menu_item(window, cx, "View Ticket (PAY-21)"));
    cx.run_until_parked();
    frame(cx, handle, |window, _| {
        assert_eq!(window.find("detail-ticket-title").label(), Some("Refund webhook retries forever"));
        assert_eq!(window.find("tickets-row-PAY-21").selected(), Some(true));
    });
    assert!(!runner.commands()[first_command..].iter().any(|cmd| cmd.program == "open"));
}

#[gpui_kit::test]
fn ticket_pr_cross_navigation_is_absent_in_unlinked_context_menus(cx: &mut TestAppContext) {
    let (handle, desk) = open_demo(cx);
    wait_for_first_snapshot(cx, &desk);
    frame(cx, handle, |window, cx| window.right_click("tickets-row-ABC-134", cx));
    cx.run_until_parked();
    frame(cx, handle, |window, cx| {
        let popup = window.within("popup-menu");
        popup.find_by_label("Open in browser");
        assert!(!popup.elements().iter().any(|item| item.label().is_some_and(|label| label.starts_with("View PR"))));
        window.press("escape", cx);
        desk.update(cx, |desk, cx| replace_demo_pr_link(desk, "docs/guide", "Update guide", cx));
    });
    cx.run_until_parked();
    frame(cx, handle, |window, cx| window.right_click("pr-shop-7", cx));
    cx.run_until_parked();
    frame(cx, handle, |window, _| {
        let popup = window.within("popup-menu");
        popup.find_by_label("Open in browser");
        assert!(!popup.elements().iter().any(|item| item.label().is_some_and(|label| label.starts_with("View Ticket"))));
    });
}

#[gpui_kit::test]
fn pull_requests_are_below_work_and_restore_height_and_collapse_per_desk(cx: &mut TestAppContext) {
    let (handle, desk) = open_demo(cx);
    wait_for_first_snapshot(cx, &desk);
    let mut resized = px(0.);
    frame(cx, handle, |window, cx| {
        let work = window.find("work-pane").bounds();
        let pulls = window.find("pull-requests-pane").bounds();
        let trees = window.find("worktrees-pane").bounds();
        assert_eq!(work.bottom(), trees.top());
        assert_eq!(trees.bottom(), pulls.top());
        let x = pulls.center().x;
        window.drag(point(x, pulls.top()), point(x, pulls.top() - px(48.)), cx);
        window.render_frame(cx);
        resized = window.find("pull-requests-pane").bounds().size.height;
        assert!(resized > pulls.size.height);
        switch(window, cx, "Pay");
    });
    cx.run_until_parked();
    frame(cx, handle, |window, cx| {
        assert_ne!(window.find("pull-requests-pane").bounds().size.height, resized);
        window.click("pull-requests-collapse", cx);
        window.render_frame(cx);
        assert_eq!(window.find("pull-requests-pane").bounds().size.height, px(32.));
        switch(window, cx, "Shop");
    });
    cx.run_until_parked();
    frame(cx, handle, |window, cx| {
        assert_eq!(window.find("pull-requests-pane").bounds().size.height, resized);
        switch(window, cx, "Pay");
    });
    cx.run_until_parked();
    frame(cx, handle, |window, _| {
        assert_eq!(window.find("pull-requests-pane").bounds().size.height, px(32.));
        assert_eq!(window.find("pull-requests-collapse").label(), Some("Expand Pull requests"));
    });
}

#[gpui_kit::test]
fn worktrees_disclosure_resizes_and_restores_each_desks_height_and_focus(cx: &mut TestAppContext) {
    let (handle, desk) = open_demo(cx);
    wait_for_first_snapshot(cx, &desk);
    let mut resized = px(0.);
    frame(cx, handle, |window, cx| {
        let pane = window.find("worktrees-pane");
        assert_eq!(pane.role(), Some(gpui_kit::Role::Group));
        assert_eq!(pane.bounds().size.height, px(32.));
        let toggle = window.find("worktrees-collapse");
        assert_eq!(toggle.role(), Some(gpui_kit::Role::Button));
        assert_eq!(toggle.label(), Some("Expand Worktrees"));
        assert_eq!(toggle.expanded(), Some(false));
        window.find("worktrees-header");
        assert_eq!(window.find("worktrees-count").label(), Some("3"));
        assert!(window.try_find("worktrees-list").is_none());
        let pr_height = window.find("pull-requests-pane").bounds().size.height;
        window.click("worktrees-collapse", cx);
        window.render_frame(cx);
        assert_eq!(window.find("worktrees-collapse").expanded(), Some(true));
        assert_eq!(window.find("pull-requests-pane").bounds().size.height, pr_height);
        let trees = window.find("worktrees-pane").bounds();
        assert_eq!(trees.size.height, px(152.));
        let split = point(trees.center().x, trees.top());
        window.drag(split, point(split.x, split.y - px(32.)), cx);
        window.render_frame(cx);
        resized = window.find("worktrees-pane").bounds().size.height;
        assert!(resized > px(152.));
        desk.read(cx).worktrees.collapse_focus.clone().focus(window, cx);
        window.press("tab", cx);
        assert_eq!(window.find("worktrees-list").focused(), Some(true));
        let trees = window.find("worktrees-pane").bounds();
        let split = point(trees.center().x, trees.top());
        window.drag(split, point(split.x, trees.bottom() - px(10.)), cx);
        window.render_frame(cx);
        assert_eq!(window.find("worktrees-pane").bounds().size.height, px(32.));
        let toggle = window.find("worktrees-collapse");
        assert_eq!(toggle.expanded(), Some(false));
        assert_eq!(toggle.focused(), Some(true));
        assert!(window.try_find("worktrees-list").is_none());
        switch(window, cx, "Pay");
    });
    cx.run_until_parked();
    frame(cx, handle, |window, cx| {
        assert_eq!(window.find("worktrees-collapse").expanded(), Some(false));
        window.click("worktrees-collapse", cx);
        window.render_frame(cx);
        assert_eq!(window.find("worktrees-pane").bounds().size.height, px(152.));
        switch(window, cx, "Shop");
    });
    cx.run_until_parked();
    frame(cx, handle, |window, cx| {
        assert_eq!(window.find("worktrees-collapse").expanded(), Some(false));
        window.click("worktrees-collapse", cx);
        window.render_frame(cx);
        assert_eq!(window.find("worktrees-pane").bounds().size.height, resized);
        switch(window, cx, "Pay");
    });
    cx.run_until_parked();
    frame(cx, handle, |window, _| assert_eq!(window.find("worktrees-collapse").expanded(), Some(true)));
}

#[gpui_kit::test]
fn tickets_at_minimum_height_leave_the_boundary_to_the_splitter(cx: &mut TestAppContext) {
    let (handle, desk) = open_demo(cx);
    wait_for_first_snapshot(cx, &desk);
    frame(cx, handle, |window, cx| {
        let tickets = window.find("tickets-pane").bounds();
        window.find("tickets-header-rule");
        let split = point(tickets.center().x, tickets.bottom());
        window.drag(split, point(split.x, tickets.top() + px(5.)), cx);
    });
    cx.run_until_parked();
    frame(cx, handle, |window, _| {
        assert_eq!(window.find("tickets-pane").bounds(), window.find("tickets-header").bounds());
        assert!(window.try_find("tickets-header-rule").is_none(), "the Tickets/Work splitter already paints here");
    });
}

#[gpui_kit::test]
fn pull_request_selection_routes_detail_menu_and_active_repository(cx: &mut TestAppContext) {
    let (handle, desk) = open_demo(cx);
    wait_for_first_snapshot(cx, &desk);
    frame(cx, handle, |window, _| {
        let row = window.within("pr-shop-7");
        assert!(row.try_find("repo-mark").is_none());
    });
    let path = cx.read(|cx| desk.read(cx).config_path.clone().unwrap());
    let mut config = Config::load(&path).unwrap();
    config.desk_mut(demo::SHOP).unwrap().repos.push("pay".into());
    config.save(&path).unwrap();
    frame(cx, handle, |window, cx| desk.update(cx, |desk, cx| desk.refresh(RefreshKind::Reload, window, cx)));
    cx.run_until_parked();
    frame(cx, handle, |window, cx| {
        assert_eq!(window.find("toolbar-repo").label(), Some("Repository shop"));
        assert_eq!(window.find("pr-pay-12").bounds().size.height, px(ROW));
        let tag = window.within("pr-pay-12").find("pr-repository").bounds();
        let mark = window.within("pr-pay-12").find("repo-mark").bounds();
        assert_eq!(mark.size, size(px(8.), px(8.)));
        assert!(tag.contains(&mark.center()) && tag.right() > mark.right());
        window.click("pr-pay-12", cx);
    });
    cx.run_until_parked();
    frame(cx, handle, |window, cx| {
        assert_eq!(window.find("toolbar-repo").label(), Some("Repository pay"));
        assert_eq!(window.find("graph-repository").label(), Some("pay"));
        assert_eq!(window.find("detail-title").label(), Some("Pull request #12"));
        window.right_click("pr-pay-12", cx);
    });
    cx.run_until_parked();
    frame(cx, handle, |window, cx| {
        window.within("popup-menu").find_by_label("Open in browser");
        window.press("escape", cx);
    });
    cx.run_until_parked();
    frame(cx, handle, |window, cx| {
        window.click("pr-pay-12", cx);
        window.press("enter", cx);
    });
    cx.run_until_parked();
    frame(cx, handle, |window, cx| {
        window.within("popup-menu").find_by_label("Open in browser");
        window.press("escape", cx);
    });
    cx.run_until_parked();
    frame(cx, handle, |window, cx| {
        assert!(window.try_find("pr-shop-6").is_none());
        window.scroll("pr-list", ScrollDelta::Pixels(point(px(0.), px(-500.))), cx);
    });
    cx.run_until_parked();
    frame(cx, handle, |window, cx| window.click("pr-group-Recently closed", cx));
    cx.run_until_parked();
    frame(cx, handle, |window, cx| window.scroll("pr-list", ScrollDelta::Pixels(point(px(0.), px(-500.))), cx));
    cx.run_until_parked();
    frame(cx, handle, |window, _| {
        window.find("pr-shop-6");
    });
}

#[gpui_kit::test]
fn desk_filter_omits_non_matching_repositories_without_moving_active_repository(cx: &mut TestAppContext) {
    let (handle, desk) = open_demo(cx);
    wait_for_first_snapshot(cx, &desk);
    let path = cx.read(|cx| desk.read(cx).config_path.clone().unwrap());
    let mut config = Config::load(&path).unwrap();
    config.desk_mut(demo::SHOP).unwrap().repos.push("pay".into());
    config.save(&path).unwrap();
    frame(cx, handle, |window, cx| desk.update(cx, |desk, cx| desk.refresh(RefreshKind::Reload, window, cx)));
    cx.run_until_parked();
    frame(cx, handle, |window, cx| {
        window.click("desk-filter", cx);
        window.input("pay", cx);
    });
    frame(cx, handle, |window, cx| {
        assert!(window.try_find("work-repo-shop-shop").is_none());
        window.find("work-repo-pay-pay");
        window.find("pr-pay-12");
        assert!(window.try_find("pr-shop-7").is_none());
        assert_eq!(window.find("toolbar-repo").label(), Some("Repository shop"));
        assert_eq!(window.find("graph-repository").label(), Some("shop"));
        window.click("pr-pay-12", cx);
    });
    cx.run_until_parked();
    frame(cx, handle, |window, cx| {
        assert_eq!(window.find("toolbar-repo").label(), Some("Repository pay"));
        assert_eq!(window.find("graph-repository").label(), Some("pay"));
        desk.update(cx, |desk, cx| desk.filter.update(cx, |input, cx| input.replace_all("no-such-work", window, cx)));
    });
    frame(cx, handle, |window, _| {
        assert_eq!(window.find("work-empty").label(), Some("No work matches “no-such-work”"));
        assert!(window.try_find("work-connect").is_none());
        assert_eq!(window.find("graph-repository").label(), Some("pay"));
    });
}

#[gpui_kit::test]
fn desk_filter_reports_no_matching_pull_requests_when_only_closed_requests_exist(cx: &mut TestAppContext) {
    let (handle, desk) = open_demo(cx);
    wait_for_first_snapshot(cx, &desk);
    frame(cx, handle, |window, cx| {
        desk.update(cx, |desk, cx| {
            let repo = Arc::make_mut(&mut desk.snapshot).repos.iter_mut().find(|repo| repo.id == "shop").unwrap();
            repo.prs.retain(|pr| pr.state == PrState::Merged);
            assert_eq!(repo.prs.len(), 1);
            desk.rebuild_pull_requests();
            cx.notify();
        });
        window.click("desk-filter", cx);
        window.input("no-such-request", cx);
    });
    frame(cx, handle, |window, cx| {
        assert_eq!(window.find("pr-empty").label(), Some("No pull requests match “no-such-request”"));
        window.click("pr-clear-filter", cx);
    });
    frame(cx, handle, |window, _| {
        assert_eq!(window.find("pr-empty").label(), Some("No open pull requests"));
        window.find("pr-group-Recently closed");
    });
}

#[gpui_kit::test]
fn pull_requests_show_loading_stale_empty_and_connect_states(cx: &mut TestAppContext) {
    let (config, backend) = demo::build().unwrap();
    let (handle, desk) = cache_tests::open_with(cx, config, backend, Duration::from_secs(1));
    let mut height = px(0.);
    frame(cx, handle, |window, _| {
        assert_eq!(window.find("pr-loading").label(), Some("Loading pull requests"));
        height = window.find("pull-requests-pane").bounds().size.height;
    });
    cx.executor().advance_clock(Duration::from_secs(1));
    wait_for_first_snapshot(cx, &desk);
    frame(cx, handle, |window, cx| {
        assert_eq!(window.find("pull-requests-pane").bounds().size.height, height);
        window.find("pr-shop-7");
        desk.update(cx, |desk, cx| {
            let snapshot = Arc::make_mut(&mut desk.snapshot);
            snapshot.repos.iter_mut().find(|repo| repo.id == "shop").unwrap().pr_error = Some("Forge unavailable".into());
            desk.rebuild_pull_requests();
            cx.notify();
        });
    });
    frame(cx, handle, |window, cx| {
        window.find("pr-stale");
        window.find("pr-shop-7");
        desk.update(cx, |desk, cx| {
            let snapshot = Arc::make_mut(&mut desk.snapshot);
            let repo = snapshot.repos.iter_mut().find(|repo| repo.id == "shop").unwrap();
            repo.prs.retain(|pr| pr.state == PrState::Merged);
            repo.pr_error = None;
            desk.rebuild_pull_requests();
            cx.notify();
        });
    });
    frame(cx, handle, |window, _| {
        assert_eq!(window.find("pr-empty").label(), Some("No open pull requests"));
        assert_eq!(window.find("pr-group-Recently closed").expanded(), Some(false));
        assert!(window.try_find("pr-stale").is_none());
    });
    let path = cx.read(|cx| desk.read(cx).config_path.clone().unwrap());
    let mut config = Config::load(&path).unwrap();
    config.repos.iter_mut().find(|repo| repo.id == "shop").unwrap().forge = None;
    config.save(&path).unwrap();
    frame(cx, handle, |window, cx| desk.update(cx, |desk, cx| desk.refresh(RefreshKind::Reload, window, cx)));
    cx.run_until_parked();
    frame(cx, handle, |window, cx| {
        window.find("pr-connect-row");
        window.click("pr-connect", cx);
    });
    cx.run_until_parked();
    frame(cx, handle, |window, _| {
        window.find("settings-connections-repos");
    });
}
