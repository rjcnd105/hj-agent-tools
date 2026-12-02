use super::*;
use crate::tests::{open_demo_with_refs_visible, wait_for_first_snapshot};
use gpui_kit::{AnyWindowHandle, TestAppContext, test::TestWindowExt as _};
use hj_desk_core::{git::git, run::Runner as _};

const PAY_BRANCH: &str = "feature/PAY-22-card-brand";

#[test]
fn graph_ticket_lookup_stops_at_the_first_match_in_its_repository() {
    let key = TicketKey::parse("ABC-1").unwrap();
    let pay = WorkItem {
        repo: "pay".into(),
        branch: "feature/ABC-1-review".into(),
        tickets: vec![key.clone()],
        local: None,
        remote: None,
        worktree: None,
        prs: vec![],
        agents: vec![],
        servers: vec![],
    };
    let shop = WorkItem { repo: "shop".into(), ..pay.clone() };
    let mut visited = 0;
    let items = [&shop, &pay].into_iter().chain(std::iter::repeat_n(&pay, 9_998)).inspect(|_| visited += 1);
    assert_eq!(first_ticket_item_in_repo(items, "pay", &key), Some(&pay));
    assert_eq!(visited, 2, "repaint must not visit items after the first matching branch");
}

fn frame(cx: &mut TestAppContext, handle: AnyWindowHandle, test: impl FnOnce(&mut Window, &mut App)) {
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        test(window, cx);
    })
    .unwrap();
}

fn multi_repo_desk(cx: &mut TestAppContext) -> (AnyWindowHandle, Entity<HjDesk>) {
    let (handle, desk) = open_demo_with_refs_visible(cx);
    wait_for_first_snapshot(cx, &desk);
    let path = cx.read(|cx| desk.read(cx).config_path.clone().unwrap());
    let mut config = Config::load(&path).unwrap();
    config.desk_mut(demo::SHOP).unwrap().repos = vec!["shop".into(), "pay".into()];
    config.save(&path).unwrap();
    frame(cx, handle, |window, cx| desk.update(cx, |desk, cx| desk.refresh(RefreshKind::Reload, window, cx)));
    cx.run_until_parked();
    (handle, desk)
}

fn active(window: &mut Window, repo: &str) {
    assert_eq!(window.find("toolbar-repo").label(), Some(format!("Repository {repo}").as_str()));
    assert_eq!(window.find("graph-repository").label(), Some(repo));
}

fn click(cx: &mut TestAppContext, handle: AnyWindowHandle, id: &str) {
    frame(cx, handle, |window, cx| window.click(id.to_owned(), cx));
    cx.run_until_parked();
}

fn switch(cx: &mut TestAppContext, handle: AnyWindowHandle, name: &str) {
    frame(cx, handle, |window, cx| {
        let mut tabs = window.within("desk-tabs");
        let id = crate::tests::find_desk_tab(&tabs, name).path().last().unwrap().clone();
        tabs.click(id, cx);
    });
    cx.run_until_parked();
}

#[gpui_kit::test]
fn toolbar_and_graph_name_one_repository_after_every_selection(cx: &mut TestAppContext) {
    let (handle, _) = multi_repo_desk(cx);
    frame(cx, handle, |window, _| active(window, "shop"));
    click(cx, handle, &format!("work-item-pay-{PAY_BRANCH}"));
    frame(cx, handle, |window, _| active(window, "pay"));
    click(cx, handle, "detail-linked-ticket-PAY-22");
    frame(cx, handle, |window, _| active(window, "pay"));
    click(cx, handle, &format!("work-item-shop-{}", demo::MAIL));
    frame(cx, handle, |window, _| active(window, "shop"));
    click(cx, handle, "tickets-row-PAY-22");
    frame(cx, handle, |window, _| active(window, "pay"));
    click(cx, handle, "tickets-row-PAY-21");
    frame(cx, handle, |window, _| active(window, "pay"));
    switch(cx, handle, "Pay");
    frame(cx, handle, |window, _| active(window, "pay"));
    switch(cx, handle, "Shop");
    frame(cx, handle, |window, _| active(window, "pay"));
}

#[gpui_kit::test]
fn a_toolbar_pick_gives_way_to_a_selection_in_another_repository(cx: &mut TestAppContext) {
    let (handle, _) = multi_repo_desk(cx);
    frame(cx, handle, |window, cx| {
        window.click("toolbar-repo", cx);
        window.render_frame(cx);
        let mut popup = window.within("popup-menu");
        let id = popup.find_by_label("pay").path().last().unwrap().clone();
        popup.click(id, cx);
    });
    cx.run_until_parked();
    frame(cx, handle, |window, _| active(window, "pay"));
    click(cx, handle, &format!("work-item-shop-{}", demo::MAIL));
    frame(cx, handle, |window, _| active(window, "shop"));
}

#[gpui_kit::test]
fn pull_runs_in_the_repository_the_graph_shows(cx: &mut TestAppContext) {
    let (handle, desk) = multi_repo_desk(cx);
    let (runner, pay) = cx.read(|cx| {
        let session = desk.read(cx).session.as_ref().unwrap();
        (session.backend.demo_runner.as_ref().unwrap().clone(), session.config.repo("pay").unwrap().path.clone())
    });
    let origin = pay.with_file_name("origin.git");
    runner.run(&git(&pay).args(["remote", "add", "origin", origin.to_str().unwrap()])).unwrap().ok().unwrap();
    runner.run(&git(&pay).args(["fetch", "origin"])).unwrap().ok().unwrap();
    runner.run(&git(&pay).args(["branch", "--set-upstream-to=origin/main", "main"])).unwrap().ok().unwrap();
    frame(cx, handle, |window, cx| desk.update(cx, |desk, cx| desk.refresh(RefreshKind::Keep, window, cx)));
    cx.run_until_parked();
    click(cx, handle, "tickets-row-PAY-22");
    frame(cx, handle, |window, _| active(window, "pay"));
    click(cx, handle, "toolbar-pull");
    let commands = runner.commands();
    let pull = commands.iter().find(|cmd| cmd.program == "git" && cmd.args.get(2).is_some_and(|arg| arg == "pull")).expect("toolbar ran git pull");
    assert_eq!(pull.args[1], pay.to_str().unwrap());
}
