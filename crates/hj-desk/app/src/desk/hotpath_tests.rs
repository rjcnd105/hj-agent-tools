use super::*;
use crate::{
    demo::{MAIL, SHOP},
    tests::{open_demo, open_demo_with_refs_visible, wait_for_first_snapshot},
};
use gpui_kit::{AnyWindowHandle, App, Entity, TestAppContext, VisualTestContext, test::TestWindowExt as _};
use hj_desk_core::{
    fixture, git,
    ticket::{Comment, Status, Ticket, TicketKey, TicketProvider, Transition},
};
use std::sync::Mutex;

#[derive(Default)]
struct Probe {
    reads: Mutex<[usize; 3]>,
    tracker: fixture::Tickets,
}

impl TicketProvider for Probe {
    fn id(&self) -> &str {
        "jira"
    }
    fn search(&self, query: &str) -> anyhow::Result<Vec<Ticket>> {
        self.tracker.search(query)
    }
    fn ticket(&self, key: &TicketKey) -> anyhow::Result<Ticket> {
        self.reads.lock().unwrap()[0] += 1;
        self.tracker.ticket(key)
    }
    fn comments(&self, key: &TicketKey) -> anyhow::Result<Vec<Comment>> {
        self.reads.lock().unwrap()[1] += 1;
        self.tracker.comments(key)
    }
    fn transitions(&self, key: &TicketKey) -> anyhow::Result<Vec<Transition>> {
        self.reads.lock().unwrap()[2] += 1;
        self.tracker.transitions(key)
    }
    fn statuses(&self, project: &str) -> anyhow::Result<Vec<Status>> {
        self.tracker.statuses(project)
    }
    fn add_comment(&self, key: &TicketKey, body: &str) -> anyhow::Result<()> {
        self.tracker.add_comment(key, body)
    }
    fn transition(&self, key: &TicketKey, transition_id: &str) -> anyhow::Result<()> {
        self.tracker.transition(key, transition_id)
    }
    fn assign_to_me(&self, key: &TicketKey) -> anyhow::Result<()> {
        self.tracker.assign_to_me(key)
    }
}

fn frame(cx: &mut TestAppContext, handle: AnyWindowHandle, f: impl FnOnce(&mut Window, &mut App)) {
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        f(window, cx);
    })
    .unwrap();
    cx.run_until_parked();
}

fn runner(cx: &TestAppContext, desk: &Entity<HjDesk>) -> Arc<demo::DemoRunner> {
    cx.read(|cx| desk.read(cx).session.as_ref().unwrap().backend.demo_runner.as_ref().unwrap().clone())
}

#[gpui_kit::test]
fn ticket_detail_skips_git_keep_and_activation_but_reads_after_refresh_and_write(cx: &mut TestAppContext) {
    let (config, mut backend) = demo::build().unwrap();
    let probe = Arc::new(Probe { tracker: fixture::Tickets::demo(), ..Probe::default() });
    let reconnect = backend.reconnect.clone();
    let bound = probe.clone();
    backend.reconnect = Arc::new(move |config| {
        let mut backend = reconnect(config);
        backend.trackers.connect_tracker(SHOP, "jira", Ok(bound.clone()));
        backend
    });
    let (handle, desk) = cache_tests::open_with(cx, config, backend, Duration::ZERO);
    wait_for_first_snapshot(cx, &desk);
    let reads = || *probe.reads.lock().unwrap();
    frame(cx, handle, |window, cx| window.click("tickets-row-ABC-136", cx));
    let initial = reads();
    assert_eq!(initial, [1, 1, 1], "the selected Ticket loads from the Tracker once");

    frame(cx, handle, |window, cx| {
        desk.update(cx, |desk, cx| desk.refresh(RefreshKind::Keep, window, cx));
    });
    assert_eq!(reads(), initial, "full local Keep has no Tracker Detail reads");
    frame(cx, handle, |window, cx| desk.update(cx, |desk, cx| desk.git_changed(vec![RepoChanged("shop".into())], window, cx)));
    assert_eq!(reads(), initial, "the scoped Git watcher does not invalidate Ticket Detail");

    frame(cx, handle, |window, cx| window.click(format!("work-item-shop-{MAIL}"), cx));
    frame(cx, handle, |window, cx| {
        window.click("tickets-row-ABC-136", cx);
        window.render_frame(cx);
        assert_eq!(window.find("detail-title").label(), Some("ABC-136"));
        assert!(window.try_find("detail-loading").is_none());
    });
    assert_eq!(reads(), initial, "revisiting a Ticket must not read its Tracker");

    VisualTestContext::from_window(handle, cx).deactivate_window();
    frame(cx, handle, |window, _| window.activate_window());
    frame(cx, handle, |window, _| assert!(window.is_window_active()));
    assert_eq!(reads(), initial, "reactivating the window keeps the Ticket Detail");

    frame(cx, handle, |window, cx| window.press("cmd-r", cx));
    assert_eq!(reads(), [2, 2, 2], "explicit Refresh must read the Ticket again");

    frame(cx, handle, |window, cx| {
        window.click("detail-comment-input", cx);
        window.input("S121 local fixture comment", cx);
        window.click("detail-comment-submit", cx);
    });
    assert_eq!(reads(), [3, 3, 3], "a completed write must load its new thread");
    frame(cx, handle, |window, _| {
        assert!(!window.within("detail-ticket-scroll").find_all_by_label("S121 local fixture comment").is_empty());
    });
}

