use super::*;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AnyWindowHandle, Bounds, TestAppContext, point};
use hj_desk_core::{git, herdr, ticket::TicketKey, workitem};
use serde_json::{Value, json};
use std::time::Instant;

pub(super) fn open_with(cx: &mut TestAppContext, config: Config, backend: Backend, connect_delay: Duration) -> (AnyWindowHandle, Entity<HjDesk>) {
    let open = cx.update(|cx| {
        gpui_kit::init(cx);
        init(cx);
        let mut options = window_options(cx);
        options.window_bounds = Some(WindowBounds::Windowed(Bounds::new(point(px(0.), px(0.)), size(px(1440.), px(900.)))));
        let config_path = backend.config_path.clone();
        let state_dir = backend.state_dir.clone();
        let clock = cx.background_executor().clone();
        let connect = cx.background_spawn(async move {
            if !connect_delay.is_zero() {
                // Hold the connector before constructing the live Backend, not after it.
                clock.timer(connect_delay).await;
            }
            let live = (backend.reconnect)(&config);
            Session::new(config, Arc::new(live))
        });
        let initial = InitialSession { config_path, state_dir, connect };
        gpui_kit::open_window(options, cx, |window, cx| cx.new(|cx| HjDesk::open(true, Some(initial), window, cx)))
    });
    cx.foreground_executor().block_test(open).expect("open the demo test window")
}

fn tickets(config: &Config, backend: &Backend) -> model::TicketView {
    let desk = config.desk(demo::SHOP).unwrap();
    let view = &desk.views[0];
    model::TicketView {
        tracker_id: view.tracker.clone(),
        tracker: desk.tracker(&view.tracker).unwrap().clone(),
        query: view.query.clone(),
        group_by: view.group_by,
        fetched_at: time::now(),
        tickets: backend.trackers.search(demo::SHOP, &view.tracker, &view.query).unwrap(),
    }
}

#[gpui_kit::test]
fn saved_zoom_is_applied_before_the_first_frame(cx: &mut TestAppContext) {
    let (config, backend) = demo::build().unwrap();
    let state_dir = backend.state_dir.clone();
    hj_desk_core::store::save(&state_dir, ZOOM_STATE, ZOOM_STATE_VERSION, &-2_i8).unwrap();
    let (handle, desk) = open_with(cx, config, backend, Duration::from_secs(60));
    // Do not run the executor. The fixture's connector remains pending even if the first frame runs effects.
    cx.update_window(handle, |_, window, cx| {
        assert!(desk.read(cx).session.is_none());
        assert_eq!(desk.read(cx).zoom_level, -2);
        assert_eq!(window.rem_size(), zoom_rem(-2));
        assert_eq!(cx.theme().font_size, zoom_rem(-2));
        assert_eq!(cx.theme().notification.margins.bottom, FOOTER_H.to_pixels(zoom_rem(-2)) + px(8.));
        window.render_frame(cx);
        assert_eq!(window.rem_size(), zoom_rem(-2));
    })
    .unwrap();
}

