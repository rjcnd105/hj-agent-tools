use super::*;
use crate::demo::{PAY, SHOP};
use crate::model::RefreshKind;
use crate::tests::{open_demo, wait_for_first_snapshot};
use gpui_kit::{AnyWindowHandle, Entity, ScrollDelta, TestAppContext, component::WindowExt as _, test::TestWindowExt as _};
use std::time::Duration;

fn frame<R>(cx: &mut TestAppContext, handle: AnyWindowHandle, f: impl FnOnce(&mut Window, &mut App) -> R) -> R {
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        f(window, cx)
    })
    .unwrap()
}

#[test]
fn mr4_grouping_visits_each_link_once_per_paint() {
    let items: Vec<_> = (0..100)
        .rev()
        .map(|n| WorkItem {
            repo: format!("repo-{n}"),
            branch: "fix".into(),
            tickets: vec![],
            local: None,
            remote: None,
            worktree: None,
            prs: vec![],
            agents: vec![],
            servers: vec![],
        })
        .collect();
    let ordinals: HashMap<_, _> = items.iter().rev().enumerate().map(|(ordinal, item)| (item.repo.as_str(), ordinal)).collect();
    for _ in 0..5 {
        let mut visits = 0;
        let groups = ordered_ticket_links(items.iter().inspect(|_| visits += 1), &ordinals);
        assert_eq!(visits, items.len());
        assert!(groups.iter().map(|(repo, _)| *repo).eq(items.iter().rev().map(|item| item.repo.as_str())));
    }
}

fn demo(cx: &mut TestAppContext) -> (AnyWindowHandle, Entity<HjDesk>) {
    let (handle, desk) = open_demo(cx);
    wait_for_first_snapshot(cx, &desk);
    (handle, desk)
}

#[gpui_kit::test]
fn ticket_comment_count_only_appears_for_nonzero_rows(cx: &mut TestAppContext) {
    let (handle, desk) = demo(cx);
    frame(cx, handle, |window, cx| {
        let ticket = desk.read(cx).tickets.all().iter().find(|ticket| ticket.key.as_str() == "ABC-136").unwrap();
        assert_eq!(ticket.comment_count, 1);
        let status = ticket.status.name.clone();
        let id = "tickets-row-ABC-136";
        let row = window.find(id);
        assert!(row.label().unwrap().contains("1 comment"));
        assert!(row.label().unwrap().ends_with(&status));
        let scope = window.within(id);
        let summary = scope.find("tickets-summary").bounds();
        let badge = scope.find("tickets-comment-count").bounds();
        assert!(summary.right() <= badge.left() && badge.right() <= row.bounds().right());
        assert!(badge.top() >= row.bounds().top() && badge.bottom() <= row.bounds().bottom());
        let empty = window.find("tickets-row-ABC-134");
        assert!(!empty.label().unwrap().contains("comment"));
        assert!(window.within("tickets-row-ABC-134").try_find("tickets-comment-count").is_none());
    });
}

#[derive(Default)]
struct RefreshForge(std::sync::atomic::AtomicUsize);

impl hj_desk_providers::http::Http for RefreshForge {
    fn send(&self, request: &hj_desk_providers::http::Request) -> anyhow::Result<serde_json::Value> {
        self.0.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        Ok(if request.url.contains("?state=OPEN") {
            serde_json::json!({"values":[{"id":1,"title":"Fixture pull request","state":"OPEN"}]})
        } else {
            serde_json::json!({"values":[]})
        })
    }
}

fn refresh_fixture(cx: &mut TestAppContext) -> (AnyWindowHandle, Entity<HjDesk>, Arc<RefreshForge>) {
    use hj_desk_core::fixture::{self, WORKFLOW};
    use hj_desk_providers::{bitbucket::Bitbucket, time};

    let (mut config, mut backend) = crate::demo::build().unwrap();
    let desk = config.desk_mut(SHOP).unwrap();
    desk.projects = vec![hj_desk_core::config::Project { key: "SYN".into(), tracker: "jira".into(), ..Default::default() }];
    desk.views[0].query = WORKFLOW[1].0.into();
    desk.views[1].query = "No matches".into();
    let repo = desk.repos[0].clone();
    let updated = time::iso_utc(time::now() - 180);
    let first = Ticket { updated: updated.clone(), ..fixture::ticket("SYN-1", "Visible ticket", WORKFLOW[1].0, None) };
    let second = Ticket { assignee: None, updated, ..fixture::ticket("SYN-2", "Outside both Views", WORKFLOW[0].0, None) };
    let board = Arc::new(fixture::Tickets::new(vec![first, second]));
    let forge = Arc::new(RefreshForge::default());
    let http = forge.clone();
    let reconnect = backend.reconnect;
    backend.reconnect = Arc::new(move |config| {
        let mut backend = reconnect(config);
        backend.trackers.connect_tracker(SHOP, "jira", Ok(board.clone()));
        backend.forges.insert(repo.clone(), Box::new(Bitbucket::new(http.clone(), "fixture", "repo", "fixture@example.test", "fixture")));
        backend
    });
    config.save(&backend.config_path).unwrap();
    let (handle, desk) = super::super::cache_tests::open_with(cx, config, backend, Duration::ZERO);
    cx.update(|cx| {
        desk.update(cx, |desk, _| {
            // Native file events are unrelated to these Tickets and Summary refresh tests.
            desk.watch_in_test = false;
            desk.git_watch = None;
        });
    });
    wait_for_first_snapshot(cx, &desk);
    cx.read(|cx| assert!(desk.read(cx).git_watch.is_none(), "the refresh fixture must not start the native Git watcher"));
    (handle, desk, forge)
}

#[gpui_kit::test]
fn tickets_refresh_reloads_only_the_active_view_and_disables_while_loading(cx: &mut TestAppContext) {
    use hj_desk_core::fixture::WORKFLOW;

    let (handle, desk, forge) = refresh_fixture(cx);
    // Hold the search pending without waking the 1s Herdr and config timers.
    let delay = Duration::from_millis(50);
    let (runner, commands, forge_calls) = frame(cx, handle, |window, cx| {
        window.find("tickets-row-SYN-1");
        assert!(window.try_find("tickets-row-SYN-2").is_none());
        desk.update(cx, |desk, _| {
            desk.tickets.search_delay = delay;
            desk.tickets.searches.clear();
        });
        let backend = &desk.read(cx).session.as_ref().unwrap().backend;
        let tracker = backend.trackers.in_tracker(SHOP, "jira").unwrap();
        tracker.transition(&TicketKey::parse("SYN-2").unwrap(), "1").unwrap();
        let runner = backend.demo_runner.as_ref().unwrap().clone();
        let commands = runner.commands().len();
        let forge_calls = forge.0.load(std::sync::atomic::Ordering::Relaxed);
        assert!(forge_calls > 0, "the connected Forge supplied pull requests during initial load");
        let actions = window.within("tickets-header");
        let button = actions.find("tickets-refresh");
        assert_eq!(button.label(), Some("Refresh tickets"));
        let add = actions.find("tickets-view-add").bounds();
        assert_eq!(button.bounds().right() + px(4.), add.left());
        window.click("tickets-refresh", cx);
        window.render_frame(cx);
        let button = window.find("tickets-refresh");
        assert_eq!(button.label(), Some("Refreshing tickets"));
        assert_eq!(button.disabled(), Some(true));
        assert_eq!(window.find("tickets-view-add").bounds(), add);
        window.click("tickets-refresh", cx);
        (runner, commands, forge_calls)
    });
    cx.executor().advance_clock(delay);
    cx.run_until_parked();
    frame(cx, handle, |window, cx| {
        window.find("tickets-row-SYN-2");
        let button = window.find("tickets-refresh");
        assert_eq!(button.label(), Some("Refresh tickets"));
        assert_ne!(button.disabled(), Some(true));
        let desk = desk.read(cx);
        assert_eq!(desk.tickets.searches, [(SHOP.into(), WORKFLOW[1].0.into())]);
        assert!(
            desk.snapshot.feed.iter().any(|item| matches!(&item.target,
                hj_desk_core::feed::FeedTarget::Ticket { key, source, .. } if key.as_str() == "SYN-2" && source.desk == SHOP
            )),
            "Summary sees the new View ticket after the search settles"
        );
    });
    assert_eq!(forge.0.load(std::sync::atomic::Ordering::Relaxed), forge_calls, "Tickets refresh cannot query the Forge");
    let unexpected: Vec<_> =
        runner.commands()[commands..].iter().filter(|cmd| matches!(cmd.program.as_str(), "git" | "hc" | "hj-team")).map(|cmd| cmd.display()).collect();
    assert!(unexpected.is_empty(), "Tickets refresh ran unexpected commands: {unexpected:#?}");
}

#[gpui_kit::test]
fn summary_refresh_shows_new_assignments_and_updates_without_refreshing_views(cx: &mut TestAppContext) {
    let (handle, desk, _) = refresh_fixture(cx);
    frame(cx, handle, |window, cx| window.click("summary-scope", cx));
    cx.run_until_parked();
    let outside = "Comment on a newly assigned ticket";
    let inside = "Comment on a cached ticket";
    frame(cx, handle, |window, cx| {
        assert_eq!(window.find("summary-scope").label(), Some("This Desk"));
        desk.update(cx, |desk, _| desk.tickets.searches.clear());
        let desk = desk.read(cx);
        assert!(!desk.tickets.all().iter().any(|ticket| ticket.key.as_str() == "SYN-2"));
        assert_eq!(desk.tickets.all().iter().find(|ticket| ticket.key.as_str() == "SYN-1").unwrap().comment_count, 0);
        let tracker = desk.session.as_ref().unwrap().backend.trackers.in_tracker(SHOP, "jira").unwrap();
        let key = TicketKey::parse("SYN-2").unwrap();
        tracker.assign_to_me(&key).unwrap();
        tracker.add_comment(&key, outside).unwrap();
        tracker.add_comment(&TicketKey::parse("SYN-1").unwrap(), inside).unwrap();
        window.click("summary-refresh", cx);
    });
    cx.run_until_parked();
    frame(cx, handle, |window, cx| {
        let desk = desk.read(cx);
        for (key, text) in [("SYN-2", outside), ("SYN-1", inside)] {
            assert!(desk.snapshot.feed.iter().any(|item| item.excerpt == text));
            assert!((0..8).any(|ix| {
                window
                    .try_find(format!("summary-item-{ix}"))
                    .and_then(|item| item.label().map(str::to_owned))
                    .is_some_and(|label| label.contains(key) && label.contains(text))
            }));
        }
        assert!(desk.tickets.searches.is_empty());
        assert!(window.try_find("tickets-row-SYN-2").is_none());
    });
}

fn delayed_views(cx: &mut TestAppContext) -> (AnyWindowHandle, Entity<HjDesk>) {
    delayed_views_with(cx, 0)
}

fn delayed_views_with(cx: &mut TestAppContext, extras: usize) -> (AnyWindowHandle, Entity<HjDesk>) {
    use hj_desk_core::fixture;

    let (mut config, mut backend) = crate::demo::build().unwrap();
    let desk = config.desk_mut(SHOP).unwrap();
    desk.views[0].query = "ABC-1".into();
    desk.views[1].query = "ABC-2".into();
    for number in 3..(3 + extras) {
        desk.views.push(View { id: format!("test-{number}"), name: format!("Test {number}"), query: format!("ABC-{number}"), ..desk.views[1].clone() });
    }
    let board = Arc::new(fixture::Tickets::new(vec![
        fixture::ticket("ABC-1", "Mine only", "할 일", None),
        fixture::ticket("ABC-2", "Sprint only", "리뷰 중", Some("Sprint 1")),
    ]));
    let reconnect = backend.reconnect;
    backend.reconnect = Arc::new(move |config| {
        let mut backend = reconnect(config);
        backend.trackers.connect_tracker(SHOP, "jira", Ok(board.clone()));
        backend
    });
    config.save(&backend.config_path).unwrap();
    let (window, desk) = super::super::cache_tests::open_with(cx, config, backend, Duration::ZERO);
    frame(cx, window, |_, cx| desk.update(cx, |desk, _| desk.tickets.search_delay = Duration::from_millis(800)));
    wait_for_first_snapshot(cx, &desk);
    (window, desk)
}