#[gpui_kit::test]
fn revisiting_two_large_ticket_threads_neither_reads_nor_republishes_the_snapshot(cx: &mut TestAppContext) {
    let (config, mut backend) = demo::build().unwrap();
    let tracker = fixture::Tickets::demo();
    let keys = ["ABC-136", "ABC-135"];
    let body = "A long explanation with details kept outside the visible comment window. ".repeat(16);
    for key in keys {
        let key = TicketKey::parse(key).unwrap();
        for _ in 0..512 {
            tracker.add_comment(&key, &body).unwrap();
        }
    }
    let probe = Arc::new(Probe { tracker, ..Probe::default() });
    let reconnect = backend.reconnect.clone();
    let bound = probe.clone();
    backend.reconnect = Arc::new(move |config| {
        let mut backend = reconnect(config);
        backend.trackers.connect_tracker(SHOP, "jira", Ok(bound.clone()));
        backend
    });
    let (handle, desk) = cache_tests::open_with(cx, config, backend, Duration::ZERO);
    wait_for_first_snapshot(cx, &desk);
    for key in keys {
        frame(cx, handle, |window, cx| window.click(format!("tickets-row-{key}"), cx));
    }
    let published = cx.read(|cx| desk.read(cx).snapshot.clone());
    assert_eq!(*probe.reads.lock().unwrap(), [2, 2, 2]);
    for key in keys {
        frame(cx, handle, |window, cx| {
            window.click(format!("tickets-row-{key}"), cx);
            window.render_frame(cx);
            assert_eq!(window.find("detail-title").label(), Some(key));
            assert!(window.try_find("detail-loading").is_none());
        });
        assert!(cx.read(|cx| Arc::ptr_eq(&published, &desk.read(cx).snapshot)), "a cache hit must not clone or republish the Snapshot");
    }
    assert_eq!(*probe.reads.lock().unwrap(), [2, 2, 2]);
}