#[gpui_kit::test]
fn cached_work_and_tickets_render_before_connecting(cx: &mut TestAppContext) {
    let (mut config, backend) = demo::build().unwrap();
    let mut snapshot = model::load(&config, &backend, Prs::Fetch);
    let mut cached_only = snapshot.item("shop", demo::MAIL).unwrap().clone();
    cached_only.branch = "feature/ABC-999-cached-only".into();
    cached_only.tickets = vec![TicketKey::parse("ABC-999").unwrap()];
    let local = cached_only.local.as_mut().unwrap();
    local.name.clone_from(&cached_only.branch);
    local.committed_at += 86_400;
    snapshot.repos.iter_mut().find(|repo| repo.id == "shop").unwrap().branches.push(local.clone());
    snapshot.items.insert(0, cached_only);
    let mut cached_tickets = tickets(&config, &backend);
    cached_tickets.tickets.retain(|ticket| ticket.key.as_str() == "ABC-136");
    let mut cached_only = cached_tickets.tickets[0].clone();
    cached_only.key = TicketKey::parse("ABC-999").unwrap();
    cached_tickets.tickets.push(cached_only);
    let desk = config.desk(demo::SHOP).unwrap();
    let mut stale_view = cached_tickets.clone();
    stale_view.tickets.truncate(1);
    stale_view.tickets[0].key = TicketKey::parse("ABC-998").unwrap();
    let sprint = &desk.views[1];
    stale_view.query.clone_from(&sprint.query);
    stale_view.group_by = sprint.group_by;
    model::save_cache(&backend.state_dir, &config, desk, &snapshot, Some((desk.views[0].id.clone(), cached_tickets))).unwrap();
    model::save_cache(&backend.state_dir, &config, desk, &snapshot, Some((sprint.id.clone(), stale_view))).unwrap();
    config.desk_mut(demo::SHOP).unwrap().views[1].query = "sprint in openSprints()".into();
    config.save(&backend.config_path).unwrap();
    let delay = Duration::from_secs(10);
    let (handle, desk) = open_with(cx, config, backend, delay);
    let work = "work-item-shop-feature/ABC-999-cached-only";
    let ticket = "tickets-row-ABC-999";
    cx.run_until_parked();
    cx.read(|cx| {
        let desk = desk.read(cx);
        assert!(desk.session.is_none());
        assert!(desk.herdr.is_none());
        assert!(desk.git_watch.is_none());
    });
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.find(work).bounds().size.width > px(0.));
        assert!(window.find(ticket).bounds().size.width > px(0.));
        assert!(window.find("desk-updated").label().unwrap().ends_with(" · cached"));
        desk.update(cx, |desk, cx| desk.switch_ticket_view(1, window, cx));
        window.render_frame(cx);
        assert!(window.try_find("tickets-row-ABC-998").is_none(), "the saved query no longer matches this View");
        desk.update(cx, |desk, cx| desk.switch_ticket_view(0, window, cx));
        window.render_frame(cx);
        assert!(window.find(ticket).bounds().size.width > px(0.));
        window.click("tickets-row-ABC-136", cx);
        assert_eq!(window.find("tickets-row-ABC-136").selected(), Some(true));
        assert_eq!(window.find("detail-title").label(), Some("ABC-136"));
        for id in ["tickets-bulk-start-agent", "tickets-bulk-actions"] {
            let button = window.find(id);
            assert_eq!(button.disabled(), Some(true), "{id} before connecting");
            assert_eq!(button.description(), Some("Wait for HjDesk to connect"));
        }
    })
    .unwrap();
    cx.executor().advance_clock(delay);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find(work).is_none());
        assert!(window.try_find(ticket).is_none());
        window.find(format!("work-item-shop-{}", demo::MAIL));
        assert_eq!(window.find("tickets-row-ABC-136").selected(), Some(true), "connecting preserves the selected ticket");
        assert!(!window.find("desk-updated").label().unwrap().contains("cached"));
        for id in ["tickets-bulk-start-agent", "tickets-bulk-actions"] {
            let button = window.find(id);
            assert_ne!(button.disabled(), Some(true), "{id} after connecting");
            assert_eq!(button.description(), None);
        }
        window.click("tickets-bulk-actions", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.within("popup-menu").find_by_label("Status");
        window.press("escape", cx);
        window.click("tickets-bulk-start-agent", cx);
        window.find("start-auto-dialog");
    })
    .unwrap();
}

#[gpui_kit::test]
fn switching_between_saved_ticket_bodies_does_not_wait_for_connection(cx: &mut TestAppContext) {
    let (config, backend) = demo::build().unwrap();
    let mut snapshot = model::load(&config, &backend, Prs::Fetch);
    let source = hj_desk_core::ticket::TrackerSource::new(demo::SHOP, "jira");
    let connection = model::TicketConnection::from_source(&config, source.clone()).unwrap();
    let saved = [("ABC-136", "The first body was saved before connecting."), ("ABC-135", "This is the second saved body.")];
    for (key, body) in saved {
        let key = TicketKey::parse(key).unwrap();
        let mut detail = model::load_ticket_detail(&backend, &key, Some(&source)).unwrap();
        detail.ticket.source = None;
        detail.ticket.description = body.into();
        snapshot.remember_ticket_detail(connection.clone(), detail);
    }
    let shop = config.desk(demo::SHOP).unwrap();
    model::save_cache(&backend.state_dir, &config, shop, &snapshot, Some((shop.views[0].id.clone(), tickets(&config, &backend)))).unwrap();
    let (handle, desk) = open_with(cx, config, backend, Duration::from_secs(10));
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        for (key, body) in saved {
            window.click(format!("tickets-row-{key}"), cx);
            window.render_frame(cx);
            assert_eq!(window.find("detail-title").label(), Some(key));
            window.within("detail-ticket-description").find_by_label(body);
            assert!(window.try_find("detail-loading").is_none());
        }
        assert!(desk.read(cx).session.is_none(), "a connector was not needed to display either saved body");
    })
    .unwrap();
}