#[gpui_kit::test]
fn prefetched_view_switches_immediately_and_never_searches_again_in_the_fetch(cx: &mut TestAppContext) {
    let (handle, desk) = delayed_views(cx);
    for _ in 0..2 {
        cx.executor().advance_clock(Duration::from_millis(800));
        cx.run_until_parked();
    }
    frame(cx, handle, |window, cx| {
        window.find("tickets-row-ABC-1");
        desk.update(cx, |desk, _| desk.tickets.searches.clear());
        for (index, row) in [(1, "tickets-row-ABC-2"), (0, "tickets-row-ABC-1"), (1, "tickets-row-ABC-2")] {
            desk.update(cx, |desk, cx| desk.switch_ticket_view(index, window, cx));
            window.render_frame(cx);
            assert!(window.find(row).bounds().size.width > px(0.));
            assert!(window.try_find("tickets-loading").is_none());
        }
        assert!(desk.read(cx).tickets.searches.is_empty());
        desk.update(cx, |desk, cx| desk.invalidate_ticket_views(&BTreeSet::from([TrackerSource::new(SHOP, "jira")]), window, cx));
        desk.update(cx, |desk, cx| desk.switch_ticket_view(0, window, cx));
        window.render_frame(cx);
        window.find("tickets-row-ABC-1"); // An old result stays while the Tracker answers.
        assert!(window.try_find("tickets-loading").is_none());
        assert_eq!(desk.read(cx).tickets.searches.iter().filter(|(_, query)| query == "ABC-1").count(), 1);
    });
}

#[gpui_kit::test]
fn a_ticket_move_finishing_on_another_desk_only_renews_the_written_tracker(cx: &mut TestAppContext) {
    use hj_desk_core::{action::Answers, fixture::WORKFLOW};

    let (handle, desk) = delayed_views(cx);
    for _ in 0..2 {
        cx.executor().advance_clock(Duration::from_millis(800));
        cx.run_until_parked();
    }
    let completed = Rc::new(Cell::new(false));
    let moved = WORKFLOW[1].0;
    let key = TicketKey::parse("ABC-1").unwrap();
    frame(cx, handle, |window, cx| {
        desk.update(cx, |desk, cx| {
            let ticket = desk.tickets.all().iter().find(|ticket| ticket.key == key).unwrap().clone();
            let transitions = desk.session.as_ref().unwrap().backend.trackers.in_tracker(SHOP, "jira").unwrap().transitions(&key).unwrap();
            let id = &transitions.iter().find(|transition| transition.to.name == moved).unwrap().id;
            desk.tickets.searches.clear();
            let result = completed.clone();
            desk.invoke_with(
                Target::Ticket { ticket, transitions: transitions.clone() },
                &format!("ticket.transition:{id}"),
                Answers::new(),
                Some(Box::new(move |_, report, _, _| {
                    assert!(report.ok(), "{:?}", report.failed);
                    result.set(true);
                })),
                window,
                cx,
            );
            // Switch before yielding to the async action, so it cannot finish on Shop.
            desk.switch_desk(PAY, window, cx);
            assert!(!completed.get());
        });
    });
    cx.run_until_parked();
    assert!(completed.get());
    frame(cx, handle, |window, cx| {
        assert!(window.try_find("tickets-cached-age").is_none());
        assert!(desk.read(cx).tickets.searches.is_empty(), "the unrelated Pay tracker must not search");
        desk.update(cx, |desk, cx| desk.switch_desk(SHOP, window, cx));
        window.render_frame(cx);
        window.within("desk-status").find("tickets-cached-age");
        assert!(window.find("tickets-row-ABC-1").label().unwrap().ends_with(WORKFLOW[0].0));
        assert_eq!(desk.read(cx).tickets.searches, [(SHOP.into(), "ABC-1".into())]);
    });
    cx.executor().advance_clock(Duration::from_millis(800));
    cx.run_until_parked();
    frame(cx, handle, |window, _| {
        assert!(window.try_find("tickets-cached-age").is_none());
        assert!(window.find("tickets-row-ABC-1").label().unwrap().ends_with(moved));
    });
}

#[gpui_kit::test]
fn a_queued_view_gets_the_next_slot_without_exceeding_two_searches_per_tracker(cx: &mut TestAppContext) {
    let (handle, desk) = delayed_views_with(cx, 2);
    frame(cx, handle, |window, cx| {
        assert_eq!(desk.read(cx).tickets.views.running.len(), 2);
        assert_eq!(desk.read(cx).tickets.searches.iter().map(|(_, query)| query.as_str()).collect::<Vec<_>>(), ["ABC-1", "ABC-2"]);
        desk.update(cx, |desk, cx| desk.switch_ticket_view(3, window, cx));
    });
    cx.executor().advance_clock(Duration::from_millis(800));
    cx.run_until_parked();
    cx.read(|cx| {
        assert_eq!(desk.read(cx).tickets.views.running.len(), 2);
        assert_eq!(desk.read(cx).tickets.searches.iter().map(|(_, query)| query.as_str()).collect::<Vec<_>>(), ["ABC-1", "ABC-2", "ABC-4", "ABC-3"]);
    });
}

#[gpui_kit::test]
fn cold_view_shows_skeleton_rows_before_the_tracker_answers(cx: &mut TestAppContext) {
    let (handle, desk) = delayed_views(cx);
    frame(cx, handle, |window, cx| {
        desk.update(cx, |desk, cx| desk.switch_ticket_view(1, window, cx));
        window.render_frame(cx);
        assert_eq!(window.find("tickets-loading").label(), Some("Loading tickets"));
        assert!(window.find("tickets-loading").bounds().size.height >= px(5. * ROW_HEIGHT));
        assert!(window.try_find("tickets-row-ABC-2").is_none());
    });
    cx.executor().advance_clock(Duration::from_millis(800));
    cx.run_until_parked();
    frame(cx, handle, |window, _| {
        window.find("tickets-row-ABC-2");
        assert!(window.try_find("tickets-loading").is_none());
    });
}

#[gpui_kit::test]
fn grouping_is_visible_before_save_and_own_settings_events_do_not_reload(cx: &mut TestAppContext) {
    let (handle, desk) = delayed_views(cx);
    cx.executor().advance_clock(Duration::from_millis(800));
    cx.run_until_parked();
    let backend = cx.read(|cx| desk.read(cx).session.as_ref().unwrap().backend.clone());
    frame(cx, handle, |window, cx| {
        window.find("tickets-group-할 일");
        window.click("tickets-group-by-none", cx);
        window.render_frame(cx);
        assert!(window.try_find("tickets-group-할 일").is_none());
        window.find("tickets-row-ABC-1");
    });
    cx.executor().advance_clock(Duration::from_secs(1));
    cx.run_until_parked();
    cx.read(|cx| {
        let desk = desk.read(cx);
        assert!(Arc::ptr_eq(&backend, &desk.session.as_ref().unwrap().backend), "an own write must not reconnect");
        assert_eq!(desk.config_revision, 0, "an own write must not request Reload");
        assert_eq!(Config::load(desk.config_path.as_ref().unwrap()).unwrap().desk(SHOP).unwrap().views[0].group_by, GroupBy::None);
    });
}

#[gpui_kit::test]
fn outside_settings_write_still_reconnects(cx: &mut TestAppContext) {
    let (handle, desk) = delayed_views(cx);
    let (path, backend) = cx.read(|cx| {
        let desk = desk.read(cx);
        (desk.config_path.clone().unwrap(), desk.session.as_ref().unwrap().backend.clone())
    });
    let mut outside = Config::load(&path).unwrap();
    outside.desk_mut(SHOP).unwrap().views[0].name = "Changed outside".into();
    outside.poll_seconds += 5; // A non-View settings change still takes the ordinary Reload path.
    outside.save(&path).unwrap();
    cx.executor().advance_clock(Duration::from_secs(1));
    cx.run_until_parked();
    frame(cx, handle, |window, cx| {
        assert_eq!(window.within("tickets-views").find_by_label("Changed outside").selected(), Some(true));
        assert!(!Arc::ptr_eq(&backend, &desk.read(cx).session.as_ref().unwrap().backend));
    });
}

fn click_menu(window: &mut Window, label: &str, cx: &mut App) {
    let mut menu = window.within("popup-menu");
    let item = menu.find_by_label(label);
    menu.click(item.path().last().unwrap().clone(), cx);
}

#[gpui_kit::test]
fn view_creation_plus_stays_at_the_right_of_the_ticket_tabs(cx: &mut TestAppContext) {
    let (handle, _) = demo(cx);
    frame(cx, handle, |window, _| {
        let header = window.find("tickets-header").bounds();
        let plus = window.find("tickets-view-add").bounds();
        let sprint = window.within("tickets-views").find_by_label("Sprint").bounds();
        assert!(sprint.right() <= plus.left());
        assert!(plus.right() <= header.right() && header.right() - plus.right() <= px(16.));
        assert!(header.top() <= plus.top() && plus.bottom() <= header.bottom());
        assert_eq!(plus.center().y, header.center().y);
        assert!((plus.center().y - sprint.center().y).abs() <= px(1.));
    });
}

#[gpui_kit::test]
fn saved_watching_does_not_show_an_unscoped_cache_or_query_outside_the_current_jira_projects(cx: &mut TestAppContext) {
    use hj_desk_core::fixture;
    let (mut config, backend) = crate::demo::build().unwrap();
    let shop = config.desk_mut(SHOP).unwrap();
    let projects = std::mem::take(&mut shop.projects);
    let watching = shop.watching_view("jira");
    let original = "watcher = currentUser() AND statusCategory != Done ORDER BY updated DESC";
    assert_eq!(watching.query, original);
    shop.views = vec![watching.clone()];
    let cached = TicketView {
        tracker_id: watching.tracker.clone(),
        tracker: shop.tracker("jira").unwrap().clone(),
        query: original.into(),
        group_by: watching.group_by,
        fetched_at: 1,
        tickets: vec![fixture::ticket("GR-1", "Unrelated project", "Open", None), fixture::ticket("ABC-1", "In this Desk", "Open", None)],
    };
    let shop = config.desk(SHOP).unwrap();
    crate::model::save_cache(&backend.state_dir, &config, shop, &Snapshot::default(), Some((watching.id.clone(), cached))).unwrap();
    config.desk_mut(SHOP).unwrap().projects = projects;
    config.save(&backend.config_path).unwrap();
    let (path, state) = (backend.config_path.clone(), backend.state_dir.clone());
    let delay = Duration::from_secs(10);
    let (handle, desk) = super::super::cache_tests::open_with(cx, config, backend, delay);
    cx.run_until_parked();
    frame(cx, handle, |window, cx| {
        assert!(desk.read(cx).session.is_none());
        assert!(window.try_find("tickets-row-GR-1").is_none());
        assert!(desk.read(cx).summary_views().iter().all(|(_, view)| view.tickets.iter().all(|ticket| ticket.key.project() != "GR")));
    });
    cx.executor().advance_clock(delay);
    wait_for_first_snapshot(cx, &desk);
    cx.run_until_parked();
    let expected = format!("project = ABC AND {original}");
    cx.read(|cx| assert!(desk.read(cx).tickets.searches.contains(&(SHOP.into(), expected.clone()))));
    let config = Config::load(&path).unwrap();
    let shop = config.desk(SHOP).unwrap();
    let cache = crate::model::load_cache(&state, &config, shop).unwrap();
    assert_eq!(cache.data.ticket_views["watching"].query, expected);
}