#[gpui_kit::test]
fn git_detail_reads_only_for_its_own_watch_batch(cx: &mut TestAppContext) {
    let (handle, desk) = open_demo(cx);
    wait_for_first_snapshot(cx, &desk);
    let runner = runner(cx, &desk);
    let dir = cx.read(|cx| desk.read(cx).snapshot.item("shop", MAIL).unwrap().worktree_path().unwrap().clone());
    let status_reads = || {
        runner
            .commands()
            .iter()
            .filter(|cmd| {
                cmd.program == "git" && cmd.args.get(1).is_some_and(|arg| Path::new(arg) == dir) && cmd.args.iter().any(|arg| arg == "--porcelain=v1")
            })
            .count()
    };
    frame(cx, handle, |window, cx| window.click(format!("work-item-shop-{MAIL}"), cx));
    let initial = status_reads();
    assert_eq!(initial, 1, "branch Detail reads its worktree status");
    frame(cx, handle, |window, cx| desk.update(cx, |desk, cx| desk.git_changed(vec![RepoChanged("pay".into())], window, cx)));
    assert_eq!(status_reads(), initial, "another Repository cannot invalidate branch Detail");
    frame(cx, handle, |window, cx| desk.update(cx, |desk, cx| desk.git_changed(vec![RepoChanged("shop".into())], window, cx)));
    assert_eq!(status_reads(), initial + 1, "a local edit can change status without moving a ref");
    frame(cx, handle, |window, cx| {
        desk.update(cx, |desk, cx| {
            desk.refresh(RefreshKind::Keep, window, cx);
            desk.refresh(RefreshKind::Keep, window, cx);
            desk.git_changed(vec![RepoChanged("shop".into())], window, cx);
        });
    });
    assert_eq!(status_reads(), initial + 2, "a queued full Keep retains the dirty Repository's Detail invalidation");
}

#[gpui_kit::test]
fn activating_the_window_shows_untracked_files_created_without_git(cx: &mut TestAppContext) {
    let (handle, desk) = open_demo(cx);
    wait_for_first_snapshot(cx, &desk);
    let runner = runner(cx, &desk);
    let dir = cx.read(|cx| desk.read(cx).snapshot.item("shop", MAIL).unwrap().worktree_path().unwrap().clone());
    let row = "detail-unstaged-s121-created-in-editor.txt";
    frame(cx, handle, |window, cx| {
        window.activate_window();
        window.click(format!("work-item-shop-{MAIL}"), cx);
    });
    frame(cx, handle, |window, _| {
        assert!(window.is_window_active());
        window.find("detail-unstaged-README.md");
        assert!(window.try_find(row).is_none());
    });
    let before = runner.commands().len();
    VisualTestContext::from_window(handle, cx).deactivate_window();
    frame(cx, handle, |window, _| assert!(!window.is_window_active()));
    std::fs::write(dir.join("s121-created-in-editor.txt"), "edited while the window was inactive\n").unwrap();
    frame(cx, handle, |window, _| assert!(window.try_find(row).is_none()));

    frame(cx, handle, |window, _| window.activate_window());
    frame(cx, handle, |window, _| assert_eq!(window.find(row).label(), Some("? s121-created-in-editor.txt")));
    let commands = runner.commands();
    // Activation can refresh Draft statistics separately; Detail should read status, not history.
    let reads: Vec<_> =
        commands[before..].iter().filter(|cmd| cmd.program == "git" && cmd.args.iter().any(|arg| matches!(arg.as_str(), "--porcelain=v1" | "log"))).collect();
    assert_eq!(reads.len(), 1, "Detail checks only the selected worktree's files: {reads:?}");
    assert!(reads[0].args.iter().any(|arg| arg == "--porcelain=v1"));
    assert_eq!(Path::new(&reads[0].args[1]), dir);
}