#[gpui_kit::test]
fn inactive_desk_switches_to_its_disk_snapshot_before_any_tracker_connects(cx: &mut TestAppContext) {
    let (config, backend) = demo::build().unwrap();
    let snapshot = model::load(&config, &backend, Prs::Fetch);
    for (desk, key) in [(demo::SHOP, "ABC-41"), (demo::PAY, "ABC-42")] {
        let desk = config.desk(desk).unwrap();
        let view = &desk.views[0];
        let cached = model::TicketView {
            tracker_id: view.tracker.clone(),
            tracker: desk.tracker(&view.tracker).unwrap().clone(),
            query: view.query.clone(),
            group_by: view.group_by,
            fetched_at: time::now(),
            tickets: vec![hj_desk_core::fixture::ticket(key, "Saved before launch", "할 일", None)],
        };
        model::save_cache(&backend.state_dir, &config, desk, &snapshot, Some((view.id.clone(), cached))).unwrap();
    }
    let (handle, desk) = open_with(cx, config, backend, Duration::from_secs(10));
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.find("tickets-row-ABC-41");
        let pay = window.within("desk-tabs").find_by_label(demo::PAY).path().last().unwrap().clone();
        window.within("desk-tabs").click(pay, cx);
        window.render_frame(cx);
        window.find("tickets-row-ABC-42");
        assert!(window.try_find("tickets-row-ABC-41").is_none());
        assert_eq!(window.within("desk-tabs").find_by_label(demo::PAY).selected(), Some(true));
        assert!(desk.read(cx).session.is_none());
        assert!(desk.read(cx).snapshot.repos.iter().all(|repo| repo.id == "pay"));
    })
    .unwrap();
}

#[gpui_kit::test]
fn cached_tickets_keep_their_rows_and_age_without_a_background_error_banner(cx: &mut TestAppContext) {
    use hj_desk_providers::{
        http::{self, Http, Request},
        jira::Jira,
    };
    use std::sync::atomic::{AtomicBool, Ordering};

    struct SearchHttp(Arc<AtomicBool>);
    impl Http for SearchHttp {
        fn send(&self, request: &Request) -> anyhow::Result<Value> {
            if !request.url.ends_with("/search/jql") {
                return Ok(json!([]));
            }
            if self.0.load(Ordering::Relaxed) {
                return http::parse_response("Jira search", 401, "expired token");
            }
            Ok(json!({"issues": [{"key": "ABC-136", "fields": {"summary": "Live ticket"}}]}))
        }
    }

    let (config, mut backend) = demo::build().unwrap();
    let mut cached = tickets(&config, &backend);
    cached.fetched_at = time::now() - 7260;
    cached.tickets.truncate(1);
    cached.tickets[0].key = TicketKey::parse("ABC-999").unwrap();
    let desk = config.desk(demo::SHOP).unwrap();
    let snapshot = model::load(&config, &backend, Prs::Fetch);
    model::save_cache(&backend.state_dir, &config, desk, &snapshot, Some((desk.views[0].id.clone(), cached))).unwrap();

    let expired = Arc::new(AtomicBool::new(true));
    let http = Arc::new(SearchHttp(expired.clone()));
    let reconnect = backend.reconnect.clone();
    backend.reconnect = Arc::new(move |config| {
        let mut backend = reconnect(config);
        let tracker = Jira::new(http.clone(), "https://example.atlassian.net", "demo@example.test", "demo", None);
        backend.trackers.connect_tracker(demo::SHOP, "jira", Ok(Arc::new(tracker)));
        backend
    });
    let (handle, desk) = open_with(cx, config, backend, Duration::ZERO);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(!window.find("desk-updated").label().unwrap().contains("cached"), "the Work Snapshot has already refreshed");
        window.find("tickets-row-ABC-999");
        assert_eq!(window.within("desk-status").find("tickets-cached-age").label(), Some("Tickets cached · fetched 2h ago"));
        assert!(window.try_find("tickets-cached-error").is_none(), "a failed background search must be silent");
        expired.store(false, Ordering::Relaxed);
        desk.update(cx, |desk, cx| desk.refresh_active_desk(window, cx));
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.find("tickets-row-ABC-136");
        assert!(window.try_find("tickets-row-ABC-999").is_none());
        assert!(window.try_find("tickets-cached-age").is_none());
        assert!(window.try_find("tickets-cached-error").is_none());
    })
    .unwrap();
}