#[test]
fn jira_starter_views_follow_their_own_tracker_without_rewriting_custom_queries() {
    use hj_desk_core::config::{Desk, DeskTracker, Project};
    let mut desk = Desk {
        trackers: vec![
            DeskTracker::new("jira", Tracker::jira("acme.atlassian.net", "me@example.test")),
            DeskTracker::new("other", Tracker::jira("other.atlassian.net", "me@example.test")),
        ],
        ..Default::default()
    };
    let query = |desk: &Desk, view: &View| ViewQuery::new(desk, view).unwrap().text;
    let mut mine = desk.starter_view();
    let mut watched = desk.watching_view("jira");
    let other = desk.watching_view("other");
    desk.projects = [("ABC", "jira"), ("GR", "other"), ("XYZ", "jira")]
        .map(|(key, tracker)| Project { key: key.into(), tracker: tracker.into(), ..Default::default() })
        .into();
    for view in [&mine, &watched] {
        assert_eq!(query(&desk, view), format!("project in (ABC, XYZ) AND {}", view.query));
    }
    assert_eq!(query(&desk, &other), format!("project = GR AND {}", other.query));
    watched = desk.watching_view("jira");
    desk.projects.remove(0);
    assert_eq!(query(&desk, &watched), desk.watching_view("jira").query);
    mine.query = "project = XYZ AND assignee = currentUser() ORDER BY priority".into();
    watched.query = "watcher = currentUser() AND labels = release ORDER BY created DESC".into();
    for view in [&mine, &watched] {
        assert_eq!(query(&desk, view), view.query);
    }
}