#[gpui_kit::test]
fn agent_activity_updates_linked_rows_and_attention_without_a_relink_or_regroup(cx: &mut TestAppContext) {
    let (handle, desk) = open_demo_with_refs_visible(cx);
    wait_for_first_snapshot(cx, &desk);
    let runner = runner(cx, &desk);
    let rebuilds = |cx: &TestAppContext| {
        cx.read(|cx| {
            let desk = desk.read(cx);
            (desk.herdr_relinks, desk.work.rebuilds, desk.tickets.rebuilds)
        })
    };
    let before = rebuilds(cx);
    for status in ["working", "blocked", "done"] {
        runner.emit(serde_json::json!({"method":"event","params":{"type":"status","terminal":"demo-agent","data":{"status":{"app":"pi","state":status}}}}));
        cx.run_until_parked();
        assert_eq!(rebuilds(cx), before, "{status}: no topology or list rebuild");
        cx.read(|cx| {
            let desk = desk.read(cx);
            let linked = desk.snapshot.item("shop", MAIL).unwrap().agents.iter().find(|agent| agent.address == "demo-agent").unwrap();
            assert_eq!(linked.status.as_deref(), Some(status));
            assert_eq!(desk.inbox.counts().has_blocked(), status == "blocked");
        });
        frame(cx, handle, |window, _| assert!(window.find("work-agent-shop-demo-agent").label().unwrap().ends_with(status)));
    }
    let counts = cx.read(|cx| desk.read(cx).inbox.counts().label(" · "));
    assert!(counts.contains("done"), "Needs you sees the completed Agent: {counts}");
    runner.emit(serde_json::json!({"method":"event","params":{"type":"turn","terminal":"demo-agent","data":{"turn":42}}}));
    cx.run_until_parked();
    assert_eq!(rebuilds(cx), before, "a turn alone also keeps links and lists");
    cx.read(|cx| {
        assert_eq!(desk.read(cx).snapshot.item("shop", MAIL).unwrap().agents.iter().find(|agent| agent.address == "demo-agent").unwrap().turn, Some(42))
    });

    let cwd = cx.read(|cx| desk.read(cx).snapshot.repo_env("shop").unwrap().path.clone());
    runner.emit(serde_json::json!({"method":"event","params":{"type":"created","terminal":"s121-new","data":{"address":"s121-new","state":"live","cwd":cwd,"status":{"app":"pi","state":"working"}}}}));
    cx.run_until_parked();
    assert_eq!(rebuilds(cx).0, before.0 + 1, "new membership uses the full linker");
    cx.read(|cx| assert!(desk.read(cx).snapshot.item("shop", "main").unwrap().agents.iter().any(|agent| agent.address == "s121-new")));

    frame(cx, handle, |window, cx| {
        window.click("desk-filter", cx);
        window.input("blocked", cx);
    });
    frame(cx, handle, |window, _| {
        window.find("work-empty");
    });
    let filtered = rebuilds(cx);
    runner.emit(serde_json::json!({"method":"event","params":{"type":"status","terminal":"demo-agent","data":{"status":{"app":"pi","state":"blocked"}}}}));
    cx.run_until_parked();
    assert_eq!(rebuilds(cx), (filtered.0, filtered.1 + 1, filtered.2), "a new filter match rebuilds only Work");
    frame(cx, handle, |window, _| assert!(window.find("work-agent-shop-demo-agent").label().unwrap().ends_with("blocked")));
}

#[gpui_kit::test]
fn graph_commit_clicks_keep_work_and_ticket_rows(cx: &mut TestAppContext) {
    let (handle, desk) = open_demo(cx);
    wait_for_first_snapshot(cx, &desk);
    let runner = runner(cx, &desk);
    let (repo, tip) = cx.read(|cx| {
        let desk = desk.read(cx);
        (desk.snapshot.repo_env("shop").unwrap().path.clone(), desk.snapshot.item("shop", MAIL).unwrap().local.as_ref().unwrap().sha.clone())
    });
    let (commit, _) = git::commit_detail(runner.as_ref(), &repo, &tip).unwrap();
    frame(cx, handle, |window, cx| window.click(format!("work-item-shop-{MAIL}"), cx));
    let rebuilds = |cx: &TestAppContext| {
        cx.read(|cx| {
            let desk = desk.read(cx);
            (desk.work.rebuilds, desk.tickets.rebuilds)
        })
    };
    let before = rebuilds(cx);
    for sha in [&tip, &commit.parents[0], &tip] {
        frame(cx, handle, |window, cx| window.within(format!("graph-commit-{sha}")).click("graph-subject", cx));
        frame(cx, handle, |window, _| {
            assert_eq!(window.find(format!("graph-commit-{sha}")).selected(), Some(true));
            assert_eq!(window.find("detail-title").label(), Some(&sha[..7]));
            assert_ne!(window.find(format!("work-item-shop-{MAIL}")).selected(), Some(true));
        });
        assert_eq!(rebuilds(cx), before, "a commit in the active Repository does not rebuild either list");
    }
}