#[gpui_kit::test]
fn a_commit_in_a_linked_worktree_updates_the_visible_work_row(cx: &mut TestAppContext) {
    let (config, backend) = demo::build().unwrap();
    let runner = backend.runner.clone();
    let root = backend.state_dir.clone();
    let (handle, desk) = open_with(cx, config, backend, Duration::ZERO);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    let subject = "watch-freshness-proof";
    let work = format!("work-item-shop-{}", demo::MAIL);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.press("cmd-f", cx);
        window.input(subject, cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find(work.clone()).is_none());
    })
    .unwrap();
    runner
        .run(&git::git(&root.join("shop.worktrees/feature-abc-136-password-reset-mail")).args(["commit", "--allow-empty", "-m", subject]))
        .unwrap()
        .ok()
        .unwrap();
    // Wall-clock latency is measured in the e2e bundle; give a contended test runner time to draw.
    let start = Instant::now();
    loop {
        cx.executor().advance_clock(Duration::from_millis(10));
        cx.run_until_parked();
        let shown = cx
            .update_window(handle, |_, window, cx| {
                window.render_frame(cx);
                window.try_find(work.clone()).is_some_and(|row| row.bounds().size.width > px(0.))
            })
            .unwrap();
        if shown {
            break;
        }
        if start.elapsed() >= Duration::from_secs(3) {
            let latest = cx.read(|cx| desk.read(cx).snapshot.item("shop", demo::MAIL).and_then(|item| item.local.as_ref()).map(|local| local.subject.clone()));
            panic!("work row did not pick up the commit; snapshot subject was {latest:?}");
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[gpui_kit::test]
fn git_watch_refresh_counts_commands_and_publishes_only_the_changed_desk(cx: &mut TestAppContext) {
    use hj_desk_core::{
        run::{Cmd, Lines, Output, Runner},
        watch::RepoChanged,
    };
    use std::{
        fs::{self, File},
        os::unix::fs::MetadataExt as _,
        sync::Mutex,
    };

    struct Counted {
        inner: Arc<dyn Runner>,
        calls: Arc<Mutex<Vec<Cmd>>>,
    }
    impl Runner for Counted {
        fn run(&self, cmd: &Cmd) -> anyhow::Result<Output> {
            self.calls.lock().unwrap().push(cmd.clone());
            if cmd.args.ends_with(&["symbolic-ref".to_owned(), "--short".to_owned(), "refs/remotes/origin/HEAD".to_owned()]) {
                return Ok(Output { code: 1, stdout: String::new(), stderr: "fixture has no origin/HEAD".into() });
            }
            self.inner.run(cmd)
        }
        fn lines(&self, cmd: &Cmd) -> anyhow::Result<Lines> {
            self.calls.lock().unwrap().push(cmd.clone());
            self.inner.lines(cmd)
        }
    }

    let (mut config, mut backend) = demo::build().unwrap();
    let state_dir = backend.state_dir.clone();
    let lab = state_dir.join("lab");
    backend.runner.run(&git::git(&state_dir).args(["clone", "--quiet", "shop", "lab"])).unwrap().ok().unwrap();
    config.repos[0].base = None;
    config.repos.push(hj_desk_core::config::Repo { id: "lab".into(), path: lab, forge: None, ..config.repos[0].clone() });
    config.desks.push(hj_desk_core::config::Desk { name: "Lab".into(), repos: vec!["lab".into()], ..Default::default() });
    for project in config.desks.iter_mut().flat_map(|desk| &mut desk.projects) {
        project.deploys.clear();
    }
    config.save(&backend.config_path).unwrap();
    let calls = Arc::new(Mutex::new(Vec::new()));
    let reconnect = backend.reconnect.clone();
    backend.reconnect = Arc::new({
        let calls = calls.clone();
        move |config| {
            let mut backend = reconnect(config);
            backend.runner = Arc::new(Counted { inner: backend.runner.clone(), calls: calls.clone() });
            backend
        }
    });
    let runner = backend.runner.clone();
    let (handle, desk) = open_with(cx, config.clone(), backend, Duration::ZERO);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    cx.update_window(handle, |_, window, cx| {
        desk.update(cx, |desk, cx| {
            // Inject one debounced watch batch after making a real Git change.
            desk.git_watch = None;
            desk.switch_desk(demo::PAY, window, cx);
        });
    })
    .unwrap();
    cx.run_until_parked();
    let before = cx.read(|cx| desk.read(cx).snapshot.clone());
    let shop = config.desk(demo::SHOP).unwrap();
    let old_shop = model::load_cache(&state_dir, &config, shop).unwrap().data;
    assert!(!old_shop.ticket_views.is_empty() && !old_shop.feed.is_empty());
    let files = fs::read_dir(state_dir.join("snapshot"))
        .unwrap()
        .map(|entry| {
            let path = entry.unwrap().path();
            let file = File::open(&path).unwrap();
            (path, file)
        })
        .collect::<Vec<_>>();
    assert_eq!(files.len(), 3);
    runner.run(&git::git(&config.repos[0].path).args(["branch", "s120-measured"])).unwrap().ok().unwrap();
    calls.lock().unwrap().clear();
    cx.update_window(handle, |_, window, cx| desk.update(cx, |desk, cx| desk.git_changed(vec![RepoChanged("shop".into())], window, cx))).unwrap();
    cx.run_until_parked();
    let after = cx.read(|cx| desk.read(cx).snapshot.clone());
    let calls = calls.lock().unwrap();
    let git_calls = |repo: &hj_desk_core::config::Repo| {
        calls.iter().filter(move |cmd| cmd.program == "git" && cmd.args.get(1).is_some_and(|arg| Path::new(arg) == repo.path)).count()
    };
    let totals: Vec<_> = config.repos.iter().map(git_calls).collect();
    let shop_listings = calls
        .iter()
        .filter(|cmd| cmd.args.iter().any(|arg| arg == "refs/heads") && cmd.args.get(1).is_some_and(|arg| Path::new(arg) == config.repos[0].path))
        .count();
    let mut writes: Vec<_> = files
        .into_iter()
        .filter(|(path, original)| path.metadata().unwrap().ino() != original.metadata().unwrap().ino())
        .map(|(path, _)| path.file_stem().unwrap().to_string_lossy().into_owned())
        .collect();
    writes.sort_unstable();
    eprintln!(
        "S120 fixture: config order Shop/Pay/Lab; git calls={totals:?}; Shop branch listings={shop_listings}; replaced caches={} {writes:?}",
        writes.len()
    );
    assert!(after.item("shop", "s120-measured").is_some());
    assert_eq!(after.repo_env("shop").unwrap().base, "main");
    assert_eq!(after.feed, before.feed);
    for repo in ["pay", "lab"] {
        let data = |snapshot: &Snapshot| serde_json::to_value(snapshot.repos.iter().find(|data| data.id == repo).unwrap()).unwrap();
        assert_eq!(data(&after), data(&before));
        assert_eq!(
            after.items.iter().filter(|item| item.repo == repo).collect::<Vec<_>>(),
            before.items.iter().filter(|item| item.repo == repo).collect::<Vec<_>>()
        );
    }
    let new_shop = model::load_cache(&state_dir, &config, shop).unwrap().data;
    assert!(new_shop.item("shop", "s120-measured").is_some());
    assert_eq!(new_shop.feed, old_shop.feed);
    assert_eq!(serde_json::to_value(new_shop.ticket_views).unwrap(), serde_json::to_value(old_shop.ticket_views).unwrap());
    assert!(totals[0] > 0 && totals[1..] == [0, 0], "only the changed repo may issue Git commands");
    assert_eq!(shop_listings, 1, "fallback must reuse the only branch listing");
    assert!(writes.len() == 1 && writes[0].starts_with("shop~"), "only the changed Desk cache may be replaced");
}

#[gpui_kit::test]
fn cache_refresh_persists_herdr_activity_and_cross_desk_terminal_moves(cx: &mut TestAppContext) {
    use std::{fs, os::unix::fs::MetadataExt as _};

    let (mut config, backend) = demo::build().unwrap();
    let state_dir = backend.state_dir.clone();
    let runner = backend.runner.clone();
    let shop = config.repos[0].path.clone();
    let pay = config.repos[1].path.clone();
    let nested = pay.join("nested");
    fs::write(pay.join(".git/info/exclude"), "/nested/\n").unwrap();
    runner.run(&git::git(&state_dir).args(["clone", "--quiet", "shop", "lab"])).unwrap().ok().unwrap();
    config.repos.push(hj_desk_core::config::Repo { id: "lab".into(), path: state_dir.join("lab"), forge: None, ..config.repos[0].clone() });
    config.desks.push(hj_desk_core::config::Desk { name: "Lab".into(), repos: vec!["lab".into()], ..Default::default() });
    for desk in &mut config.desks {
        desk.views.clear();
        desk.projects.clear();
    }
    config.save(&backend.config_path).unwrap();
    let (handle, desk) = open_with(cx, config.clone(), backend, Duration::ZERO);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    cx.run_until_parked();

    let mut terminal: herdr::Terminal = serde_json::from_value(json!({"address":"t-abc", "agent":"pi", "cwd":nested.join("src"), "status":"working"})).unwrap();
    let outside: Vec<_> = (0..500)
        .map(|ix| herdr::Terminal { address: format!("outside-{ix}"), parent: None, cwd: Some(state_dir.join("outside")), ..terminal.clone() })
        .collect();
    let emit = |cx: &mut TestAppContext, terminal: &herdr::Terminal| {
        let terminals: Vec<_> = outside.iter().chain([terminal]).cloned().collect();
        let checks = cx
            .update_window(handle, |_, window, cx| {
                desk.update(cx, |desk, cx| {
                    let spaces = desk.snapshot.herdr_spaces.clone();
                    model::TERMINAL_CACHE_PATH_CHECKS.set(0);
                    desk.apply_herdr(&terminals, &spaces, None, window, cx);
                    model::TERMINAL_CACHE_PATH_CHECKS.get()
                })
            })
            .unwrap();
        cx.run_until_parked();
        checks
    };
    let refresh = |cx: &mut TestAppContext, scoped| {
        cx.update_window(handle, |_, window, cx| {
            desk.update(cx, |desk, cx| {
                if scoped {
                    desk.git_changed(vec![RepoChanged("shop".into())], window, cx);
                } else {
                    desk.refresh(RefreshKind::Keep, window, cx);
                }
            })
        })
        .unwrap();
        cx.run_until_parked();
    };
    let read_cache = |name| model::load_cache(&state_dir, &config, config.desk(name).unwrap()).unwrap().data;
    let linked = |snapshot: &Snapshot| {
        snapshot
            .items
            .iter()
            .flat_map(|item| item.agents.iter().filter(|agent| agent.address == "t-abc").map(|agent| (item.repo.clone(), agent.status.clone().unwrap())))
            .collect::<Vec<_>>()
    };
    let assert_owners = |cx: &TestAppContext, repo: &str, status: &str| {
        let expected = vec![(repo.to_owned(), status.to_owned())];
        assert_eq!(cx.read(|cx| linked(&desk.read(cx).snapshot)), expected, "live owner");
        let persisted = [demo::SHOP, demo::PAY, "Lab"].into_iter().flat_map(|name| linked(&read_cache(name))).collect::<Vec<_>>();
        assert_eq!(persisted, expected, "cache owner and activity must match live");
    };
    emit(cx, &terminal);
    // Seed the old disk projections independently of the Herdr dirty bookkeeping.
    cx.read(|cx| {
        for configured in &config.desks {
            model::save_cache(&state_dir, &config, configured, &desk.read(cx).snapshot, None).unwrap();
        }
    });
    refresh(cx, false);
    assert_owners(cx, "pay", "working");
    let held: BTreeMap<_, _> = fs::read_dir(state_dir.join("snapshot"))
        .unwrap()
        .map(|entry| {
            let path = entry.unwrap().path();
            let file = fs::File::open(&path).unwrap();
            (path, file)
        })
        .collect();
    let unchanged = |prefix: &str| {
        let (path, file) = held.iter().find(|(path, _)| path.file_name().unwrap().to_string_lossy().starts_with(prefix)).unwrap();
        assert_eq!(path.metadata().unwrap().ino(), file.metadata().unwrap().ino(), "{prefix} cache must not be replaced");
    };

    terminal.status = Some("done".into());
    terminal.turn = Some(1);
    let checks = emit(cx, &terminal);
    eprintln!("S120 one status change among {} terminals: {checks} cache path checks", outside.len() + 1);
    assert_eq!(checks, config.repos.len(), "one changed terminal can be tested once per Repository, regardless of total terminals");
    assert_eq!(linked(&read_cache(demo::PAY)), [("pay".into(), "working".into())], "event does not write in the activity hot path");
    refresh(cx, false);
    assert_owners(cx, "pay", "done");
    assert!(read_cache(demo::PAY).terminals.contains(&terminal));
    unchanged("shop~");
    unchanged("lab~");

    for scoped in [true, false] {
        let path = nested.to_str().unwrap();
        runner.run(&git::git(&shop).args(["worktree", "add", "-B", "s120-nested", path, "main"])).unwrap().ok().unwrap();
        refresh(cx, scoped);
        assert_owners(cx, "shop", "done");
        unchanged("lab~");
        runner.run(&git::git(&shop).args(["worktree", "remove", path])).unwrap().ok().unwrap();
        refresh(cx, scoped);
        assert_owners(cx, "pay", "done");
        unchanged("lab~");
    }
}

#[test]
fn older_snapshots_load_without_ticket_parents_or_comment_author_ids_but_unknown_versions_are_ignored() {
    let (config, backend) = demo::build().unwrap();
    let shop = config.desk(demo::SHOP).unwrap();
    let view = &shop.views[0].id;
    let view_data = (view.clone(), tickets(&config, &backend));
    let source = hj_desk_core::ticket::TrackerSource::new(demo::SHOP, "jira");
    let connection = model::TicketConnection::from_source(&config, source.clone()).unwrap();
    let detail_key = TicketKey::parse(hj_desk_core::fixture::demo_keys::RESET_MAIL).unwrap();
    let detail = model::load_ticket_detail(&backend, &detail_key, Some(&source)).unwrap();
    assert!(!detail.comments.is_empty());
    let mut snapshot = model::Snapshot::default();
    assert!(snapshot.remember_ticket_detail(connection.clone(), detail));
    model::save_cache(&backend.state_dir, &config, shop, &snapshot, Some(view_data)).unwrap();
    let path = std::fs::read_dir(backend.state_dir.join("snapshot")).unwrap().next().unwrap().unwrap().path();
    let mut legacy: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    let rows = legacy["data"]["ticket_views"][view]["tickets"].as_array_mut().unwrap();
    assert!(rows.iter().any(|row| !row["parent"].is_null()), "the test must remove actual parent data");
    for row in rows {
        row.as_object_mut().unwrap().remove("parent");
    }
    for version in [5, 6, 7] {
        legacy["version"] = json!(version);
        std::fs::write(&path, serde_json::to_vec(&legacy).unwrap()).unwrap();
        let cache = model::load_cache(&backend.state_dir, &config, shop).unwrap_or_else(|| panic!("snapshot version {version} must still load"));
        assert_eq!(cache.version, version);
        let child_key = hj_desk_core::fixture::demo_keys::RESET_MAIL;
        let child = cache.data.ticket_views[view].tickets.iter().find(|ticket| ticket.key.as_str() == child_key).unwrap();
        assert!(child.parent.is_none());
        assert!(cache.data.ticket_detail(&detail_key, &connection).unwrap().comments.iter().all(|comment| comment.author_id.is_none()));
    }
    for version in [4, 9] {
        legacy["version"] = json!(version);
        std::fs::write(&path, serde_json::to_vec(&legacy).unwrap()).unwrap();
        assert!(model::load_cache(&backend.state_dir, &config, shop).is_none(), "snapshot version {version} must be a cache miss");
    }
}

#[test]
fn demo_snapshot_schema_is_versioned() {
    let (config, backend) = demo::build().unwrap();
    let mut demo = model::load(&config, &backend, Prs::Fetch);
    // Sample the terminal shape even when the event listener owns live Herdr reads.
    demo.terminals = herdr::terminals(backend.runner.as_ref()).unwrap();
    for (env, repo) in demo.envs.iter().zip(&demo.repos) {
        demo.items.retain(|item| item.repo != repo.id);
        demo.items.extend(workitem::build(&repo.id, &repo.branches, &env.worktrees, &repo.prs, &demo.terminals));
    }
    let desk = config.desk(demo::SHOP).unwrap();
    let source = hj_desk_core::ticket::TrackerSource::new(demo::SHOP, "jira");
    let connection = model::TicketConnection::from_source(&config, source.clone()).unwrap();
    let key = TicketKey::parse(hj_desk_core::fixture::DOCUMENT_KEY).unwrap();
    let mut detail = model::load_ticket_detail(&backend, &key, Some(&source)).unwrap();
    detail.ticket.source = None;
    detail.comments.first_mut().unwrap().author_id = Some("fixture-account".into());
    assert!(demo.remember_ticket_detail(connection.clone(), detail.clone()));
    let child_key = TicketKey::parse(hj_desk_core::fixture::demo_keys::RESET_MAIL).unwrap();
    let mut child = model::load_ticket_detail(&backend, &child_key, Some(&source)).unwrap();
    child.ticket.source = None;
    assert_eq!(child.ticket.parent.as_ref().map(|parent| &parent.key), Some(&key));
    assert!(demo.remember_ticket_detail(connection.clone(), child.clone()));
    let candidates = config
        .desks
        .iter()
        .map(|desk| {
            let view = &desk.views[0];
            (hj_desk_core::ticket::TrackerSource::new(&desk.name, &view.tracker), backend.trackers.search(&desk.name, &view.tracker, &view.query).unwrap())
        })
        .collect();
    let previous = model::feed::FeedRefresh::from_snapshot(&demo, &config);
    model::feed::load_feed(
        &config,
        &backend,
        model::feed::FeedRequest { active_desk: &desk.name, tickets: &candidates, snapshot: &demo, previous: &previous, only: None, now: time::now() },
    )
    .apply(&mut demo);
    assert!(demo.feed.iter().any(|item| matches!(&item.target,
        hj_desk_core::feed::FeedTarget::Ticket { comment_id: Some(id), .. } if id == "document-9")));
    assert!(demo.feed.iter().any(|item| matches!(item.kind, hj_desk_core::feed::FeedKind::PrComment { inline: true })));
    assert!(demo.feed.iter().any(|item| matches!(item.kind, hj_desk_core::feed::FeedKind::PrBuild { state: hj_desk_core::forge::BuildState::Failed })));
    model::save_cache(&backend.state_dir, &config, desk, &demo, Some((desk.views[0].id.clone(), tickets(&config, &backend)))).unwrap();
    let stored = model::load_cache(&backend.state_dir, &config, desk).unwrap();
    assert_eq!(stored.data.ticket_detail(&key, &connection), Some(detail));
    assert_eq!(stored.data.ticket_detail(&child_key, &connection), Some(child));
    assert!(!stored.data.feed_observations.is_empty());
    assert_eq!(stored.version, model::SNAPSHOT_VERSION);
    assert!(stored.data.repos.iter().all(|repo| repo.id == "shop"));
    let mut keys = BTreeSet::new();
    fn record(value: &Value, parent: &str, keys: &mut BTreeSet<String>) {
        // Terminal labels are an open string map, not schema fields.
        if parent.ends_with("/labels") {
            return;
        }
        match value {
            Value::Object(fields) => {
                for (name, value) in fields {
                    let name = format!("{parent}/{name}");
                    keys.insert(name.clone());
                    // Dynamic map keys are sampled by shape rather than fixture identity.
                    let name = if matches!(
                        parent,
                        "/data/ticket_views"
                            | "/data/statuses"
                            | "/data/status_problems"
                            | "/data/feed_problems"
                            | "/data/feed_connections"
                            | "/data/feed_observations"
                            | "/data/repos/[]/drafts"
                    ) {
                        keys.remove(&name);
                        format!("{parent}/*")
                    } else {
                        name
                    };
                    record(value, &name, keys);
                }
            }
            Value::Array(values) => values.iter().for_each(|value| record(value, &format!("{parent}/[]"), keys)),
            _ => {}
        }
    }
    record(&serde_json::to_value(stored).unwrap(), "", &mut keys);
    // Pay contributes the inline comment and failed-build variants.
    let pay = config.desk(demo::PAY).unwrap();
    model::save_cache(&backend.state_dir, &config, pay, &demo, None).unwrap();
    let pay = model::load_cache(&backend.state_dir, &config, pay).unwrap();
    record(&serde_json::to_value(pay.data.feed).unwrap(), "/data/feed", &mut keys);
    let actual = json!({ "version": model::SNAPSHOT_VERSION, "key_paths": keys });
    let golden: Value = serde_json::from_str(include_str!("../../tests/snapshot-schema.json")).unwrap();
    assert!(golden == actual, "snapshot schema changed; update the golden and bump its version:\n{}", serde_json::to_string_pretty(&actual).unwrap());
}

#[gpui_kit::test]
fn each_desk_row_opens_its_own_detail_for_a_colliding_key(cx: &mut TestAppContext) {
    use hj_desk_core::{config::Project, fixture};

    let (mut config, mut backend) = demo::build().unwrap();
    let pay = config.desk_mut(demo::PAY).unwrap();
    pay.projects.push(Project { key: "XYZ".into(), tracker: "jira".into(), ..Project::default() });
    pay.views[0].query.clear();
    let reconnect = backend.reconnect.clone();
    backend.reconnect = Arc::new(move |config| {
        let mut backend = reconnect(config);
        for (desk, title) in [(demo::SHOP, "First Desk ticket"), (demo::PAY, "Second Desk ticket")] {
            let fake = fixture::Tickets::new(vec![fixture::ticket("XYZ-12", title, "Open", None)]);
            backend.trackers.connect_tracker(desk, "jira", Ok(Arc::new(fake)));
        }
        backend
    });
    let (handle, desk) = open_with(cx, config, backend, Duration::ZERO);
    crate::tests::wait_for_first_snapshot(cx, &desk);

    for (tab, title) in [(demo::SHOP, "First Desk ticket"), (demo::PAY, "Second Desk ticket")] {
        cx.update_window(handle, |_, window, cx| desk.update(cx, |desk, cx| desk.switch_desk(tab, window, cx))).unwrap();
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            window.click("tickets-row-XYZ-12", cx);
        })
        .unwrap();
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find("detail-ticket-title").label(), Some(title));
        })
        .unwrap();
    }
}