#[gpui_kit::test]
fn watching_view_is_added_selected_and_disabled_without_a_settings_watch(cx: &mut TestAppContext) {
    const ADD: &str = r#"Add "Watching" view"#;

    let (handle, desk) = demo(cx);
    let path = frame(cx, handle, |window, cx| {
        let path = desk.update(cx, |desk, _| {
            desk.config_watch = None;
            desk.config_path.clone().unwrap()
        });
        window.click("tickets-view-add", cx);
        path
    });
    frame(cx, handle, |window, cx| {
        let menu = window.within("popup-menu");
        let add = menu.find_by_label(ADD);
        assert_ne!(add.disabled(), Some(true));
        assert!(menu.find_by_label("Write a query…").bounds().top() < add.bounds().top());
        assert!(add.bounds().top() < menu.find_by_label(r#"Edit "Mine" query…"#).bounds().top());
        click_menu(window, ADD, cx);
    });
    cx.run_until_parked();
    frame(cx, handle, |window, cx| {
        assert!(!window.has_active_dialog(cx));
        assert_eq!(window.within("tickets-views").find_by_label("Watching").selected(), Some(true));
        window.click("tickets-view-add", cx);
    });
    frame(cx, handle, |window, _| {
        assert_eq!(window.within("popup-menu").find_by_label(ADD).disabled(), Some(true));
    });
    let saved = Config::load(&path).unwrap();
    let view = saved.desk(SHOP).unwrap().views.last().unwrap();
    assert_eq!((view.id.as_str(), view.name.as_str(), view.tracker.as_str()), ("watching", "Watching", "jira"));
    assert_eq!(view.query, "project = ABC AND watcher = currentUser() AND statusCategory != Done ORDER BY updated DESC");
    assert_eq!(view.group_by, GroupBy::Status);
}

#[gpui_kit::test]
fn watching_view_menu_uses_the_active_view_tracker(cx: &mut TestAppContext) {
    use hj_desk_core::config::Tracker;
    const ADD: &str = r#"Add "Watching" view"#;

    let (mut config, backend) = crate::demo::build().unwrap();
    let shop = config.desk_mut(SHOP).unwrap();
    shop.upsert_tracker("linear".into(), Tracker::Linear { workspace: "demo".into() });
    shop.views[0].query = "project = ABC AND watcher=currentUser()".into();
    shop.views[1].tracker = "linear".into();
    let path = backend.config_path.clone();
    config.save(&path).unwrap();
    let (handle, desk) = super::super::cache_tests::open_with(cx, config, backend, Duration::ZERO);
    wait_for_first_snapshot(cx, &desk);
    frame(cx, handle, |window, cx| window.click("tickets-view-add", cx));
    frame(cx, handle, |window, cx| {
        assert_eq!(window.within("popup-menu").find_by_label(ADD).disabled(), Some(true));
        window.press("escape", cx);
    });
    frame(cx, handle, |window, cx| {
        let mut tabs = window.within("tickets-views");
        let sprint = tabs.find_by_label("Sprint").path().last().unwrap().clone();
        tabs.click(sprint, cx);
    });
    frame(cx, handle, |window, cx| window.click("tickets-view-add", cx));
    frame(cx, handle, |window, cx| {
        assert_ne!(window.within("popup-menu").find_by_label(ADD).disabled(), Some(true));
        click_menu(window, ADD, cx);
    });
    cx.run_until_parked();
    frame(cx, handle, |window, _| {
        assert_eq!(window.within("tickets-views").find_by_label("Watching").selected(), Some(true));
    });
    let saved = Config::load(&path).unwrap();
    let view = saved.desk(SHOP).unwrap().views.last().unwrap();
    assert_eq!(view.tracker, "linear");
    assert_eq!(view.query, r#"{"subscribers":{"some":{"isMe":{"eq":true}}},"state":{"type":{"nin":["completed","canceled"]}}}"#);
}

#[gpui_kit::test]
fn view_creation_query_preview_and_add_select_the_new_tab(cx: &mut TestAppContext) {
    let (handle, _) = demo(cx);
    frame(cx, handle, |window, cx| window.click("tickets-view-add", cx));
    frame(cx, handle, |window, cx| click_menu(window, "Write a query…", cx));
    cx.run_until_parked();
    frame(cx, handle, |window, cx| {
        window.click("view-field-name", cx);
        window.input("All payment tickets", cx);
        window.click("view-query-field", cx);
        window.input("PAY", cx);
        window.render_frame(cx);
        window.click("view-form-test", cx);
    });
    cx.run_until_parked();
    frame(cx, handle, |window, cx| {
        assert_eq!(window.find("view-test-count").label(), Some("3 tickets"));
        window.click("view-form-submit", cx);
    });
    cx.run_until_parked();
    cx.executor().advance_clock(Duration::from_secs(1));
    cx.run_until_parked();
    frame(cx, handle, |window, cx| {
        assert!(!window.has_active_dialog(cx));
        assert_eq!(window.within("tickets-views").find_by_label("All payment tickets").selected(), Some(true));
        window.find("tickets-row-PAY-21");
    });
}

#[gpui_kit::test]
fn view_creation_applies_an_external_write_before_the_tracker_answers(cx: &mut TestAppContext) {
    let (handle, desk) = delayed_views(cx);
    let (send, receive) = smol::channel::bounded(1);
    let (path, backend) = frame(cx, handle, |window, cx| {
        desk.update(cx, |desk, cx| {
            desk.config_watch = None;
            desk.config_watch_input = Some(receive);
            desk.watch_config(window, cx);
            (desk.config_path.clone().unwrap(), desk.session.as_ref().unwrap().backend.clone())
        })
    });
    let args = ["view", "add", "--new", "--desk", SHOP, "--name", "Outside", "--query", "ABC-2"].map(str::to_owned);
    hj_desk_core::cli::run(&args, &path).unwrap();
    send.try_send(()).unwrap();
    cx.run_until_parked();
    frame(cx, handle, |window, cx| {
        assert_eq!(window.within("tickets-views").find_by_label("Outside").selected(), Some(true));
        window.find("tickets-loading");
        assert!(window.try_find("tickets-row-ABC-2").is_none());
        let desk = desk.read(cx);
        assert!(Arc::ptr_eq(&backend, &desk.session.as_ref().unwrap().backend));
        assert_eq!(desk.config_revision, 1);
        assert_eq!(desk.refresh_revision(RefreshKind::Reload), 1);
        assert_eq!(desk.refresh_revision(RefreshKind::Fetch), 0);
        assert_eq!(desk.refresh_revision(RefreshKind::Keep), 0);
    });
    for _ in 0..2 {
        cx.executor().advance_clock(Duration::from_millis(800));
        cx.run_until_parked();
    }
    frame(cx, handle, |window, _| {
        window.find("tickets-row-ABC-2");
        assert!(window.try_find("tickets-loading").is_none());
    });
}

fn right_click_view(window: &mut Window, label: &str, cx: &mut App) {
    let mut views = window.within("tickets-views");
    let id = views.find_by_label(label).path().last().unwrap().clone();
    views.right_click(id, cx);
}

#[gpui_kit::test]
fn view_edit_from_an_inactive_tab_replaces_only_its_cached_query(cx: &mut TestAppContext) {
    let (handle, desk) = delayed_views(cx);
    for _ in 0..2 {
        cx.executor().advance_clock(Duration::from_millis(800));
        cx.run_until_parked();
    }
    let (path, mut before) = frame(cx, handle, |window, cx| {
        window.find("tickets-row-ABC-1");
        let path = desk.update(cx, |desk, _| {
            desk.config_watch = None; // A local edit must refresh without a filesystem notification.
            desk.tickets.searches.clear();
            desk.config_path.clone().unwrap()
        });
        let before = Config::load(&path).unwrap();
        assert_eq!(window.within("tickets-views").find_by_label("Mine").selected(), Some(true));
        right_click_view(window, "Sprint", cx);
        (path, before)
    });
    frame(cx, handle, |window, cx| {
        let menu = window.within("popup-menu");
        assert!(menu.find_by_label("Edit query…").bounds().top() < menu.find_by_label("Rename…").bounds().top());
        click_menu(window, "Edit query…", cx);
    });
    frame(cx, handle, |window, cx| {
        assert_eq!(window.find("view-field-name").value(), Some("Sprint"));
        assert_eq!(window.within("view-query-field").find_by_label("JQL").value(), Some("ABC-2"));
        assert_eq!(window.find("view-form-submit").label(), Some("Save"));
        window.click("view-query-field", cx);
        window.press(if cfg!(target_os = "macos") { "cmd-a" } else { "ctrl-a" }, cx);
        window.input("ABC-1", cx);
        window.render_frame(cx);
        window.click("view-form-test", cx);
    });
    cx.run_until_parked();
    before.desk_mut(SHOP).unwrap().views[0].name = "My work (external)".into();
    before.save(&path).unwrap();
    frame(cx, handle, |window, cx| {
        assert_eq!(window.find("view-test-count").label(), Some("1 tickets"));
        window.click("view-form-submit", cx);
    });
    cx.run_until_parked();
    frame(cx, handle, |window, cx| {
        assert!(!window.has_active_dialog(cx));
        let tabs = window.within("tickets-views");
        let mine = tabs.find_by_label("My work (external)");
        let sprint = tabs.find_by_label("Sprint");
        assert!(mine.bounds().left() < sprint.bounds().left());
        assert_eq!(sprint.selected(), Some(true));
        window.find("tickets-loading");
        assert!(window.try_find("tickets-row-ABC-2").is_none());
        assert_eq!(desk.read(cx).tickets.searches, [(SHOP.into(), "ABC-1".into())]);
    });
    let mut expected = before;
    expected.desk_mut(SHOP).unwrap().views[1].query = "ABC-1".into();
    assert_eq!(Config::load(&path).unwrap(), expected, "editing must preserve the stable id and all other settings");
    cx.executor().advance_clock(Duration::from_millis(800));
    cx.run_until_parked();
    frame(cx, handle, |window, _| {
        window.find("tickets-row-ABC-1");
        assert!(window.try_find("tickets-row-ABC-2").is_none());
    });
}

#[gpui_kit::test]
fn view_edit_rejects_a_concurrent_change_to_the_same_view(cx: &mut TestAppContext) {
    let (handle, desk) = delayed_views(cx);
    let path = frame(cx, handle, |window, cx| {
        let path = desk.update(cx, |desk, _| {
            desk.config_watch = None; // The save itself must compare with the latest disk value.
            desk.config_path.clone().unwrap()
        });
        right_click_view(window, "Sprint", cx);
        path
    });
    frame(cx, handle, |window, cx| click_menu(window, "Edit query…", cx));
    frame(cx, handle, |window, cx| {
        assert_eq!(window.find("view-field-name").value(), Some("Sprint"));
        window.click("view-field-name", cx);
        window.press(if cfg!(target_os = "macos") { "cmd-a" } else { "ctrl-a" }, cx);
        window.input("My sprint", cx);
    });
    let mut concurrent = Config::load(&path).unwrap();
    concurrent.desk_mut(SHOP).unwrap().views[1].query = "ABC-1".into();
    concurrent.save(&path).unwrap();
    frame(cx, handle, |window, cx| {
        assert_ne!(window.find("view-form-submit").disabled(), Some(true));
        window.click("view-form-submit", cx);
    });
    cx.run_until_parked();
    let saved = Config::load(&path).unwrap();
    assert_eq!(saved.desk(SHOP).unwrap().views[1], concurrent.desk(SHOP).unwrap().views[1], "a stale edit must not overwrite the newer query");
    frame(cx, handle, |window, cx| {
        assert!(window.has_active_dialog(cx));
        assert_eq!(window.find("view-field-name").value(), Some("My sprint"));
        assert_eq!(window.find("view-form-error").label(), Some("This View changed on disk; reopen it to edit the latest settings"));
        window.click("view-form-cancel", cx);
    });
    frame(cx, handle, |window, cx| right_click_view(window, "Sprint", cx));
    frame(cx, handle, |window, cx| click_menu(window, "Edit query…", cx));
    frame(cx, handle, |window, _| assert_eq!(window.within("view-query-field").find_by_label("JQL").value(), Some("ABC-1")));
}

#[gpui_kit::test]
fn view_edit_plus_opens_the_active_view_and_cancel_preserves_it(cx: &mut TestAppContext) {
    let (handle, desk) = delayed_views(cx);
    let path = frame(cx, handle, |window, cx| {
        desk.update(cx, |desk, cx| {
            desk.switch_ticket_view(1, window, cx);
            desk.config_path.clone().unwrap()
        })
    });
    let before = Config::load(&path).unwrap();
    frame(cx, handle, |window, cx| window.click("tickets-view-add", cx));
    frame(cx, handle, |window, cx| click_menu(window, "Edit \"Sprint\" query…", cx));
    frame(cx, handle, |window, cx| {
        assert_eq!(window.find("view-field-name").value(), Some("Sprint"));
        assert_eq!(window.within("view-query-field").find_by_label("JQL").value(), Some("ABC-2"));
        let expected = GROUPS.iter().find(|(group, ..)| *group == before.desk(SHOP).unwrap().views[1].group_by).unwrap().2;
        assert_eq!(window.find("view-field-group").value(), Some(expected));
        let select_all = if cfg!(target_os = "macos") { "cmd-a" } else { "ctrl-a" };
        window.click("view-field-name", cx);
        window.press(select_all, cx);
        window.press("backspace", cx);
        window.render_frame(cx);
        assert_eq!(window.find("view-form-submit").disabled(), Some(true));
        window.input("Edited name", cx);
        window.render_frame(cx);
        assert_ne!(window.find("view-form-submit").disabled(), Some(true));
        window.click("view-query-field", cx);
        window.press(select_all, cx);
        window.press("backspace", cx);
        window.render_frame(cx);
        assert_eq!(window.find("view-form-submit").disabled(), Some(true));
        assert_eq!(window.find("view-form-test").disabled(), Some(true));
        window.click("view-form-cancel", cx);
        assert!(!window.has_active_dialog(cx));
    });
    assert_eq!(Config::load(&path).unwrap(), before);
}

#[gpui_kit::test]
fn view_creation_context_edits_persist_and_keep_or_replace_the_selection(cx: &mut TestAppContext) {
    let (handle, desk) = demo(cx);
    let (send, receive) = smol::channel::bounded(1);
    let path = frame(cx, handle, |window, cx| {
        desk.update(cx, |desk, cx| {
            desk.config_watch = None;
            desk.config_watch_input = Some(receive);
            desk.watch_config(window, cx);
            desk.switch_ticket_view(1, window, cx);
            desk.config_path.clone().unwrap()
        })
    });
    let publish = |cx: &mut TestAppContext, names: &[&str], selected: &str| {
        cx.run_until_parked();
        let config = Config::load(&path).unwrap();
        let saved: Vec<_> = config.desk(SHOP).unwrap().views.iter().map(|view| view.name.as_str()).collect();
        assert_eq!(saved, names);
        send.try_send(()).unwrap();
        cx.run_until_parked();
        frame(cx, handle, |window, _| {
            let tabs = window.within("tickets-views");
            for &name in names {
                assert_eq!(tabs.find_by_label(name).selected(), Some(name == selected));
            }
            for pair in names.windows(2) {
                assert!(tabs.find_by_label(pair[0]).bounds().left() < tabs.find_by_label(pair[1]).bounds().left());
            }
        });
    };

    frame(cx, handle, |window, cx| right_click_view(window, "Sprint", cx));
    frame(cx, handle, |window, cx| click_menu(window, "Rename…", cx));
    frame(cx, handle, |window, _| assert_eq!(window.find("view-rename-name").value(), Some("Sprint")));
    #[cfg(target_os = "macos")]
    let select_all = "cmd-a";
    #[cfg(not(target_os = "macos"))]
    let select_all = "ctrl-a";
    frame(cx, handle, |window, cx| {
        window.click("view-rename-name", cx);
        window.dispatch_keystroke(gpui_kit::Keystroke::parse(select_all).unwrap(), cx);
        window.input("Current sprint", cx);
        window.render_frame(cx);
        window.click("view-rename-submit", cx);
    });
    publish(cx, &["Mine", "Current sprint"], "Current sprint");

    frame(cx, handle, |window, cx| right_click_view(window, "Current sprint", cx));
    frame(cx, handle, |window, cx| click_menu(window, "Move left", cx));
    publish(cx, &["Current sprint", "Mine"], "Current sprint");

    frame(cx, handle, |window, cx| right_click_view(window, "Current sprint", cx));
    frame(cx, handle, |window, cx| click_menu(window, "Delete view…", cx));
    frame(cx, handle, |window, cx| window.click("view-delete-submit", cx));
    publish(cx, &["Mine"], "Mine");
    frame(cx, handle, |window, _| assert!(window.within("tickets-views").try_find_by_label("Current sprint").is_none()));
}

#[gpui_kit::test]
fn view_tab_menus_share_the_painted_config_with_long_queries(cx: &mut TestAppContext) {
    let (handle, desk) = demo(cx);
    frame(cx, handle, |window, cx| {
        desk.update(cx, |desk, cx| {
            let config = Arc::make_mut(&mut desk.session.as_mut().unwrap().config);
            for (index, view) in config.desk_mut(SHOP).unwrap().views.iter_mut().enumerate() {
                view.query = format!("project = ABC AND text ~ \"{}{index}\"", "query ".repeat(8192));
            }
            cx.notify();
        });
        for _ in 0..3 {
            window.render_frame(cx);
            desk.update(cx, |desk, cx| {
                let config = desk.presentation_config().unwrap();
                let refs = Arc::strong_count(config);
                let tabs = desk.view_tab_menu(TabBar::new("view-menu-snapshot-test"), cx);
                assert_eq!(Arc::strong_count(config), refs + 1, "menu must retain the painted config, not duplicate its queries");
                drop(tabs);
                assert_eq!(Arc::strong_count(config), refs);
            });
        }
        right_click_view(window, "Sprint", cx);
    });
    frame(cx, handle, |window, cx| {
        let menu = window.within("popup-menu");
        assert_ne!(menu.find_by_label("Move left").disabled(), Some(true));
        assert_eq!(menu.find_by_label("Move right").disabled(), Some(true));
        click_menu(window, "Rename…", cx);
    });
    frame(cx, handle, |window, _| assert_eq!(window.find("view-rename-name").value(), Some("Sprint")));
}

#[gpui_kit::test]
fn view_creation_cannot_delete_the_last_view(cx: &mut TestAppContext) {
    let (handle, desk) = demo(cx);
    frame(cx, handle, |window, cx| desk.update(cx, |desk, cx| desk.switch_desk(PAY, window, cx)));
    cx.run_until_parked();
    frame(cx, handle, |window, cx| right_click_view(window, "Payments", cx));
    frame(cx, handle, |window, _| assert_eq!(window.within("popup-menu").find_by_label("Delete view…").disabled(), Some(true)));
}

#[gpui_kit::test]
fn view_creation_asking_an_agent_starts_one_hc_agent_with_a_read_only_task(cx: &mut TestAppContext) {
    let (handle, desk) = demo(cx);
    let (send, receive) = smol::channel::bounded(1);
    let runner = frame(cx, handle, |window, cx| {
        desk.update(cx, |desk, cx| {
            desk.config_watch = None;
            desk.config_watch_input = Some(receive);
            desk.watch_config(window, cx);
            desk.session.as_ref().unwrap().backend.demo_runner.as_ref().unwrap().clone()
        })
    });
    frame(cx, handle, |window, cx| window.click("tickets-view-add", cx));
    frame(cx, handle, |window, cx| click_menu(window, "Make with an agent in Herdr…", cx));
    cx.run_until_parked();
    frame(cx, handle, |window, cx| {
        window.click("view-ask-field", cx);
        window.input("Open bugs assigned to me", cx);
        window.render_frame(cx);
        window.click("view-ask-submit", cx);
    });
    cx.run_until_parked();
    let commands = runner.commands();
    let label = format!("{}={SHOP}", hj_desk_core::herdr::VIEW_LABEL);
    let starts: Vec<_> = commands.iter().filter(|cmd| cmd.program == "hc" && cmd.args.contains(&label)).collect();
    assert_eq!(starts.len(), 1);
    let args = &starts[0].args;
    assert_eq!(&args[..4], &["run", "--bg", "--json", "--no-parent"]);
    let [tools, bash, mcp, permission, mode, allowed, test, add, separator, task] = &args[args.len() - 10..] else {
        panic!("expected the Claude View agent guard");
    };
    assert_eq!(
        [tools, bash, mcp, permission, mode, allowed, separator],
        ["--tools", "Bash", "--strict-mcp-config", "--permission-mode", "dontAsk", "--allowedTools", "--"]
    );
    for (rule, suffix) in [(test, "view test *)"), (add, "view add --new *)")] {
        assert!(rule.starts_with("Bash(") && rule.ends_with(suffix));
    }
    assert!(task.contains("Read only. Never create, edit, move, assign or comment on a ticket"));
    assert!(task.contains("Use no tracker tool or connector of your own"));
    frame(cx, handle, |window, cx| {
        assert!(!window.has_active_dialog(cx));
        assert_eq!(window.find("tickets-view-pending-text").label(), Some("Making “Open bugs assigned to me” in Herdr"));
        assert_ne!(window.find("tickets-view-agent").disabled(), Some(true));
    });
    send.try_send(()).unwrap();
    cx.run_until_parked();
    frame(cx, handle, |window, _| {
        assert_eq!(window.within("tickets-views").find_by_label("My agent view").selected(), Some(true));
        assert!(window.try_find("tickets-view-pending").is_none());
    });
}

#[gpui_kit::test]
fn view_creation_dismisses_a_stopped_agent_without_a_view(cx: &mut TestAppContext) {
    let (handle, desk) = demo(cx);
    let (path, runner) = cx.read(|cx| {
        let desk = desk.read(cx);
        (desk.config_path.clone().unwrap(), desk.session.as_ref().unwrap().backend.demo_runner.as_ref().unwrap().clone())
    });
    let saved = Config::load(&path).unwrap();
    runner.skip_view_write();
    frame(cx, handle, |window, cx| window.click("tickets-view-add", cx));
    frame(cx, handle, |window, cx| click_menu(window, "Make with an agent in Herdr…", cx));
    frame(cx, handle, |window, cx| {
        window.click("view-ask-field", cx);
        window.input("Find open bugs", cx);
        window.render_frame(cx);
        window.click("view-ask-submit", cx);
    });
    cx.run_until_parked();
    let address = frame(cx, handle, |window, cx| {
        assert_eq!(window.find("tickets-view-pending-text").label(), Some("Making “Find open bugs” in Herdr"));
        assert!(window.try_find("tickets-view-pending-dismiss").is_none());
        desk.read(cx)
            .snapshot
            .terminals
            .iter()
            .find(|terminal| terminal.labels.get(hj_desk_core::herdr::VIEW_LABEL).is_some_and(|name| name == SHOP))
            .unwrap()
            .address
            .clone()
    });
    runner.emit(serde_json::json!({"method":"event","params":{
        "type":"status","terminal":address,"data":{"status":{"app":"claude","state":"done"}}
    }}));
    cx.run_until_parked();
    frame(cx, handle, |window, cx| {
        assert_eq!(window.find("tickets-view-pending-text").label(), Some("Agent stopped without a view"));
        window.click("tickets-view-pending-dismiss", cx);
    });
    frame(cx, handle, |window, _| {
        assert!(window.try_find("tickets-view-pending").is_none());
        assert_eq!(window.within("tickets-views").find_by_label("Mine").selected(), Some(true));
    });
    assert_eq!(Config::load(&path).unwrap().desk(SHOP).unwrap().views, saved.desk(SHOP).unwrap().views);
}

#[gpui_kit::test]
fn a_desk_tab_shows_its_own_views_and_tickets(cx: &mut TestAppContext) {
    let (handle, desk) = demo(cx);
    frame(cx, handle, |window, _| {
        window.find("tickets-row-ABC-134");
        let views = window.within("tickets-views");
        assert_eq!(views.find_by_label("Mine").selected(), Some(true));
        assert_eq!(views.find_by_label("Sprint").selected(), Some(false));
    });
    frame(cx, handle, |window, cx| desk.update(cx, |desk, cx| desk.switch_desk(PAY, window, cx)));
    cx.run_until_parked();
    frame(cx, handle, |window, _| {
        for key in ["PAY-21", "PAY-22", "PAY-19"] {
            window.find(format!("tickets-row-{key}"));
        }
        assert!(window.try_find("tickets-row-ABC-134").is_none());
        assert_eq!(window.within("tickets-views").find_by_label("Payments").selected(), Some(true));
        assert!(window.within("tickets-views").try_find_by_label("Sprint").is_none());
    });
}

#[gpui_kit::test]
fn returning_to_a_tab_keeps_visible_rows_before_the_reload(cx: &mut TestAppContext) {
    let (handle, desk) = demo(cx);
    frame(cx, handle, |window, cx| desk.update(cx, |desk, cx| desk.switch_ticket_view(1, window, cx)));
    cx.run_until_parked();
    frame(cx, handle, |window, cx| {
        window.press("cmd-f", cx);
        window.input("sprint", cx);
    });
    cx.run_until_parked();
    frame(cx, handle, |window, cx| {
        assert_eq!(desk.read(cx).ui.filter, "sprint");
        window.click("tickets-group-Sprint 41", cx);
        window.click("tickets-row-ABC-140", cx);
    });
    frame(cx, handle, |window, cx| {
        let pane = window.find("tickets-pane").bounds();
        let list = window.find("tickets-list").bounds();
        let x = pane.center().x;
        window.drag(point(x, pane.bottom()), point(x, list.top() + BULK_BAR_H.to_pixels(window.rem_size()) + px(48.)), cx);
    });
    let before = |desk: &HjDesk| desk.tickets.tab.scroll.0.borrow().base_handle.offset().y;
    let mut scroll = px(0.);
    frame(cx, handle, |window, cx| {
        window.scroll("tickets-list", ScrollDelta::Pixels(point(px(0.), px(-24.))), cx);
        window.render_frame(cx);
        scroll = before(desk.read(cx));
        assert!(scroll < px(0.), "the test viewport must scroll");
        desk.update(cx, |desk, cx| desk.switch_desk(PAY, window, cx));
        assert!(desk.read(cx).selected_ticket_target().is_none());
        assert_eq!(desk.read(cx).filter.read(cx).value().as_ref(), "");
    });
    cx.run_until_parked();
    frame(cx, handle, |window, cx| {
        window.press("cmd-f", cx);
        window.input("vat", cx);
    });
    cx.run_until_parked();
    frame(cx, handle, |window, cx| {
        assert_eq!(desk.read(cx).ui.filter, "vat");
        desk.update(cx, |desk, cx| desk.switch_desk(SHOP, window, cx));
        window.render_frame(cx);
        // No executor turn has published a fresh result yet.
        let desk = desk.read(cx);
        assert!(desk.tickets.views.running.is_empty(), "switching to a prefetched View does not search");
        assert_eq!(desk.filter.read(cx).value().as_ref(), "sprint");
        assert_eq!(desk.ui.selected, Some(Selection::TicketRow { key: TicketKey::parse("ABC-140").unwrap(), source: TrackerSource::new(SHOP, "jira") }));
        assert_eq!(window.within("tickets-views").find_by_label("Sprint").selected(), Some(true));
        assert_eq!(desk.tickets.tab.by, Some(GroupBy::Sprint));
        assert!(desk.tickets.tab.collapsed.contains("Sprint 41"));
        assert_eq!(before(desk), scroll);
        window.find("tickets-list");
        let Some(Target::Ticket { ticket, .. }) = desk.selected_ticket_target() else { panic!("the selection must survive") };
        assert_eq!(ticket.key.as_str(), "ABC-140");
    });
    frame(cx, handle, |window, cx| {
        desk.update(cx, |desk, cx| desk.switch_desk(PAY, window, cx));
        assert_eq!(desk.read(cx).filter.read(cx).value().as_ref(), "vat");
        assert!(desk.read(cx).selected_ticket_target().is_none());
    });
}

#[gpui_kit::test]
fn explicit_refresh_searches_every_view_shown_desk_first(cx: &mut TestAppContext) {
    let (handle, desk) = demo(cx);
    frame(cx, handle, |window, cx| desk.update(cx, |desk, cx| desk.switch_desk(PAY, window, cx)));
    cx.run_until_parked();
    frame(cx, handle, |window, cx| {
        desk.update(cx, |desk, _| desk.tickets.searches.clear());
        window.press("cmd-r", cx);
    });
    cx.run_until_parked();
    cx.read(|cx| {
        let desk = desk.read(cx);
        let searches = &desk.tickets.searches;
        assert_eq!(searches.len(), 3);
        assert_eq!(searches[0], (PAY.to_owned(), "PAY".to_owned()));
        assert!(searches[1..].iter().all(|(desk, _)| desk == SHOP));
        let session = desk.session.as_ref().unwrap();
        for desk in &session.config.desks {
            let cache = crate::model::load_cache(&session.backend.state_dir, &session.config, desk).unwrap();
            assert_eq!(cache.data.ticket_views.len(), desk.views.len());
            assert!(desk.views.iter().all(|view| cache.data.ticket_views.contains_key(&view.id)));
        }
    });
}

#[gpui_kit::test]
fn a_tab_without_a_tracker_offers_its_own_jira_connection(cx: &mut TestAppContext) {
    let (handle, desk) = demo(cx);
    let path = cx.read(|cx| desk.read(cx).config_path.clone().unwrap());
    let mut config = Config::load(&path).unwrap();
    config.desk_mut(PAY).unwrap().remove_tracker("jira").unwrap();
    config.save(&path).unwrap();
    cx.executor().advance_clock(Duration::from_secs(1));
    cx.run_until_parked();
    frame(cx, handle, |window, cx| desk.update(cx, |desk, cx| desk.switch_desk(PAY, window, cx)));
    frame(cx, handle, |window, cx| {
        let refresh = window.find("tickets-refresh");
        assert_eq!(refresh.label(), Some("Refresh tickets"));
        assert_eq!(refresh.disabled(), Some(true));
        let connect = window.within("tickets-connect");
        assert_eq!(connect.find("tickets-connect-message").label(), Some("No tracker is connected to Pay"));
        let command = connect.find("tickets-connect-command").bounds();
        let copy = connect.find("tickets-copy-token-command").bounds();
        assert!((command.center().y - copy.center().y).abs() <= px(2.), "the command and Copy must stay on the same row");
        assert!(command.right() <= copy.left() && copy.right() <= window.find("tickets-connect").bounds().right());
        assert!(window.try_find("tickets-list").is_none());
        window.click("tickets-copy-token-command", cx);
        let copied = cx.read_from_clipboard().and_then(|item| item.text()).unwrap();
        assert_eq!(copied, Token { name: JIRA_API_TOKEN.into(), found: false }.add_command());
        window.click("tickets-connect-jira", cx);
        window.render_frame(cx);
        window.find("settings-draft");
    });
}

#[gpui_kit::test]
fn an_empty_view_reports_a_project_problem_in_its_desk_by_accessible_name(cx: &mut TestAppContext) {
    use hj_desk_core::config::Project;

    const EMPTY: &str = "No tickets in this view";
    const REASON: &str = "example.atlassian.net has no project OPS, or this account cannot see it";

    let (handle, desk) = demo(cx);
    let path = cx.read(|cx| desk.read(cx).config_path.clone().unwrap());
    let mut config = Config::load(&path).unwrap();
    let configured = config.desk_mut(PAY).unwrap();
    configured.projects.push(Project { key: "OPS".into(), tracker: configured.views[0].tracker.clone(), ..Project::default() });
    configured.views[0].query = "project = OPS".into();
    config.save(&path).unwrap();
    cx.executor().advance_clock(Duration::from_secs(1));
    cx.run_until_parked();
    frame(cx, handle, |window, cx| desk.update(cx, |desk, cx| desk.switch_desk(PAY, window, cx)));
    cx.run_until_parked();
    frame(cx, handle, |window, cx| {
        desk.update(cx, |desk, cx| {
            Arc::make_mut(&mut desk.snapshot).status_problems.insert("ABC".into(), "Unrelated workflow error".into());
            cx.notify();
        });
        window.render_frame(cx);
        let pane = window.within("tickets-pane");
        pane.find_by_label(EMPTY);
        assert!(pane.try_find_by_label("Open settings").is_none());
    });
    frame(cx, handle, |window, cx| {
        desk.update(cx, |desk, cx| {
            Arc::make_mut(&mut desk.snapshot).status_problems.insert("OPS".into(), REASON.into());
            cx.notify();
        });
        window.render_frame(cx);
        let mut pane = window.within("tickets-pane");
        pane.find_by_label(REASON);
        assert!(pane.try_find_by_label(EMPTY).is_none());
        let settings = pane.find_by_label("Open settings");
        pane.click(settings.path().last().unwrap().clone(), cx);
        window.render_frame(cx);
        assert_eq!(window.find("settings-desk").value(), Some(PAY));
        window.find("settings-connect-jira");
    });
}

#[gpui_kit::test]
fn ticket_actions_get_the_workflow_of_the_ticket_key_project(cx: &mut TestAppContext) {
    let (handle, desk) = demo(cx);
    for (tab, key, expected) in [
        (SHOP, "ABC-134", &["진행 중", "리뷰 중", "dev 반영", "완료"][..]),
        (SHOP, "PAY-21", &["진행 중", "QA", "완료"][..]),
        (PAY, "PAY-21", &["진행 중", "QA", "완료"][..]),
    ] {
        frame(cx, handle, |window, cx| desk.update(cx, |desk, cx| desk.switch_desk(tab, window, cx)));
        cx.run_until_parked();
        frame(cx, handle, |window, cx| window.right_click(format!("tickets-row-{key}"), cx));
        cx.run_until_parked();
        frame(cx, handle, |window, cx| {
            window.within("popup-menu").find_by_label("Status");
            let pane = &desk.read(cx).tickets;
            let ticket = pane.all().iter().find(|ticket| ticket.key.as_str() == key).unwrap();
            let Some(Target::Ticket { transitions, .. }) = pane.cached_target(ticket) else { panic!("the workflow must be loaded") };
            assert_eq!(transitions.iter().map(|transition| transition.name.as_str()).collect::<Vec<_>>(), expected);
            window.press("escape", cx);
        });
    }
}

#[gpui_kit::test]
fn configured_tabs_run_their_own_queries(cx: &mut TestAppContext) {
    let (handle, desk) = demo(cx);
    let path = cx.read(|cx| desk.read(cx).config_path.clone().unwrap());
    let args = ["view", "add", "--desk", SHOP, "--id", "sprint", "--name", "Sprint", "--query", "PAY", "--group-by", "sprint"].map(str::to_owned);
    hj_desk_core::cli::run(&args, &path).unwrap();
    cx.executor().advance_clock(Duration::from_secs(1));
    cx.run_until_parked();
    frame(cx, handle, |window, cx| {
        window.find("tickets-row-ABC-134");
        let mut tabs = window.within("tickets-views");
        assert_eq!(tabs.find_by_label("Mine").selected(), Some(true));
        let sprint = tabs.find_by_label("Sprint");
        tabs.click(sprint.path().last().unwrap().clone(), cx);
    });
    cx.run_until_parked();
    frame(cx, handle, |window, _| {
        assert_eq!(window.within("tickets-views").find_by_label("Sprint").selected(), Some(true));
        window.find("tickets-row-PAY-22");
        assert!(window.try_find("tickets-row-ABC-134").is_none());
    });
}

#[gpui_kit::test]
fn grouping_counts_fold_and_persist(cx: &mut TestAppContext) {
    let (handle, desk) = demo(cx);
    let path = cx.read(|cx| desk.read(cx).config_path.clone().unwrap());
    frame(cx, handle, |window, cx| {
        let group = window.find("tickets-group-할 일");
        assert_eq!(group.bounds().size.height, px(ROW_HEIGHT));
        assert_eq!(group.label(), Some("Collapse 할 일, 3 tickets"));
        window.click("tickets-group-할 일", cx);
        assert!(window.try_find("tickets-row-ABC-134").is_none());
        window.click("tickets-group-by-sprint", cx);
    });
    cx.run_until_parked();
    let config = Config::load(&path).unwrap();
    assert_eq!(config.desk(SHOP).unwrap().views.iter().find(|view| view.id == "mine").unwrap().group_by, GroupBy::Sprint);
    assert_eq!(config.desk(PAY).unwrap().views[0].group_by, GroupBy::Status);
    cx.executor().advance_clock(Duration::from_secs(1));
    cx.run_until_parked();
    frame(cx, handle, |window, _| {
        window.find("tickets-group-Sprint 42");
        window.find("tickets-row-ABC-134");
        assert!(window.try_find("tickets-group-할 일").is_none());
    });
}

#[gpui_kit::test]
fn s135_sprint_status_uses_a_fifteen_pixel_outline(cx: &mut TestAppContext) {
    let (handle, _) = demo(cx);
    frame(cx, handle, |window, cx| {
        let mut tabs = window.within("tickets-views");
        let sprint = tabs.find_by_label("Sprint");
        tabs.click(sprint.path().last().unwrap().clone(), cx);
    });
    cx.run_until_parked();
    frame(cx, handle, |window, cx| {
        let scale = window.scale_factor();
        let label = window.within("tickets-row-ABC-136").find("tickets-row-status").bounds().scale(scale);
        assert!(
            window.painted_quads().iter().any(|quad| {
                let bounds = quad.bounds;
                bounds.size.height == CHIP_H.to_pixels(window.rem_size()).scale(scale)
                    && bounds.left() <= label.left()
                    && bounds.right() >= label.right()
                    && bounds.center().y == label.center().y
                    && quad.border_color == cx.theme().info
                    && quad.background.is_transparent()
            }),
            "Sprint status should be a 15 px outline, not a filled PR-style chip"
        );
    });
}

#[gpui_kit::test]
fn status_grouping_leaves_more_title_room_and_sprint_groups_show_their_mix(cx: &mut TestAppContext) {
    let (handle, _desk) = demo(cx);
    let mut status_width = px(0.);
    let statuses = ["할 일", "진행 중", "리뷰 중", "dev 반영", "완료"];
    let sprints =
        [("Sprint 41", "0 to do, 1 in progress, 1 done"), ("Sprint 42", "3 to do, 2 in progress, 0 done"), ("No sprint", "0 to do, 2 in progress, 0 done")];
    frame(cx, handle, |window, cx| {
        assert_eq!(window.find("tickets-row-ABC-134").label(), Some("ABC-134: Fix login redirect loop, 할 일"));
        assert!(window.within("tickets-row-ABC-134").try_find("tickets-row-status").is_none());
        for title in &statuses[..3] {
            let dot = window.find(SharedString::from(format!("tickets-group-dot-{title}"))).bounds();
            assert_eq!((dot.size.width, dot.size.height), (px(8.), px(8.)));
        }
        let group = window.find("tickets-group-할 일");
        assert_eq!(group.label(), Some("Collapse 할 일, 3 tickets"));
        assert_eq!(group.bounds().size.height, px(ROW_HEIGHT));
        status_width = window.within("tickets-row-ABC-136").find("tickets-summary").bounds().size.width;
        for (title, _) in sprints {
            assert!(window.try_find(SharedString::from(format!("tickets-group-bar-{title}"))).is_none());
        }
        // The last groups can be outside the virtualized viewport when the PR pane is open.
        window.scroll("tickets-list", ScrollDelta::Pixels(point(px(0.), px(-1000.))), cx);
        window.render_frame(cx);
        for title in &statuses[3..] {
            let dot = window.find(SharedString::from(format!("tickets-group-dot-{title}"))).bounds();
            assert_eq!((dot.size.width, dot.size.height), (px(8.), px(8.)));
        }
        window.scroll("tickets-list", ScrollDelta::Pixels(point(px(0.), px(1000.))), cx);
        window.click("tickets-group-by-sprint", cx);
    });
    cx.run_until_parked();
    cx.executor().advance_clock(Duration::from_secs(1));
    cx.run_until_parked();
    frame(cx, handle, |window, cx| {
        assert_eq!(window.within("tickets-row-ABC-134").find("tickets-row-status").label(), Some("할 일"));
        assert!(window.within("tickets-row-ABC-136").find("tickets-summary").bounds().size.width < status_width);
        for title in statuses {
            assert!(window.try_find(SharedString::from(format!("tickets-group-dot-{title}"))).is_none());
        }
        for (title, label) in sprints {
            let id = SharedString::from(format!("tickets-group-bar-{title}"));
            if window.try_find(id.clone()).is_none() {
                window.scroll("tickets-list", ScrollDelta::Pixels(point(px(0.), px(-1000.))), cx);
                window.render_frame(cx);
            }
            let bar = window.find(id);
            assert_eq!(bar.label(), Some(label));
            assert_eq!((bar.bounds().size.width, bar.bounds().size.height), (px(48.), px(4.)));
        }
        window.scroll("tickets-list", ScrollDelta::Pixels(point(px(0.), px(1000.))), cx);
        window.render_frame(cx);
        assert_eq!(window.find("tickets-group-Sprint 42").label(), Some("Collapse Sprint 42, 5 tickets"));
        window.click("tickets-group-Sprint 42", cx);
        assert_eq!(window.find("tickets-group-bar-Sprint 42").label(), Some("3 to do, 2 in progress, 0 done"));
        window.click("tickets-group-by-none", cx);
    });
    cx.run_until_parked();
    cx.executor().advance_clock(Duration::from_secs(1));
    cx.run_until_parked();
    frame(cx, handle, |window, _| {
        assert!(window.try_find("tickets-group-Sprint 42").is_none());
        assert!(window.try_find("tickets-group-bar-Sprint 42").is_none());
    });
}

#[gpui_kit::test]
fn spacing_tickets_header_has_a_full_width_border_and_a_12_pixel_tab_inset(cx: &mut TestAppContext) {
    let (handle, _) = demo(cx);
    frame(cx, handle, |window, cx| {
        let header = window.find("tickets-header").bounds();
        assert_eq!(header.size.height, px(32.));
        let first = window.within("tickets-views").find_by_label("Mine").bounds();
        assert_eq!(first.left() - header.left(), px(12.));
        let rule = window.find("tickets-header-rule").bounds();
        assert_eq!(rule.left(), header.left());
        assert_eq!(rule.right(), header.right());
        assert_eq!(rule.bottom(), header.bottom());
        assert_eq!(rule.size.height, px(1.));
        let scale = window.scale_factor();
        assert!(
            window.painted_quads().iter().any(|quad| quad.bounds == rule.scale(scale) && quad.background == cx.theme().border.into()),
            "the header paints a full-width bottom border"
        );
    });
}

#[gpui_kit::test]
fn spacing_ticket_groups_and_rows_follow_the_header_without_a_status_strip(cx: &mut TestAppContext) {
    let (handle, _) = demo(cx);
    frame(cx, handle, |window, _| {
        let header = window.find("tickets-header").bounds();
        assert!(window.try_find("tickets-status-bar").is_none());
        assert!(window.try_find("tickets-status-counts").is_none());
        assert!(window.within("desk-status").find("desk-updated").label().unwrap().starts_with("Fetched "));
        let groups = window.find("tickets-groups").bounds();
        let row = window.find("tickets-group-할 일").bounds();
        assert_eq!(groups.top(), header.bottom());
        assert_eq!(groups.size.height, px(24.));
        assert_eq!(row.top() - groups.bottom(), px(4.));
        assert_eq!(row.size.height, px(24.));
        let ticket = window.find("tickets-row-ABC-134").bounds();
        assert_eq!(ticket.size.height, px(24.));
    });
}

#[gpui_kit::test]
fn ticket_rows_stay_cached_across_frames_and_filter_after_folding(cx: &mut TestAppContext) {
    let (handle, desk) = demo(cx);
    frame(cx, handle, |window, cx| {
        let rows = desk.read(cx).tickets.row_storage();
        for _ in 0..2 {
            desk.update(cx, |_, cx| cx.notify());
            window.render_frame(cx);
            assert_eq!(desk.read(cx).tickets.row_storage(), rows);
        }
        window.click("tickets-group-할 일", cx);
        assert!(window.try_find("tickets-row-ABC-134").is_none());
        window.press("cmd-f", cx);
        window.input("PAY", cx);
    });
    cx.run_until_parked();
    frame(cx, handle, |window, cx| {
        window.find("tickets-row-PAY-22");
        window.press("cmd-a", cx);
        window.input("zzz", cx);
    });
    cx.run_until_parked();
    frame(cx, handle, |window, _| assert_eq!(window.find("tickets-empty").label(), Some("No tickets match “zzz”")));
}

#[gpui_kit::test]
fn detail_start_opens_the_existing_form_with_the_ticket(cx: &mut TestAppContext) {
    let (handle, _) = open_work_start_fixture(cx);
    frame(cx, handle, |window, cx| window.click("tickets-row-ABC-1", cx));
    cx.run_until_parked();
    frame(cx, handle, |window, cx| {
        let start = window.find("detail-start-work");
        assert_eq!(start.label(), Some("Start…"));
        assert!(start.bounds().size.width > px(0.));
        window.click("detail-start-work", cx);
    });
    frame(cx, handle, |window, _| {
        let branch = window.find("menu-field-branch");
        assert!(branch.value().unwrap().contains("ABC-1"));
    });
}

#[gpui_kit::test]
fn clicking_one_ticket_reveals_the_action_bar_without_a_checkbox(cx: &mut TestAppContext) {
    let (handle, _) = open_work_start_fixture(cx);
    frame(cx, handle, |window, cx| {
        assert!(window.try_find("tickets-check-ABC-1").is_none());
        assert!(window.try_find("tickets-bulk").is_none());
        window.click("tickets-row-ABC-1", cx);
        assert_eq!(window.find("tickets-row-ABC-1").selected(), Some(true));
        assert_eq!(window.find("tickets-row-ABC-2").selected(), Some(false));
        assert_eq!(window.find("tickets-bulk-count").label(), Some("1 selected"));
        assert_eq!(window.find("tickets-bulk-start-agent").label(), Some("Start with Agent…"));
        assert!(window.try_find("tickets-bulk-clear").is_none());
        window.click("tickets-bulk-actions", cx);
    });
    cx.run_until_parked();
    frame(cx, handle, |window, _| {
        window.within("popup-menu").find_by_label("Status");
    });
}

#[gpui_kit::test]
fn range_spans_visible_groups_and_escape_and_clear_keep_the_focus(cx: &mut TestAppContext) {
    let (handle, desk) = demo(cx);
    frame(cx, handle, |window, cx| {
        let boundary = window.find("tickets-group-진행 중").bounds().center().y;
        assert!(window.find("tickets-row-PAY-21").bounds().center().y < boundary);
        assert!(boundary < window.find("tickets-row-ABC-136").bounds().center().y);
        window.click("tickets-row-ABC-135", cx);
        window.click_with_modifiers("tickets-row-ABC-136", Modifiers { shift: true, ..Default::default() }, cx);
        for key in ["ABC-135", "PAY-21", "ABC-136"] {
            assert_eq!(window.find(format!("tickets-row-{key}")).selected(), Some(true));
        }
        let Some(Target::Tickets { tickets }) = desk.read(cx).selected_ticket_target() else { panic!("expected a bulk target") };
        assert_eq!(tickets.iter().map(|ticket| ticket.key.as_str()).collect::<Vec<_>>(), ["ABC-135", "PAY-21", "ABC-136"]);
        assert_eq!(window.find("tickets-bulk-count").label(), Some("3 selected"));
        let bar = window.find("tickets-bulk").bounds();
        let start = window.find("tickets-bulk-start-agent").bounds();
        assert_eq!(bar.size.height, px(28.));
        assert!(bar.top() < start.top() && start.bottom() < bar.bottom());
        window.press("shift-up", cx);
        assert_eq!(window.find("tickets-bulk-count").label(), Some("2 selected"));
        window.press("shift-down", cx);
        assert_eq!(window.find("tickets-bulk-count").label(), Some("3 selected"));
        window.press("escape", cx);
        assert_eq!(window.find("tickets-bulk-count").label(), Some("1 selected"));
        assert_eq!(window.find("tickets-row-ABC-136").selected(), Some(true));
        window.press("shift-up", cx);
        assert_eq!(window.find("tickets-bulk-count").label(), Some("2 selected"));
        window.click("tickets-bulk-clear", cx);
        assert_eq!(window.find("tickets-bulk-count").label(), Some("1 selected"));
        assert_eq!(window.find("tickets-row-PAY-21").selected(), Some(true));
    });
}

#[gpui_kit::test]
fn command_click_toggles_nonadjacent_tickets_and_remembers_a_selected_focus(cx: &mut TestAppContext) {
    let (handle, desk) = demo(cx);
    frame(cx, handle, |window, cx| {
        let cmd = Modifiers { platform: true, ..Default::default() };
        window.click("tickets-row-ABC-134", cx);
        window.click_with_modifiers("tickets-row-ABC-136", cmd, cx);
        for (key, selected) in [("ABC-134", true), ("ABC-135", false), ("ABC-136", true)] {
            assert_eq!(window.find(format!("tickets-row-{key}")).selected(), Some(selected));
        }
        assert_eq!(window.find("tickets-bulk-count").label(), Some("2 selected"));
        window.click_with_modifiers("tickets-row-ABC-136", cmd, cx);
        assert_eq!(window.find("tickets-bulk-count").label(), Some("1 selected"));
        assert_eq!(desk.read(cx).ui.selected.as_ref().and_then(Selection::ticket_ref).unwrap().0.as_str(), "ABC-134");
        window.click_with_modifiers("tickets-row-ABC-134", cmd, cx);
        assert!(window.try_find("tickets-bulk").is_none());
        assert!(desk.read(cx).ui.selected.is_none());
    });
}

#[gpui_kit::test]
fn start_with_agent_stays_visible_and_disabled_without_a_repository_or_agent(cx: &mut TestAppContext) {
    let (mut config, backend) = crate::demo::build().unwrap();
    config.desk_mut(SHOP).unwrap().repos.clear();
    config.save(&backend.config_path).unwrap();
    let (handle, desk) = super::super::cache_tests::open_with(cx, config, backend, Duration::ZERO);
    wait_for_first_snapshot(cx, &desk);
    frame(cx, handle, |window, cx| {
        desk.update(cx, |desk, cx| {
            Arc::make_mut(&mut desk.snapshot).terminals.clear();
            cx.notify();
        });
        window.click("tickets-row-ABC-134", cx);
        let start = window.find("tickets-bulk-start-agent");
        assert_eq!(start.label(), Some("Start with Agent…"));
        assert_eq!(start.disabled(), Some(true));
        assert_eq!(start.description(), Some("Connect a Git repository to start work"));
        assert!(start.bounds().size.width > px(0.));
    });
}

#[gpui_kit::test]
fn successful_bulk_start_clears_the_ticket_selection(cx: &mut TestAppContext) {
    let (handle, _) = open_work_start_fixture(cx);
    frame(cx, handle, |window, cx| {
        window.click("tickets-row-ABC-1", cx);
        window.click_with_modifiers("tickets-row-ABC-2", Modifiers { platform: true, ..Default::default() }, cx);
        window.click("tickets-bulk-actions", cx);
        click_menu(window, "Start one branch for 2 tickets in shop…", cx);
    });
    cx.run_until_parked();
    frame(cx, handle, |window, cx| {
        assert_eq!(window.find("menu-field-team").label(), Some("Team: Select a team…"));
        window.click("menu-field-team", cx);
        assert!(window.within("popup-menu").find_by_label("bugfix-triage").visible());
        window.press("escape", cx);
        window.click("menu-form-submit", cx);
    });
    cx.run_until_parked();
    frame(cx, handle, |window, _| {
        assert!(window.try_find("tickets-bulk").is_none());
        assert_eq!(window.find("tickets-row-ABC-1").selected(), Some(false));
        assert_eq!(window.find("tickets-row-ABC-2").selected(), Some(false));
    });
}

#[gpui_kit::test]
fn selected_tickets_send_one_bulk_branch_request(cx: &mut TestAppContext) {
    let (handle, desk) = demo(cx);
    frame(cx, handle, |window, cx| {
        window.click("tickets-row-ABC-134", cx);
        assert!(window.try_find("tickets-bulk-actions").is_some());
        window.click_with_modifiers("tickets-row-ABC-135", Modifiers { platform: true, ..Default::default() }, cx);
        assert_eq!(window.find("tickets-bulk-count").label(), Some("2 selected"));
        window.click("tickets-bulk-actions", cx);
        click_menu(window, "Start one branch for 2 tickets in shop…", cx);
    });
    cx.run_until_parked();
    cx.read(|cx| {
        let request = desk.read(cx).menus.last_request.as_ref().unwrap();
        assert_eq!(request.id, "work.start:shop");
        let Target::Tickets { tickets } = &request.target else { panic!("expected a bulk target") };
        assert_eq!(tickets.iter().map(|ticket| ticket.key.as_str()).collect::<Vec<_>>(), ["ABC-134", "ABC-135"]);
    });
}

#[gpui_kit::test]
fn bulk_actions_open_with_the_accessibility_press_events(cx: &mut TestAppContext) {
    use gpui_kit::{Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, PlatformInput};

    let (handle, _) = demo(cx);
    frame(cx, handle, |window, cx| {
        window.click("tickets-row-ABC-134", cx);
        window.click_with_modifiers("tickets-row-ABC-135", Modifiers { platform: true, ..Default::default() }, cx);
        let position = window.find("tickets-bulk-actions").bounds().center();
        // GPUI's AccessKit Click fallback sends these events without moving the cursor first.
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
        window.render_frame(cx);
        let menu = window.within("popup-menu");
        menu.find_by_label("Start one branch for 2 tickets in shop…");
        menu.find_by_label("Move all to status…");
    });
}

#[gpui_kit::test]
fn clicking_and_keyboard_navigation_select_visible_tickets(cx: &mut TestAppContext) {
    let (handle, desk) = demo(cx);
    frame(cx, handle, |window, cx| {
        let summary = window.within("tickets-row-ABC-136").find("tickets-summary");
        assert!(summary.bounds().size.width >= window.rem_size() * 9., "ABC-136 summary must retain 9rem at default width: {summary:?}");
        window.click("tickets-row-ABC-134", cx);
        assert_eq!(
            desk.read(cx).ui.selected,
            Some(Selection::TicketRow { key: TicketKey::parse("ABC-134").unwrap(), source: TrackerSource::new(SHOP, "jira") })
        );
        window.press("down", cx);
        assert_eq!(
            desk.read(cx).ui.selected,
            Some(Selection::TicketRow { key: TicketKey::parse("ABC-135").unwrap(), source: TrackerSource::new(SHOP, "jira") })
        );
        assert_eq!(window.find("tickets-row-ABC-135").selected(), Some(true));
        assert_eq!(window.find("tickets-row-ABC-134").selected(), Some(false));
        window.press("cmd-f", cx);
        window.input("password reset", cx);
    });
    cx.run_until_parked();
    frame(cx, handle, |window, cx| {
        assert_eq!(desk.read(cx).ui.filter, "password reset");
        assert!(window.try_find("tickets-row-ABC-135").is_none());
        assert!(window.try_find("tickets-bulk").is_none());
        window.find("tickets-row-ABC-136");
        window.press("cmd-1", cx);
        window.press("home", cx);
        assert_eq!(
            desk.read(cx).ui.selected,
            Some(Selection::TicketRow { key: TicketKey::parse("ABC-136").unwrap(), source: TrackerSource::new(SHOP, "jira") })
        );
        window.press("enter", cx);
    });
    cx.run_until_parked();
    frame(cx, handle, |window, _| {
        window.within("popup-menu").find_by_label("Status");
    });
}

#[gpui_kit::test]
fn a_ticket_right_click_opens_with_agent_and_workspace(cx: &mut TestAppContext) {
    let (handle, desk) = demo(cx);
    let key = cx.read(|cx| desk.read(cx).snapshot.item("shop", crate::demo::MAIL).unwrap().tickets[0].clone());
    frame(cx, handle, |window, cx| window.right_click(format!("tickets-row-{key}"), cx));
    cx.run_until_parked();
    frame(cx, handle, |window, _| {
        let popup = window.within("popup-menu");
        let heading = popup.find_by_label("Agent & Workspace").bounds();
        let first = popup.find_by_label("Go to agent (pi, blocked)").bounds();
        let ticket = popup.find_by_label("Ticket").bounds();
        assert!(heading.bottom() <= first.top() && first.bottom() <= ticket.top());
        popup.find_by_label("Open with");
    });
}

#[gpui_kit::test]
fn copying_multiple_tickets_uses_visible_order_from_every_menu(cx: &mut TestAppContext) {
    let (handle, desk) = demo(cx);
    let runner = frame(cx, handle, |window, cx| {
        assert!(window.find("tickets-row-ABC-134").bounds().top() < window.find("tickets-row-ABC-135").bounds().top());
        window.click("tickets-row-ABC-135", cx);
        window.click_with_modifiers("tickets-row-ABC-134", Modifiers { platform: true, ..Default::default() }, cx);
        assert_eq!(window.find("tickets-bulk-count").label(), Some("2 selected"));
        desk.read(cx).session.as_ref().unwrap().backend.demo_runner.as_ref().unwrap().clone()
    });
    let assert_copied = |before, expected| {
        let commands = runner.commands();
        let copies: Vec<_> = commands[before..].iter().filter(|cmd| cmd.program == "pbcopy").filter_map(|cmd| cmd.stdin.as_deref()).collect();
        assert_eq!(copies, [expected]);
    };

    for route in ["tickets-row-ABC-134", "tickets-row-ABC-135", "tickets-bulk-actions", "enter", "cmd-k"] {
        for (label, expected) in
            [("Copy keys", "ABC-134, ABC-135"), ("Copy links", "https://example.atlassian.net/browse/ABC-134, https://example.atlassian.net/browse/ABC-135")]
        {
            let before = runner.commands().len();
            frame(cx, handle, |window, cx| match route {
                "tickets-bulk-actions" => window.click(route, cx),
                "enter" => {
                    let focus = desk.read(cx).tickets.focus.clone();
                    focus.focus(window, cx);
                    window.press(route, cx);
                }
                "cmd-k" => window.press(route, cx),
                _ => window.right_click(route, cx),
            });
            cx.run_until_parked();
            if route == "cmd-k" {
                frame(cx, handle, |window, cx| window.input(label, cx));
                frame(cx, handle, |window, cx| {
                    window.within("desk-palette").find_by_label(label);
                    window.press("enter", cx);
                });
            } else {
                frame(cx, handle, |window, cx| {
                    let popup = window.within("popup-menu");
                    assert!(popup.try_find_by_label("Copy key").is_none(), "{route} should act on the whole selection");
                    popup.find_by_label("Move all to status…");
                    click_menu(window, label, cx);
                });
            }
            cx.run_until_parked();
            assert_copied(before, expected);
        }
    }

    let before = runner.commands().len();
    frame(cx, handle, |window, cx| window.right_click("tickets-row-ABC-136", cx));
    cx.run_until_parked();
    frame(cx, handle, |window, cx| {
        let popup = window.within("popup-menu");
        assert!(popup.try_find_by_label("Copy keys").is_none());
        assert!(popup.try_find_by_label("Copy links").is_none());
        popup.find_by_label("Copy link");
        assert_eq!(window.find("tickets-bulk-count").label(), Some("2 selected"));
        click_menu(window, "Copy key", cx);
    });
    cx.run_until_parked();
    assert_copied(before, "ABC-136");
}

#[gpui_kit::test]
fn right_click_supplies_real_transitions_and_reuses_the_read(cx: &mut TestAppContext) {
    const ROW: &str = "tickets-row-ABC-134";
    let (handle, desk) = demo(cx);
    frame(cx, handle, |window, cx| window.click(ROW, cx));
    for _ in 0..2 {
        let before = frame(cx, handle, |window, cx| {
            assert_eq!(window.find("tickets-bulk-count").label(), Some("1 selected"));
            let before = desk.read(cx).tickets.selected_row_queries.get();
            window.right_click(ROW, cx);
            before
        });
        cx.run_until_parked();
        frame(cx, handle, |window, cx| {
            window.within("popup-menu").find_by_label("Status");
            assert_eq!(desk.read(cx).tickets.selected_row_queries.get(), before, "single-ticket right-click should use the clicked row index");
            click_menu(window, "Start work in shop…", cx);
        });
        cx.run_until_parked();
        cx.read(|cx| {
            let request = desk.read(cx).menus.last_request.as_ref().unwrap();
            let Target::Ticket { ticket, transitions } = &request.target else { panic!("expected a ticket target") };
            assert_eq!(ticket.key.as_str(), "ABC-134");
            assert!(!transitions.is_empty());
            assert_eq!(desk.read(cx).tickets.transition_loads, 1);
        });
        frame(cx, handle, |window, cx| window.press("escape", cx));
    }
}

#[gpui_kit::test]
fn deploy_wait_tag_tracks_the_poll_and_gives_the_title_priority(cx: &mut TestAppContext) {
    use hj_desk_core::forge::MergeStrategy;

    let (handle, desk) = demo(cx);
    // At 1440 the docked Summary shares the width budget with the other panes.
    // Use the wide layout to exercise the same narrow and expanded Ticket widths.
    cx.simulate_window_resize(handle, gpui_kit::size(px(1920.), px(900.)));
    let session = cx.read(|cx| desk.read(cx).session.as_ref().unwrap().clone());
    cx.executor().advance_clock(Duration::from_secs(1));
    cx.run_until_parked();
    assert!(session.backend.automation_state.exists(), "the first poll takes a baseline");
    session.backend.forges["shop"].merge(7, MergeStrategy::Squash).unwrap();
    frame(cx, handle, |window, cx| window.press("cmd-r", cx));
    cx.run_until_parked();

    const ROW: &str = "tickets-row-ABC-140";
    const BADGE: &str = "tickets-waiting-deploy";
    frame(cx, handle, |window, cx| {
        let rem = window.rem_size();
        let divider = |window: &mut Window| {
            let pane = window.find("tickets-pane").bounds();
            point(pane.right(), pane.center().y)
        };
        let seam = divider(window);
        window.drag(seam, point(seam.x - rem * 10., seam.y), cx);
        window.render_frame(cx);
        let row = window.find(ROW);
        assert!(row.bounds().size.width <= rem * 20., "the ticket pane is at its minimum width");
        assert!(row.label().is_some_and(|label| label.ends_with(", waiting for deploy")));
        assert!(window.within(ROW).find("tickets-summary").bounds().size.width >= rem * 9.);
        assert!(window.within(ROW).try_find(BADGE).is_none_or(|badge| badge.bounds().top() >= row.bounds().bottom()));

        let seam = divider(window);
        window.drag(seam, point(seam.x + rem * 12., seam.y), cx);
        window.render_frame(cx);
        let before = desk.read(cx).menus.waiting_queries;
        for _ in 0..5 {
            desk.update(cx, |_, cx| cx.notify());
            window.render_frame(cx);
            let row = window.find(ROW).bounds();
            let badge = window.within(ROW).find(BADGE);
            assert!(badge.visible() && badge.bounds().bottom() <= row.bottom() && badge.bounds().right() <= row.right());
            assert_eq!(window.find_all(BADGE).len(), 1, "only ABC-140 waits");
        }
        assert_eq!(desk.read(cx).menus.waiting_queries, before, "painting must use the cached waiting set");
    });

    let answer = session.backend.automation_state.parent().unwrap().join(crate::demo::SLACK_ANSWER);
    std::fs::write(answer, r#"{"ok":true,"messages":[{"ts":"1800000100.000100","text":"Deploy finished: shop dev"}]}"#).unwrap();
    cx.executor().advance_clock(Duration::from_secs(session.config.poll_interval()));
    cx.run_until_parked();
    frame(cx, handle, |window, _| {
        assert!(window.find(ROW).label().is_some_and(|label| label.ends_with("dev 반영")));
        assert!(window.find_all(BADGE).is_empty());
    });
}

#[gpui_kit::test]
fn taking_a_ticket_moves_it_to_in_progress(cx: &mut TestAppContext) {
    let (handle, desk) = demo(cx);
    frame(cx, handle, |window, cx| window.right_click("tickets-row-ABC-134", cx));
    cx.run_until_parked();
    frame(cx, handle, |window, cx| click_menu(window, "Start work in shop…", cx));
    cx.run_until_parked();
    frame(cx, handle, |window, cx| {
        assert_eq!(window.find("menu-field-status").checked(), Some(true));
        window.click("menu-form-submit", cx);
    });
    cx.run_until_parked();
    frame(cx, handle, |window, cx| {
        let ticket = desk.read(cx).tickets.all().iter().find(|ticket| ticket.key.as_str() == "ABC-134").unwrap();
        assert_eq!(ticket.status.name, "진행 중");
        assert!(window.find("tickets-row-ABC-134").bounds().top() > window.find("tickets-group-진행 중").bounds().top());
    });
}

#[gpui_kit::test]
fn provider_status_change_moves_the_ticket_to_another_group(cx: &mut TestAppContext) {
    let (handle, desk) = demo(cx);
    let key = TicketKey::parse("ABC-134").unwrap();
    let group_counts = |desk: &HjDesk| {
        desk.tickets
            .rows
            .iter()
            .filter_map(|row| match row {
                TicketRow::Group { title, count, .. } if title == "할 일" || title == "진행 중" => Some(*count),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    cx.read(|cx| assert_eq!(group_counts(desk.read(cx)), [3, 2]));
    let backend = cx.read(|cx| desk.read(cx).session.as_ref().unwrap().backend.clone());
    assert!(backend.trackers.of("ABC").unwrap().transition_to(&key, "진행 중").unwrap());
    frame(cx, handle, |window, cx| {
        let sources = BTreeSet::from([TrackerSource::new(SHOP, "jira")]);
        desk.update(cx, |desk, cx| desk.invalidate_ticket_views(&sources, window, cx));
        desk.update(cx, |desk, cx| desk.invalidate_ticket_views(&sources, window, cx));
    });
    cx.run_until_parked();
    frame(cx, handle, |window, cx| {
        assert_eq!(group_counts(desk.read(cx)), [2, 3]);
        assert!(window.find("tickets-row-ABC-134").bounds().top() > window.find("tickets-group-진행 중").bounds().top());
    });
}
