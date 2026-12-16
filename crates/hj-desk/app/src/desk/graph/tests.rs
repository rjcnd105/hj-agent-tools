use super::*;
use crate::demo::{MAIL, PAGING};
use gpui_kit::{
    TestAppContext,
    test::{TestQueryExt as _, TestWindowExt as _},
};

#[test]
fn large_refs_keep_work_selection_and_first_open_pr_notes() {
    use hj_desk_core::{forge::PullRequest, workitem::WorkItem};

    const COUNT: usize = 10_000;
    let repo = "shop";
    let remote = RefKind::Remote { remote: "origin".into() };
    let branch = |name: String, kind| git::Branch {
        name,
        kind,
        sha: "0123456789".into(),
        upstream: None,
        ahead: 0,
        behind: 0,
        gone: false,
        worktree: None,
        is_head: false,
        committed_at: 0,
        subject: String::new(),
    };
    let pr = |id, source: String, state| PullRequest {
        id,
        title: String::new(),
        source,
        target: "main".into(),
        state,
        url: String::new(),
        author: String::new(),
        author_id: None,
        description: String::new(),
        reviewers: Vec::new(),
        approvals: 0,
        comments: 0,
        build: None,
        merged_at: None,
        updated_at: None,
    };
    let mut data = model::RepoData { id: repo.into(), ..Default::default() };
    let mut items = Vec::with_capacity(COUNT + 1);
    data.prs.push(pr(90_000, "team/change-0".into(), PrState::Merged));
    data.prs.push(pr(90_001, "team/change-0".into(), PrState::Draft));
    for i in 0..COUNT {
        let name = format!("team/change-{i}");
        let local = branch(name.clone(), RefKind::Local);
        let tracked = branch(format!("origin/{name}"), remote.clone());
        data.branches.extend([local.clone(), tracked.clone()]);
        items.push(WorkItem {
            repo: repo.into(),
            branch: name.clone(),
            local: Some(local),
            remote: Some(tracked),
            tickets: Vec::new(),
            worktree: None,
            prs: Vec::new(),
            agents: Vec::new(),
            servers: Vec::new(),
        });
        data.prs.push(pr(i as u64 + 1, name, PrState::Open));
    }
    data.prs.push(pr(90_002, "team/change-0".into(), PrState::Open));
    data.prs.push(pr(90_003, "team/unlinked".into(), PrState::Draft));
    data.branches.push(branch("team/unlinked".into(), RefKind::Local));
    data.branches.push(branch("origin/team/unlinked".into(), remote));
    items.push(WorkItem { repo: "other".into(), branch: "team/unlinked".into(), ..items[0].clone() });
    let snapshot = Snapshot { repos: vec![data], items, ..Default::default() };

    let rows = ref_entries(&snapshot, repo, time::now());
    assert_eq!(rows.len(), COUNT * 2 + 6);
    assert_eq!(rows[0].name, format!("BRANCHES {}", COUNT + 1));
    assert_eq!(rows[COUNT + 2].name, format!("ORIGIN {}", COUNT + 1));
    for i in 0..COUNT {
        let name = format!("team/change-{i}");
        let local = &rows[i + 1];
        let tracked = &rows[COUNT + 3 + i];
        assert_eq!(local.name, name);
        assert_eq!(tracked.name, name);
        assert_eq!(local.selection, Some(in_repo(repo, Kind::Item, &name)));
        assert_eq!(tracked.selection, Some(in_repo(repo, Kind::RemoteBranch, &format!("origin/{name}"))));
        let note = format!("#{} · ", i + 1);
        assert!(local.note.starts_with(&note) && tracked.note.starts_with(&note));
    }
    let local = &rows[COUNT + 1];
    let tracked = &rows[COUNT * 2 + 3];
    assert_eq!(local.selection, Some(in_repo(repo, Kind::Local, "team/unlinked")));
    assert_eq!(tracked.selection, Some(in_repo(repo, Kind::RemoteBranch, "origin/team/unlinked")));
    assert!(!local.note.starts_with('#') && !tracked.note.starts_with('#'));
}

#[gpui_kit::test]
fn remote_graph_chip_label_paints_with_theme_foreground(cx: &mut TestAppContext) {
    use gpui_kit::component::{Theme, ThemeMode};

    struct RemoteChip(CommitChip);

    impl gpui_kit::Render for RemoteChip {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            // GPUI paints the inherited underline in the same color as the glyphs.
            div().text_color(cx.theme().foreground).underline().child(commit_chip(
                &self.0,
                &WeakEntity::new_invalid(),
                (lane_colors(cx)[0], 120., 1.),
                (false, false),
                None,
                cx,
            ))
        }
    }

    cx.update(gpui_kit::init);
    let handle = cx.add_window(|_, _| {
        RemoteChip(CommitChip::Ref {
            id: "graph-ref-origin/dev".into(),
            label: "origin/dev".into(),
            visible: "dev".into(),
            icon: REMOTE_ICON,
            head: false,
            status: None,
            target: Arc::new(Target::Branch {
                repo: "shop".into(),
                name: "origin/dev".into(),
                kind: RefKind::Remote { remote: "origin".into() },
                upstream: None,
                sha: "0123456789".into(),
            }),
        })
    });
    for mode in [ThemeMode::Light, ThemeMode::Dark] {
        cx.update_window(handle.into(), |_, window, cx| {
            Theme::change(mode, None, cx);
            window.render_frame(cx);
            let underlines = window.painted_underlines();
            assert_eq!(underlines.len(), 1, "the single remote label should paint: {mode:?}");
            assert_eq!(underlines[0].color, cx.theme().foreground, "remote label color in {mode:?}");
        })
        .unwrap();
    }
}

#[gpui_kit::test]
fn work_is_below_tickets_and_reveals_its_branch_in_the_center_graph(cx: &mut TestAppContext) {
    let (handle, desk) = crate::tests::open_demo(cx);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    cx.update_window(handle, |_, window, cx| window.render_frame(cx)).unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let tickets = window.find("tickets-list").bounds();
        let work = window.find("work-list").bounds();
        let graph = window.find("graph-pane").bounds();
        assert!((work.left() - tickets.left()).abs() <= px(1.));
        assert!(work.top() >= tickets.bottom());
        assert!(graph.left() >= work.right());
        let graph_header = window.find("graph-header").bounds();
        assert_eq!(graph_header.size.height, px(32.));
        assert_eq!(window.find("graph-tabs").bounds().left() - graph_header.left(), px(12.));
        assert_eq!(window.find("graph-column-lanes").bounds().left() - graph.left(), px(12.));
        let paging = SharedString::from(format!("graph-ref-{PAGING}"));
        let chip = window.find(paging.clone());
        window.find(SharedString::from(format!("graph-ref-{MAIL}")));
        let head = window.find("graph-ref-main");
        let head_row = window.within("graph-pane").find_all_by_role(Role::ListItem).into_iter().find(|row| head.path().starts_with(row.path())).unwrap();
        let head_id = head_row.path().last().unwrap().clone();
        let head_scope = window.within(head_id);
        assert_eq!(head_scope.find("graph-ref-main").label(), Some("main · origin/main"));
        assert!(head_scope.try_find("graph-ref-origin/main").is_none());
        let sha = head_row.path().last().unwrap().to_string();
        let sha = sha.trim_start_matches("graph-commit-");
        assert_eq!(head_scope.find(format!("graph-ref-stack-trigger-shop-{sha}")).label(), Some(format!("Show all 2 refs for {}", &sha[..7]).as_str()));
        let row = window.within("graph-pane").find_all_by_role(Role::ListItem).into_iter().find(|row| chip.path().starts_with(row.path())).unwrap();
        window.click(SharedString::from(format!("work-item-shop-{PAGING}")), cx);
        let row_id = row.path().last().unwrap().clone();
        assert_eq!(window.find(row_id.clone()).selected(), Some(true));
        window.within(row_id).right_click("graph-subject", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.within("popup-menu").find_by_label("Copy commit sha");
    })
    .unwrap();
}

#[gpui_kit::test]
fn graph_header_distinguishes_first_page_loading_empty_and_error(cx: &mut TestAppContext) {
    let (handle, desk) = crate::tests::open_demo(cx);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let count = window.find("graph-commit-count").label().unwrap().to_owned();
        assert!(count.ends_with(" commits") && count != "0 commits", "loaded history: {count}");
        desk.update(cx, |desk, cx| {
            let history = desk.graph.history.as_mut().unwrap();
            history.rows.clear();
            history.more = true;
            history.selection = None;
            cx.notify();
        });
        window.render_frame(cx);
        assert_eq!(window.find("graph-commit-count").label(), Some("Loading…"));

        desk.update(cx, |desk, cx| {
            let history = desk.graph.history.as_mut().unwrap();
            history.more = false;
            cx.notify();
        });
        window.render_frame(cx);
        assert_eq!(window.find("graph-commit-count").label(), Some("0 commits"));

        desk.update(cx, |desk, cx| {
            let history = desk.graph.history.as_mut().unwrap();
            history.more = true;
            history.error = Some("Test fetch error".into());
            cx.notify();
        });
        window.render_frame(cx);
        assert!(window.try_find("graph-commit-count").is_none());
        window.find("graph-retry");
    })
    .unwrap();
}

#[gpui_kit::test]
fn left_split_can_collapse_work_to_its_header(cx: &mut TestAppContext) {
    let (handle, desk) = crate::tests::open_demo(cx);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let work = window.find("work-pane").bounds();
        let x = work.center().x;
        window.drag(gpui_kit::point(x, work.top()), gpui_kit::point(x, work.bottom() - px(20.)), cx);
        let collapsed = window.find("work-pane").bounds();
        let header = window.find("work-header").bounds();
        assert_eq!(collapsed.size.height, px(32.));
        assert_eq!(header, collapsed);
    })
    .unwrap();
}

#[gpui_kit::test]
fn remote_chip_and_ref_select_the_remote_tip_when_local_is_ahead(cx: &mut TestAppContext) {
    let (handle, desk) = crate::tests::open_demo(cx);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    let remote = format!("origin/{MAIL}");
    let (local_row, remote_row) = cx.read(|cx| {
        let desk = desk.read(cx);
        let item = desk.snapshot.item("shop", MAIL).unwrap();
        let local = &item.local.as_ref().unwrap().sha;
        let upstream = &item.remote.as_ref().unwrap().sha;
        assert_ne!(local, upstream, "the demo Work Item must have diverging tips");
        (SharedString::from(format!("graph-commit-{local}")), SharedString::from(format!("graph-commit-{upstream}")))
    });
    cx.update_window(handle, |_, window, cx| window.render_frame(cx)).unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        let local_chip = SharedString::from(format!("graph-ref-{MAIL}"));
        let selection = in_repo("shop", Kind::RemoteBranch, &remote);
        let remote_chip = SharedString::from(format!("graph-ref-{remote}"));
        assert_eq!(window.find(remote_chip.clone()).label(), Some(remote.as_str()));
        assert_eq!(window.within(remote_chip.clone()).find("graph-ref-name").label(), Some(MAIL));
        window.click(remote_chip, cx);
        assert_eq!(desk.read(cx).ui.selected.as_ref(), Some(&selection));
        assert_eq!(window.find(remote_row.clone()).selected(), Some(true));
        assert_eq!(window.find(local_row.clone()).selected(), Some(false));

        window.click(local_chip, cx);
        assert_eq!(window.find(local_row.clone()).selected(), Some(true));
        window.click("graph-show-refs", cx);
        let mut refs = window.within("graph-refs-list");
        let remote_id = refs.find_by_label(&remote).path().last().unwrap().clone();
        refs.click(remote_id.clone(), cx);
        assert_eq!(refs.find(remote_id).selected(), Some(true));
        assert_eq!(desk.read(cx).ui.selected.as_ref(), Some(&selection));
        window.click("graph-show-history", cx);
        assert_eq!(window.find(remote_row).selected(), Some(true));
        assert_eq!(window.find(local_row).selected(), Some(false));
    })
    .unwrap();
}

#[gpui_kit::test]
fn graph_description_aligns_and_a_bare_commit_reveals_its_lane_on_selection(cx: &mut TestAppContext) {
    let (handle, desk) = crate::tests::open_demo(cx);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    cx.update_window(handle, |_, window, cx| window.render_frame(cx)).unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let (bare, decorated) = {
            let rows = &desk.read(cx).graph.history.as_ref().unwrap().rows;
            let bare = rows.iter().find(|row| row.commit.subject == "Lay out the reset flow").unwrap();
            let decorated = rows.iter().find(|row| row.commit.refs.iter().any(|name| name == "refs/heads/main")).unwrap();
            assert!(bare.commit.refs.is_empty());
            (SharedString::from(format!("graph-commit-{}", bare.commit.sha)), SharedString::from(format!("graph-commit-{}", decorated.commit.sha)))
        };
        let left = window.within(decorated).find("graph-subject").bounds().left();
        let mut row = window.within(bare.clone());
        assert_eq!(left, row.find("graph-subject").bounds().left());
        assert!(!row.find("graph-lane-hint").visible());
        assert!(!row.find("graph-ref-accent").visible());
        row.hover("graph-subject", cx);
        let hint = row.find("graph-lane-hint");
        assert!(hint.visible());
        assert!(row.find("graph-ref-accent").visible());
        assert_eq!(hint.label(), Some(MAIL));
        row.click("graph-subject", cx);
        window.hover("graph-show-history", cx);
        let hint = window.within(bare).find("graph-lane-hint");
        assert!(hint.visible());
        assert_eq!(hint.label(), Some(MAIL));
    })
    .unwrap();
}

#[gpui_kit::test]
fn author_popover_uses_table_type_and_filters_from_the_keyboard(cx: &mut TestAppContext) {
    use gpui_kit::base::test_support::texts;
    let (handle, desk) = crate::tests::open_demo(cx);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    cx.update_window(handle, |_, window, cx| window.render_frame(cx)).unwrap();
    cx.run_until_parked();
    let count = cx.read(|cx| desk.read(cx).graph.history.as_ref().unwrap().rows.len());
    assert!(count > 1);
    cx.update_window(handle, |_, window, cx| {
        window.click("tickets-row-ABC-135", cx);
        window.click("graph-author-open", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let mut picker = window.within("graph-author-popover");
        assert_eq!(picker.find("graph-author-search").focused(), Some(true));
        let you = picker.find("graph-picker-you");
        assert_eq!(you.label(), Some("you"));
        let name = picker.within("graph-author-riley@example.test").find("graph-picker-name");
        let table = window.find("graph-list");
        let drawn = texts(window);
        let height = |path: &[gpui_kit::ElementId]| {
            drawn.iter().find(|text| text.visible() && text.text() == "Riley" && text.path().starts_with(path)).unwrap().bounds().size.height
        };
        assert_eq!(height(name.path()), height(table.path()));
        window.input("Riley", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.within("graph-author-popover").try_find("graph-author-demo@example.test").is_none());
        window.press("down", cx);
        window.press("space", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("graph-author-heading").label(), Some("AUTHOR · 1"));
        assert_eq!(window.find("graph-column-lanes").bounds().size.width, px(GRAPH_MIN_WIDTH));
        let rows = &desk.read(cx).graph.history.as_ref().unwrap().rows;
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].commit.author, "Riley");
        assert!(!rows[0].lanes.incoming && rows[0].lanes.parents.is_empty());
        window.press("escape", cx); // A non-empty search clears without closing.
        window.within("graph-author-popover").find("graph-author-demo@example.test");
        window.press("enter", cx);
        assert!(window.try_find("graph-picker-you").is_none());
        window.click("graph-author-open", cx);
        window.within("graph-author-popover").click("graph-author-footer-clear", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("graph-author-heading").label(), Some("AUTHOR"));
        assert_eq!(desk.read(cx).graph.history.as_ref().unwrap().rows.len(), count);
    })
    .unwrap();
}

#[gpui_kit::test]
fn pay_graph_leaves_room_between_the_lane_and_ref_headings(cx: &mut TestAppContext) {
    use gpui_kit::base::test_support::texts;
    let (handle, desk) = crate::tests::open_demo(cx);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let mut tabs = window.within("desk-tabs");
        let pay = tabs.find_by_label("Pay").path().last().unwrap().clone();
        tabs.click(pay, cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.within("desk-tabs").find_by_label("Pay").selected(), Some(true));
        assert_eq!(window.find("graph-repository").label(), Some("pay"));
        window.click("tickets-row-PAY-21", cx);
        let lanes = window.find("graph-column-lanes").bounds();
        let refs = window.find("graph-column-refs").bounds();
        let drawn = texts(window);
        let title = drawn.iter().find(|text| text.visible() && text.text() == "GRAPH").unwrap().bounds();
        assert_eq!(lanes.size.width, px(GRAPH_MIN_WIDTH));
        assert!(title.right() <= lanes.right());
        assert!(title.right() + px(COLUMN_GAP) <= refs.left());
    })
    .unwrap();
}

#[gpui_kit::test]
fn author_picker_middle_truncates_both_names_but_keeps_the_full_accessible_identity(cx: &mut TestAppContext) {
    use gpui_kit::base::test_support::texts;
    const NAME: &str = "Alexandria Montgomery Rivera-Washington";
    const EMAIL: &str = "alexandria.montgomery.rivera+reviews@example.test";
    let (handle, desk) = crate::tests::open_demo(cx);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    cx.update_window(handle, |_, window, cx| window.render_frame(cx)).unwrap();
    cx.run_until_parked();
    desk.update(cx, |desk, cx| {
        desk.graph.authors_mut("shop").unwrap().known.insert(EMAIL.to_owned(), Author { name: NAME.to_owned(), count: 1, lane: 0 });
        cx.notify();
    });
    cx.update_window(handle, |_, window, cx| {
        window.click("graph-author-open", cx);
        let picker = window.within("graph-author-popover");
        let row = picker.find(SharedString::from(format!("graph-author-{EMAIL}")));
        assert_eq!(row.label(), Some(format!("{NAME} · {EMAIL}").as_str()));
        let drawn = texts(window);
        for expected in ["Alexand…shington", "alexandr…mple.test"] {
            assert!(drawn.iter().any(|text| text.visible() && text.path().starts_with(row.path()) && text.text() == expected));
        }
    })
    .unwrap();
}

fn ref_stack_fixture(cx: &mut TestAppContext, desk: &Entity<HjDesk>, refs: &[&str]) -> String {
    desk.update(cx, |desk, cx| {
        let history = desk.graph.history.as_mut().unwrap();
        let row = history.rows.iter_mut().find(|row| row.refs.head).unwrap();
        row.commit.refs = refs.iter().map(|name| (*name).into()).collect();
        let branches = &desk.snapshot.repos.iter().find(|repo| repo.id == history.repo).unwrap().branches;
        install_commit_refs(std::slice::from_mut(row), branches, &history.repo);
        cx.notify();
        row.commit.sha.clone()
    })
}

#[gpui_kit::test]
fn synced_graph_ref_pair_has_one_chip_with_or_without_configured_upstream(cx: &mut TestAppContext) {
    let (handle, desk, _, _) = checkout_demo(cx);
    let (sha, template) = desk.read_with(cx, |desk, _| {
        let row = desk.graph.history.as_ref().unwrap().rows.iter().find(|row| row.refs.head).unwrap();
        let repo = desk.snapshot.repos.iter().find(|repo| repo.id == "shop").unwrap();
        let branch = repo.branches.iter().find(|branch| branch.is_head).unwrap();
        (row.commit.sha.clone(), branch.clone())
    });
    let trigger = format!("graph-ref-stack-trigger-shop-{sha}");
    for upstream in [Some("origin/feat/a"), None] {
        desk.update(cx, |desk, cx| {
            let history = desk.graph.history.as_mut().unwrap();
            let row = history.rows.iter_mut().find(|row| row.commit.sha == sha).unwrap();
            row.commit.refs = ["refs/remotes/origin/feat/a", "refs/heads/feat/a"].map(str::to_owned).into();
            let local = git::Branch { name: "feat/a".into(), upstream: upstream.map(str::to_owned), is_head: false, ..template.clone() };
            let refs = install_commit_refs(std::slice::from_mut(row), &[local], &history.repo);
            assert_eq!(refs, BTreeSet::from(["refs/heads/feat/a".into(), "refs/remotes/origin/feat/a".into()]));
            cx.notify();
        });
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            let mut row = window.within(format!("graph-commit-{sha}"));
            let expected = if upstream.is_some() { "feat/a · origin/feat/a" } else { "feat/a · Same tip as origin/feat/a" };
            assert_eq!(row.find("graph-ref-feat/a").label(), Some(expected));
            assert!(row.try_find(trigger.clone()).is_none(), "a synced pair has no +1 disclosure ({upstream:?})");
            row.hover("graph-ref-feat/a", cx);
            assert!(window.try_find("graph-ref-stack").is_none());
            let history = desk.read(cx).graph.history.as_ref().unwrap();
            let refs = &history.rows.iter().find(|row| row.commit.sha == sha).unwrap().refs;
            assert!(matches!(refs.primary(), Some(CommitChip::Ref { icon, target, .. })
                if *icon == (if upstream.is_some() { IconName::CloudCheck } else { IconName::Laptop }) && matches!(target.as_ref(), Target::Branch { kind: RefKind::Local, upstream: actual, .. } if actual.as_deref() == upstream)));
        })
        .unwrap();
    }
}

#[gpui_kit::test]
fn synced_graph_ref_pairs_collapse_primary_and_secondary_stack_rows(cx: &mut TestAppContext) {
    use gpui_kit::base::test_support::texts;

    let (handle, desk, _, _) = checkout_demo(cx);
    desk.update(cx, |desk, _| {
        let repo = Arc::make_mut(&mut desk.snapshot).repos.iter_mut().find(|repo| repo.id == "shop").unwrap();
        let main = repo.branches.iter().find(|branch| branch.is_head).unwrap();
        repo.branches.push(git::Branch { name: "feat/a".into(), upstream: Some("origin/feat/a".into()), is_head: false, ..main.clone() });
    });
    let sha = ref_stack_fixture(cx, &desk, &["HEAD", "refs/remotes/origin/feat/a", "refs/heads/feat/a", "refs/heads/main", "refs/remotes/origin/main"]);
    let trigger = format!("graph-ref-stack-trigger-shop-{sha}");
    let item = |name: &str| format!("graph-ref-stack-item-shop-{sha}-{name}");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let disclosure = window.find(trigger.clone());
        assert_eq!(disclosure.label(), Some(format!("Show all 2 refs for {}", &sha[..7]).as_str()));
        assert!(texts(window).iter().any(|t| t.path().starts_with(disclosure.path()) && t.text() == "+1"));
        window.hover(trigger, cx);
        let card = window.within("graph-ref-stack");
        assert_eq!(card.find(item("refs/heads/main")).label(), Some("Local branch: main · origin/main · HEAD"));
        assert_eq!(card.find(item("refs/heads/feat/a")).label(), Some("Local branch: feat/a · origin/feat/a"));
        for name in ["refs/remotes/origin/main", "refs/remotes/origin/feat/a"] {
            assert!(card.try_find(item(name)).is_none());
        }
        let stack = desk.read(cx).graph.ref_stack.as_ref().unwrap();
        for (chip, expected) in stack.anchor.items.iter().zip(["main", "feat/a"]) {
            let StackRef(_, name, icon, _, _) = chip.stack_row();
            assert_eq!(name.as_ref(), expected);
            assert!(matches!(icon, Some(IconName::CloudCheck)));
        }
    })
    .unwrap();
}

#[gpui_kit::test]
fn synced_graph_ref_matching_does_not_cross_commits(cx: &mut TestAppContext) {
    let (handle, desk, _, _) = checkout_demo(cx);
    let shas = desk.update(cx, |desk, cx| {
        let history = desk.graph.history.as_mut().unwrap();
        let rows = &mut history.rows[..2];
        let repo = desk.snapshot.repos.iter().find(|repo| repo.id == "shop").unwrap();
        let template = repo.branches.iter().find(|branch| branch.is_head).unwrap();
        let local =
            git::Branch { name: "feat/a".into(), sha: rows[0].commit.sha.clone(), upstream: Some("origin/feat/a".into()), is_head: false, ..template.clone() };
        for (row, raw) in rows.iter_mut().zip(["refs/heads/feat/a", "refs/remotes/origin/feat/a"]) {
            row.commit.refs = vec![raw.into()];
        }
        install_commit_refs(rows, &[local], &history.repo);
        cx.notify();
        [rows[0].commit.sha.clone(), rows[1].commit.sha.clone()]
    });
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let history = desk.read(cx).graph.history.as_ref().unwrap();
        for ((sha, label), icon) in shas.iter().zip(["feat/a", "origin/feat/a"]).zip([IconName::Laptop, REMOTE_ICON]) {
            let row = window.within(format!("graph-commit-{sha}"));
            assert_eq!(row.find(format!("graph-ref-{label}")).label(), Some(label));
            assert!(row.try_find(format!("graph-ref-stack-trigger-shop-{sha}")).is_none());
            let chip = history.rows.iter().find(|row| &row.commit.sha == sha).unwrap().refs.primary().unwrap();
            assert!(matches!(chip, CommitChip::Ref { icon: actual, .. } if *actual == icon));
        }
    })
    .unwrap();
}

#[gpui_kit::test]
fn graph_tracking_belongs_to_the_local_ref_even_when_an_unrelated_remote_shares_its_tip(cx: &mut TestAppContext) {
    let (handle, desk, _, _) = checkout_demo(cx);
    desk.update(cx, |desk, _| {
        let repo = Arc::make_mut(&mut desk.snapshot).repos.iter_mut().find(|repo| repo.id == "shop").unwrap();
        let main = repo.branches.iter_mut().find(|b| b.is_head).unwrap();
        desk.graph.columns.refs = Some(120.);
        main.upstream = Some("fork/release".into());
        main.ahead = 2;
        main.behind = 3;
        let other = git::Branch { name: "side".into(), is_head: false, upstream: Some("origin/old".into()), gone: true, ahead: 0, behind: 0, ..main.clone() };
        repo.branches.push(other);
    });
    let sha = ref_stack_fixture(cx, &desk, &["HEAD", "refs/heads/main", "refs/heads/side", "refs/remotes/origin/main"]);
    let item = |raw: &str| format!("graph-ref-stack-item-shop-{sha}-{raw}");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("graph-ref-main").label(), Some("main · fork/release · 2 ahead, 3 behind"));
        assert_eq!(window.within("graph-ref-main").find("graph-tracking").label(), Some("↑2 ↓3"));
        window.hover(format!("graph-ref-stack-trigger-shop-{sha}"), cx);
        let mut card = window.within("graph-ref-stack");
        assert_eq!(card.find(item("refs/heads/main")).label(), Some("Local branch: main · fork/release · 2 ahead, 3 behind · HEAD"));
        assert_eq!(card.find(item("refs/heads/side")).label(), Some("Local branch: side · origin/old · Upstream missing"));
        assert_eq!(card.find(item("refs/remotes/origin/main")).label(), Some("Remote branch: origin/main"));
        assert_eq!(card.within(item("refs/heads/side")).find("graph-tracking").label(), Some("gone"));
        window.press("escape", cx);
        desk.update(cx, |desk, cx| {
            let mut snapshot = (*desk.snapshot).clone();
            let repo = snapshot.repos.iter_mut().find(|repo| repo.id == "shop").unwrap();
            let main = repo.branches.iter_mut().find(|b| b.is_head).unwrap();
            main.ahead = 0;
            main.behind = 7;
            desk.graph.columns.refs = Some(72.);
            desk.apply_snapshot(snapshot, window, cx);
        });
        window.render_frame(cx);
        assert_eq!(window.find("graph-ref-main").label(), Some("main · fork/release · 7 behind"));
        let mut row = window.within(format!("graph-commit-{sha}"));
        assert_eq!(row.within("graph-subject").find("graph-tracking").label(), Some("↓7"));
        assert!(row.within("graph-ref-main").find("graph-ref-name").bounds().size.width > px(0.));
    })
    .unwrap();
}

#[gpui_kit::test]
fn graph_marks_ordered_merge_parents_and_direct_children(cx: &mut TestAppContext) {
    let (handle, desk, _, _) = checkout_demo(cx);
    let [merge, second, first] = desk.update(cx, |desk, cx| {
        let rows = &mut desk.graph.history.as_mut().unwrap().rows;
        let mut commit = rows[0].commit.clone();
        commit.parents = [2, 1, 3].map(|i| rows[i].commit.sha.clone()).into();
        rows[0] = Entry::new(commit, rows[0].lanes.clone());
        cx.notify();
        [0, 1, 2].map(|i| format!("graph-commit-{}", rows[i].commit.sha))
    });
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let band = window.within(merge.clone()).find("graph-lane-band").bounds();
        let scale = window.scale_factor();
        let center = point(band.left(), band.center().y).scale(scale);
        let marker = window.painted_quads().into_iter().find(|quad| quad.bounds.center() == center).expect("merge marker");
        assert_eq!(marker.bounds.size, gpui_kit::size(px(6.), px(6.)).scale(scale));
        assert_eq!(marker.corner_radii.top_left, px(1.).scale(scale));
        window.within(merge.clone()).click("graph-subject", cx);
        assert!(window.find(merge.clone()).label().unwrap().contains("Merge · 3 parents"));
        assert_eq!(window.within(first).find("graph-relationship").label(), Some("Parent 1"));
        assert_eq!(window.within(second.clone()).find("graph-relationship").label(), Some("Parent 2"));
        window.within(second).click("graph-subject", cx);
        assert_eq!(window.within(merge).find("graph-relationship").label(), Some("Child"));
    })
    .unwrap();
}

#[gpui_kit::test]
fn synced_graph_ref_pair_keeps_the_other_remote_and_prefers_configured_upstream(cx: &mut TestAppContext) {
    let (handle, desk, _, _) = checkout_demo(cx);
    for (upstream, matched, other) in [(None, "origin/main", "upstream/main"), (Some("upstream/main"), "upstream/main", "origin/main")] {
        desk.update(cx, |desk, _| {
            let repo = Arc::make_mut(&mut desk.snapshot).repos.iter_mut().find(|repo| repo.id == "shop").unwrap();
            repo.branches.iter_mut().find(|branch| branch.is_head).unwrap().upstream = upstream.map(str::to_owned);
        });
        let sha = ref_stack_fixture(cx, &desk, &["HEAD", "refs/remotes/upstream/main", "refs/heads/main", "refs/remotes/origin/main"]);
        let trigger = format!("graph-ref-stack-trigger-shop-{sha}");
        let item = |raw: &str| format!("graph-ref-stack-item-shop-{sha}-{raw}");
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find(trigger.clone()).label(), Some(format!("Show all 2 refs for {}", &sha[..7]).as_str()));
            window.hover("graph-column-lanes", cx);
            window.hover(trigger, cx);
            let card = window.within("graph-ref-stack");
            let qualifier = if upstream.is_some() { "" } else { "Same tip as " };
            assert_eq!(card.find(item("refs/heads/main")).label(), Some(format!("Local branch: main · {qualifier}{matched} · HEAD").as_str()));
            assert_eq!(card.find(item(&format!("refs/remotes/{other}"))).label(), Some(format!("Remote branch: {other}").as_str()));
            assert!(card.try_find(item(&format!("refs/remotes/{matched}"))).is_none());
            window.press("escape", cx);
        })
        .unwrap();
    }
}

#[gpui_kit::test]
fn graph_ref_stack_opens_on_chip_hover_and_debounces_leave(cx: &mut TestAppContext) {
    use std::time::Duration;
    let (handle, desk) = crate::tests::open_demo(cx);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    cx.run_until_parked();
    let sha = ref_stack_fixture(cx, &desk, &["HEAD", "refs/heads/main", "refs/remotes/origin/main", "tag: refs/tags/release"]);
    let commit = SharedString::from(format!("graph-commit-{sha}"));
    let tag = SharedString::from(format!("graph-ref-stack-item-shop-{sha}-refs/tags/release"));
    let frame = |cx: &mut TestAppContext, active| {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(window.try_find("graph-ref-stack").is_some(), active);
        })
        .unwrap();
    };
    cx.update_window(handle, |_, window, cx| {
        let mut row = window.within(commit.clone());
        row.hover("graph-subject", cx);
        assert!(window.try_find("graph-ref-stack").is_none());
        window.within(commit.clone()).hover("graph-ref-main", cx);
    })
    .unwrap();
    frame(cx, true);
    cx.update_window(handle, |_, window, cx| window.hover(tag, cx)).unwrap();
    cx.executor().advance_clock(Duration::from_millis(120));
    frame(cx, true);
    cx.update_window(handle, |_, window, cx| {
        window.press("escape", cx);
        assert_eq!(desk.read(cx).graph.suppressed_ref_hover, Some(window.mouse_position()), "a secondary row can expose a different trigger");
        assert!(window.try_find("graph-ref-stack").is_none());
        window.within(commit).hover("graph-ref-main", cx);
    })
    .unwrap();
    frame(cx, true);
    cx.update_window(handle, |_, window, cx| window.hover("graph-column-lanes", cx)).unwrap();
    cx.run_until_parked();
    cx.executor().advance_clock(Duration::from_millis(119));
    frame(cx, true);
    cx.executor().advance_clock(Duration::from_millis(1));
    cx.run_until_parked();
    frame(cx, false);
    assert!(desk.read_with(cx, |desk, _| desk.ui.selected.is_none()), "hover must not select a ref");
}

#[gpui_kit::test]
fn graph_ref_stack_disclosure_keeps_canonical_refs_and_keyboard_focus(cx: &mut TestAppContext) {
    let (handle, desk, _, _) = checkout_demo(cx);
    let sha = ref_stack_fixture(
        cx,
        &desk,
        &[
            "HEAD",
            "refs/heads/main",
            "refs/heads/z-local",
            "refs/heads/a-local",
            "refs/heads/a-local",
            "refs/remotes/origin/HEAD",
            "tag: refs/tags/v1.0.0",
            "refs/remotes/origin/main",
            "refs/remotes/origin/main",
            "refs/remotes/upstream/main",
        ],
    );
    let trigger = SharedString::from(format!("graph-ref-stack-trigger-shop-{sha}"));
    let item = |name: &str| SharedString::from(format!("graph-ref-stack-item-shop-{sha}-{name}"));
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find(trigger.clone()).expanded(), Some(false));
        assert_eq!(window.find(trigger.clone()).label(), Some(format!("Show all 5 refs for {}", &sha[..7]).as_str()));
        let chip = window.within(format!("graph-commit-{sha}")).find("graph-ref-main").bounds();
        window.hover(trigger.clone(), cx);
        let stack = window.find("graph-ref-stack");
        assert_eq!(stack.bounds().origin, chip.origin);
        assert_eq!(stack.role(), Some(Role::Group));
        assert_eq!(window.find(trigger.clone()).expanded(), Some(true));
        let mut prev = px(0.);
        for (canonical, label) in [
            ("refs/heads/main", "Local branch: main · origin/main · HEAD"),
            ("refs/heads/a-local", "Local branch: a-local"),
            ("refs/heads/z-local", "Local branch: z-local"),
            ("refs/remotes/upstream/main", "Remote branch: upstream/main"),
            ("refs/tags/v1.0.0", "Tag: v1.0.0"),
        ] {
            let row = window.find(item(canonical));
            assert_eq!(row.label(), Some(label));
            assert!(row.bounds().top() > prev);
            prev = row.bounds().top();
        }
        assert!(window.try_find(item("refs/remotes/origin/main")).is_none());
        assert!(window.try_find("graph-ref-main").is_none_or(|chip| !chip.visible()), "the primary has only one visible action");
        window.press("escape", cx);
        assert!(window.try_find("graph-ref-stack-list").is_none());
        assert_eq!(window.find(trigger.clone()).focused(), Some(true));
        window.render_frame(cx);
        assert!(window.try_find("graph-ref-stack").is_none(), "Escape suppresses reopening under a stationary pointer");
        window.press("space", cx);
        assert_eq!(window.find(item("refs/heads/main")).focused(), Some(true));
        window.press("end", cx);
        assert_eq!(window.find(item("refs/tags/v1.0.0")).focused(), Some(true));
        window.press("up", cx);
        assert_eq!(window.find(item("refs/remotes/upstream/main")).focused(), Some(true));
        window.press("shift-f10", cx);
        window.within("popup-menu").find_by_label("Copy branch name");
        window.press("escape", cx);
    })
    .unwrap();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("popup-menu").is_none());
        assert_eq!(window.find(item("refs/remotes/upstream/main")).focused(), Some(true));
        window.press("enter", cx);
        assert_eq!(desk.read(cx).ui.selected, Some(in_repo("shop", Kind::RemoteBranch, "upstream/main")));
        window.press("home", cx);
        assert_eq!(window.find(item("refs/heads/main")).focused(), Some(true));
        window.press("tab", cx);
        assert!(window.try_find("graph-ref-stack").is_none());
    })
    .unwrap();
}

#[gpui_kit::test]
fn graph_ref_stack_dispatches_the_non_primary_target_and_pins_its_menu(cx: &mut TestAppContext) {
    use hj_desk_core::run::Runner as _;
    use std::time::Duration;

    const BRANCH: &str = "fixture-stack-checkout";
    let (handle, desk, runner, repo) = checkout_demo(cx);
    let name = format!("origin/{BRANCH}");
    let raw = format!("refs/remotes/{name}");
    runner.run(&git::git(&repo).args(["update-ref", raw.as_str(), "HEAD"])).unwrap().ok().unwrap();
    cx.update_window(handle, |_, window, cx| desk.update(cx, |desk, cx| desk.refresh(super::super::RefreshKind::Keep, window, cx))).unwrap();
    cx.run_until_parked();
    let sha = ref_stack_fixture(cx, &desk, &["HEAD", "refs/heads/main", &raw, "tag: refs/tags/v1.0.0"]);
    let item = SharedString::from(format!("graph-ref-stack-item-shop-{sha}-{raw}"));
    let trigger = SharedString::from(format!("graph-ref-stack-trigger-shop-{sha}"));
    cx.update_window(handle, |_, window, cx| {
        window.hover(trigger.clone(), cx);
        window.right_click(item.clone(), cx);
        window.within("popup-menu").find_by_label(&format!("Checkout {name} as a local branch"));
        window.hover("graph-column-lanes", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.executor().advance_clock(Duration::from_millis(120));
    cx.update_window(handle, |_, window, cx| window.press("escape", cx)).unwrap();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("popup-menu").is_none());
        assert!(window.try_find("graph-ref-stack").is_some(), "Escape dismisses the pinned menu first");
        window.click(item.clone(), cx);
        assert_eq!(desk.read(cx).ui.selected, Some(in_repo("shop", Kind::RemoteBranch, &name)));
        assert!(window.try_find("graph-ref-stack").is_some(), "the first click must not leak the second click to Graph");
        window.double_click(item.clone(), cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert_checkouts(&runner, &repo, Some(&["checkout", "-b", BRANCH, "--track", &raw]));
}

#[gpui_kit::test]
fn graph_ref_stack_preserves_a_branch_drag_after_dismissing_the_card(cx: &mut TestAppContext) {
    let (handle, desk, runner, repo) = checkout_demo(cx);
    let sha = ref_stack_fixture(cx, &desk, &["HEAD", "refs/heads/main", "refs/remotes/origin/main", "refs/remotes/origin/stack-drag"]);
    let item = format!("graph-ref-stack-item-shop-{sha}-refs/remotes/origin/stack-drag");
    cx.update_window(handle, |_, window, cx| {
        let alternate = desk.read(cx).graph.history.as_ref().unwrap().rows.iter().rev().find(|row| row.commit.sha != sha).unwrap().commit.sha.clone();
        let id = format!("graph-commit-{alternate}");
        window.hover(format!("graph-ref-stack-trigger-shop-{sha}"), cx);
        let from = window.find(item).bounds().center();
        let to = window.within(id).find("graph-subject").bounds().center();
        window.drag(from, to, cx);
        assert!(window.try_find("graph-ref-stack").is_none());
        let popup = window.within("popup-menu");
        popup.find_by_label(&format!("Compare origin/stack-drag with {}", short(&alternate)));
    })
    .unwrap();
    cx.run_until_parked();
    assert_checkouts(&runner, &repo, None);
    assert!(desk.read_with(cx, |desk, _| desk.ui.selected.is_none()));
}

#[gpui_kit::test]
fn graph_ref_stack_flips_and_wheels_only_its_own_virtual_rows(cx: &mut TestAppContext) {
    let (handle, desk, _, _) = checkout_demo(cx);
    cx.simulate_window_resize(handle, size(px(900.), px(420.)));
    let mut raw = vec!["refs/heads/primary".to_owned()];
    raw.extend((0..12).map(|index| format!("tag: refs/tags/v{index:02}-{}", "long-branch-name-".repeat(6))));
    let (sha, offset) = cx
        .update_window(handle, |_, window, cx| {
            let sha = desk.update(cx, |desk, cx| {
                let history = desk.graph.history.as_mut().unwrap();
                let entry = &history.rows[0];
                let commit = entry.commit.clone();
                let lanes = entry.lanes.clone();
                let at = history.rows.len() + 20;
                history.rows.extend((0..60).map(|index| Entry::new(Commit { sha: format!("{index:040x}"), ..commit.clone() }, lanes.clone())));
                let row = &mut history.rows[at];
                row.commit.refs = raw.clone();
                install_commit_refs(std::slice::from_mut(row), &[], &history.repo);
                desk.graph.scroll.scroll_to_item(history.drafts.list_index(at), ScrollStrategy::Bottom);
                cx.notify();
                row.commit.sha.clone()
            });
            window.render_frame(cx);
            let offset = desk.read(cx).graph.scroll.0.borrow().base_handle.offset();
            (sha, offset)
        })
        .unwrap();
    let primary = format!("graph-ref-stack-item-shop-{sha}-refs/heads/primary");
    let first = format!("graph-ref-stack-item-shop-{sha}-refs/tags/{}", &raw[1][15..]);
    let last = format!("graph-ref-stack-item-shop-{sha}-refs/tags/{}", &raw.last().unwrap()[15..]);
    cx.update_window(handle, |_, window, cx| {
        let chip = window.within(format!("graph-commit-{sha}")).find("graph-ref-primary").bounds();
        window.hover(format!("graph-ref-stack-trigger-shop-{sha}"), cx);
        let stack = window.find("graph-ref-stack").bounds();
        assert!(stack.top() < chip.top());
        assert!(stack.right() <= px(892.) && stack.left() >= px(8.));
        assert!(stack.size.height <= px(194.) && stack.size.width <= px(480.));
        assert!(window.find(primary).bounds().contains(&chip.center()));
        assert!(window.find(first).visible());
        assert!(window.try_find(last.clone()).is_none_or(|row| !row.visible()));
        window.scroll("graph-ref-stack-list", gpui_kit::ScrollDelta::Lines(point(0., 15.)), cx);
        assert!(window.find(last).visible());
        assert_eq!(desk.read(cx).graph.scroll.0.borrow().base_handle.offset(), offset);
        // The list center is covered by the flipped card. Wheel over an uncovered lane.
        window.within(format!("graph-commit-{sha}")).scroll("graph-lanes-cell", gpui_kit::ScrollDelta::Lines(point(0., -5.)), cx);
        assert!(window.try_find("graph-ref-stack").is_none());
    })
    .unwrap();
}

#[gpui_kit::test]
fn graph_ref_stack_reuses_width_probes_and_stops_at_the_cap(cx: &mut TestAppContext) {
    let (handle, desk, _, _) = checkout_demo(cx);
    let mut raw = vec!["HEAD".to_owned(), "refs/heads/main".to_owned()];
    raw.extend((0..1_000).map(|n| format!("refs/remotes/origin/ref-{n:04}")));
    let sha = ref_stack_fixture(cx, &desk, &raw.iter().map(String::as_str).collect::<Vec<_>>());
    let trigger = format!("graph-ref-stack-trigger-shop-{sha}");
    let reopen = |cx: &mut TestAppContext| {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            window.hover("graph-column-lanes", cx);
            window.hover(trigger.clone(), cx);
            let width = window.find("graph-ref-stack").bounds().size.width;
            let probes = desk.read(cx).graph.history.as_ref().unwrap().rows.iter().find(|row| row.commit.sha == sha).unwrap().refs.width_probes;
            window.press("escape", cx);
            (width, probes)
        })
        .unwrap()
    };
    let (short_width, probes) = reopen(cx);
    assert!(short_width < px(480.));
    assert_eq!(probes, 1_001, "the uncapped result measures all refs once");
    assert_eq!(reopen(cx), (short_width, 1_001));

    // Same commit and ref count, with a changed name in the first remote row.
    raw[2] = format!("refs/remotes/origin/{}", "W".repeat(100));
    assert_eq!(ref_stack_fixture(cx, &desk, &raw.iter().map(String::as_str).collect::<Vec<_>>()), sha);
    assert_eq!(reopen(cx), (px(480.), 2), "only main and the first remote are probed");
    assert_eq!(reopen(cx), (px(480.), 2));

    desk.update(cx, |desk, _| {
        let refs = &mut desk.graph.history.as_mut().unwrap().rows.iter_mut().find(|row| row.commit.sha == sha).unwrap().refs;
        let width = refs.width.as_ref().unwrap();
        let mut font = width.font.clone();
        let size = width.size;
        let mut measure = |name: SharedString| {
            assert_eq!(name.as_ref(), "main");
            px(500.)
        };
        font.weight = if font.weight == gpui_kit::FontWeight::BOLD { gpui_kit::FontWeight::NORMAL } else { gpui_kit::FontWeight::BOLD };
        assert_eq!(refs.measure_stack_width(font.clone(), size, px(480.), &mut measure), px(480.));
        assert_eq!(refs.width_probes, 3, "a different font restarts from the first row");
        assert_eq!(refs.measure_stack_width(font, size + px(1.), px(480.), &mut measure), px(480.));
        assert_eq!(refs.width_probes, 4, "a different effective font size also restarts");
    });
}

#[gpui_kit::test]
fn graph_ref_stack_distinguishes_real_attached_and_detached_head_at_the_same_tip(cx: &mut TestAppContext) {
    let (mut config, backend) = crate::demo::build().unwrap();
    let path = backend.state_dir.join("graph-main-only");
    std::fs::create_dir(&path).unwrap();
    let runner = backend.runner.clone();
    let git = |args: &[&str]| runner.run(&git::git(&path).args(args.iter().copied())).unwrap().ok().unwrap().trim().to_owned();
    git(&["init", "-q", "-b", "main"]);
    git(&[
        "-c",
        "user.name=Graph Fixture",
        "-c",
        "user.email=graph@example.test",
        "-c",
        "commit.gpgsign=false",
        "commit",
        "--allow-empty",
        "-qm",
        "Graph HEAD fixture",
    ]);
    let sha = git(&["rev-parse", "HEAD"]);
    let decorations = || git(&["log", "-1", "--decorate=full", "--format=%D"]);
    assert_eq!(decorations(), "HEAD -> refs/heads/main");
    config.repos.iter_mut().find(|repo| repo.id == "shop").unwrap().path = path.clone();
    config.save(&backend.config_path).unwrap();
    let (handle, desk) = super::super::cache_tests::open_with(cx, config, backend, Duration::ZERO);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    cx.run_until_parked();
    let trigger = format!("graph-ref-stack-trigger-shop-{sha}");
    let row = format!("graph-commit-{sha}");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.within(row.clone()).find("graph-ref-main");
        assert!(window.try_find(trigger.clone()).is_none());
        let history = desk.read(cx).graph.history.as_ref().unwrap();
        let primary = history.rows.iter().find(|entry| entry.commit.sha == sha).unwrap().refs.primary().unwrap();
        assert!(matches!(primary, CommitChip::Ref { head: true, .. }));
    })
    .unwrap();

    git(&["checkout", "-q", "--detach", "HEAD"]);
    assert_eq!(git(&["rev-parse", "HEAD"]), sha);
    assert_eq!(decorations(), "HEAD, refs/heads/main");
    cx.update_window(handle, |_, window, cx| {
        desk.update(cx, |desk, cx| desk.refresh(super::super::RefreshKind::Keep, window, cx));
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.within(row).find("graph-ref-HEAD");
        assert_eq!(window.find(trigger.clone()).label(), Some(format!("Show all 2 refs for {}", &sha[..7]).as_str()));
        window.hover(trigger, cx);
        let head = window.find(format!("graph-ref-stack-item-shop-{sha}-HEAD"));
        let main = window.find(format!("graph-ref-stack-item-shop-{sha}-refs/heads/main"));
        assert_eq!(head.role(), Some(Role::Label));
        assert_eq!(head.label(), Some("Detached: HEAD"));
        assert_eq!(main.role(), Some(Role::Button));
        assert_eq!(main.label(), Some("Local branch: main"));
    })
    .unwrap();
}

#[gpui_kit::test]
fn graph_ref_stack_does_not_open_for_zero_or_one_ref(cx: &mut TestAppContext) {
    let (handle, desk, _, _) = checkout_demo(cx);
    let sha = ref_stack_fixture(cx, &desk, &["HEAD", "refs/heads/main", "refs/remotes/origin/HEAD"]);
    let trigger = format!("graph-ref-stack-trigger-shop-{sha}");
    let commit = SharedString::from(format!("graph-commit-{sha}"));
    cx.update_window(handle, |_, window, cx| {
        window.within(commit.clone()).hover("graph-ref-main", cx);
        assert!(window.try_find(trigger.clone()).is_none());
        assert!(window.try_find("graph-ref-stack").is_none());
    })
    .unwrap();
    ref_stack_fixture(cx, &desk, &[]);
    cx.update_window(handle, |_, window, cx| {
        window.within(commit).hover("graph-refs-cell", cx);
        assert!(window.try_find(trigger).is_none());
        assert!(window.try_find("graph-ref-stack").is_none());
    })
    .unwrap();
}

#[gpui_kit::test]
fn a_commit_with_many_refs_refreshes_its_cached_overflow_when_tracking_changes(cx: &mut TestAppContext) {
    use gpui_kit::base::test_support::texts;

    const REPO: &str = "shop";
    const REMOTES: usize = 1_000;
    const BRANCHES: usize = 10_000;
    let tracked = "origin/fixture-0";
    let (handle, desk) = crate::tests::open_demo(cx);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    cx.update_window(handle, |_, window, cx| window.render_frame(cx)).unwrap();
    cx.run_until_parked();
    let row_id = desk.update(cx, |desk, cx| {
        let history = desk.graph.history.as_mut().unwrap();
        let row = history.rows.iter_mut().find(|row| row.refs.head).unwrap();
        let repo = Arc::make_mut(&mut desk.snapshot).repos.iter_mut().find(|data| data.id == REPO).unwrap();
        let main = repo.branches.iter_mut().find(|b| b.is_head).unwrap();
        main.upstream = None;
        let template = main.clone();
        repo.branches.extend((0..BRANCHES).map(|i| git::Branch { name: format!("fixture-local-{i}"), is_head: false, ..template.clone() }));
        row.commit.refs = vec!["HEAD".into(), "refs/heads/main".into(), "refs/remotes/origin/HEAD".into()];
        for i in 0..REMOTES {
            let name = format!("origin/fixture-{i}");
            row.commit.refs.push(format!("refs/remotes/{name}"));
            repo.branches.push(git::Branch { name, kind: RefKind::Remote { remote: "origin".into() }, is_head: false, ..template.clone() });
        }
        install_commit_refs(std::slice::from_mut(row), &repo.branches, REPO);
        cx.notify();
        row.commit.sha.clone()
    });
    let trigger = SharedString::from(format!("graph-ref-stack-trigger-shop-{row_id}"));
    let label = |count| format!("Show all {count} refs for {}", &row_id[..7]);
    let (before, after) = (label(1001), label(1000));
    let row_id = SharedString::from(format!("graph-commit-{row_id}"));
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let row = window.within(row_id.clone());
        assert_eq!(row.find("graph-ref-main").label(), Some("main"));
        let more = row.find(trigger.clone());
        assert_eq!(more.label(), Some(before.as_str()));
        assert!(texts(window).iter().any(|t| t.path().starts_with(more.path()) && t.text() == "+1000"));

        desk.update(cx, |desk, cx| {
            let mut snapshot = (*desk.snapshot).clone();
            let repo = snapshot.repos.iter_mut().find(|repo| repo.id == REPO).unwrap();
            repo.branches.iter_mut().find(|b| b.is_head).unwrap().upstream = Some(tracked.into());
            desk.apply_snapshot(snapshot, window, cx);
        });
        // The same page remains available; no new history read needs to finish.
        window.render_frame(cx);
        let row = window.within(row_id);
        assert_eq!(row.find("graph-ref-main").label(), Some("main · origin/fixture-0"));
        let more = row.find(trigger);
        assert_eq!(more.label(), Some(after.as_str()), "the synced remote no longer contributes a second row");
        assert!(texts(window).iter().any(|t| t.path().starts_with(more.path()) && t.text() == "+999"));
    })
    .unwrap();
}

#[gpui_kit::test]
fn graph_and_ref_ages_stay_still_until_a_fresh_snapshot_is_installed(cx: &mut TestAppContext) {
    let (handle, desk) = crate::tests::open_demo(cx);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    cx.update_window(handle, |_, window, cx| window.render_frame(cx)).unwrap();
    cx.run_until_parked();
    desk.update(cx, |desk, cx| {
        let now = time::now();
        desk.last_update = Some(now - 120);
        let history = desk.graph.history.as_mut().unwrap();
        let entry = history.rows.iter_mut().find(|row| row.commit.refs.iter().any(|name| name == "refs/heads/main")).unwrap();
        entry.commit.authored_at = now - 300;
        let shop = Arc::make_mut(&mut desk.snapshot).repos.iter_mut().find(|repo| repo.id == "shop").unwrap();
        shop.branches.iter_mut().find(|branch| branch.name == "main").unwrap().committed_at = now - 300;
        cx.notify();
    });
    let ages = |desk: &HjDesk| {
        let history = desk.graph.history.as_ref().unwrap();
        let entry = history.rows.iter().find(|row| row.commit.refs.iter().any(|name| name == "refs/heads/main")).unwrap();
        (
            SharedString::from(format!("graph-commit-{}", entry.commit.sha)),
            model::ago(desk.snapshot_time(), entry.commit.authored_at),
            ref_entries(&desk.snapshot, "shop", desk.snapshot_time()).into_iter().find(|row| row.name == "main").unwrap().note,
        )
    };
    let before = cx.read(|cx| ages(desk.read(cx)));
    cx.executor().advance_clock(std::time::Duration::from_secs(120));
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.within(before.0.clone()).find("graph-date-cell").label(), Some(before.1.as_str()));
        assert_eq!(ages(desk.read(cx)), before);
        desk.update(cx, |desk, cx| desk.apply_snapshot((*desk.snapshot).clone(), window, cx));
        window.render_frame(cx);
        let after = ages(desk.read(cx));
        assert_ne!(after.1, before.1);
        assert_ne!(after.2, before.2);
        assert_eq!(window.within(after.0).find("graph-date-cell").label(), Some(after.1.as_str()));
    })
    .unwrap();
}

fn checkout_demo(cx: &mut TestAppContext) -> (gpui_kit::AnyWindowHandle, Entity<HjDesk>, Arc<crate::demo::DemoRunner>, PathBuf) {
    let (handle, desk) = crate::tests::open_demo(cx);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    cx.update_window(handle, |_, window, cx| window.render_frame(cx)).unwrap();
    cx.run_until_parked();
    let (runner, repo) = cx.read(|cx| {
        let desk = desk.read(cx);
        (desk.session.as_ref().unwrap().backend.demo_runner.as_ref().unwrap().clone(), desk.snapshot.repo_env("shop").unwrap().path.clone())
    });
    (handle, desk, runner, repo)
}

fn graph_walk_commands(runner: &crate::demo::DemoRunner, path: &std::path::Path) -> Vec<hj_desk_core::run::Cmd> {
    let path = path.to_string_lossy();
    let prefix = ["-C", path.as_ref(), "--no-optional-locks", "log", "--date-order", "--decorate=full"];
    runner.commands().into_iter().filter(|cmd| cmd.program == "git" && cmd.args.iter().map(String::as_str).take(prefix.len()).eq(prefix)).collect()
}

fn paged_graph_demo() -> (hj_desk_core::config::Config, model::Backend, PathBuf) {
    use hj_desk_core::run::Runner as _;
    use std::fmt::Write as _;

    let (config, backend) = crate::demo::build().unwrap();
    let path = config.repos.iter().find(|repo| repo.id == "shop").unwrap().path.clone();
    let runner = backend.demo_runner.as_ref().unwrap().clone();
    let git = |args: &[&str]| runner.run(&git::git(&path).args(args.iter().copied())).unwrap().ok().unwrap();
    let base = git(&["rev-parse", "HEAD"]);
    let mut history = String::new();
    for ix in 1..=(3 * super::DEFAULT_COMMIT_LIMIT + 7) {
        let subject = format!("Walk row {ix}");
        writeln!(
            history,
            "commit refs/heads/main\nmark :{ix}\ncommitter Walk <walk@example.test> {} +0000\ndata {}\n{subject}",
            1_900_000_000 + ix,
            subject.len()
        )
        .unwrap();
        if ix == 1 {
            writeln!(history, "from {}", base.trim()).unwrap();
        }
        writeln!(history).unwrap();
        if ix == super::DEFAULT_COMMIT_LIMIT / 2 {
            writeln!(history, "reset refs/heads/old-walk\nfrom :{ix}\n").unwrap();
        }
    }
    runner.run(&git::git(&path).args(["fast-import", "--quiet"]).stdin(history)).unwrap().ok().unwrap();
    (config, backend, path)
}

#[gpui_kit::test]
fn toolbar_current_finds_a_detached_head_on_later_pages_and_recenters_it(cx: &mut TestAppContext) {
    use hj_desk_core::run::Runner as _;

    let (config, backend, path) = paged_graph_demo();
    let runner = backend.demo_runner.as_ref().unwrap().clone();
    let git = |args: &[&str]| runner.run(&git::git(&path).args(args.iter().copied())).unwrap().ok().unwrap();
    git(&["checkout", "-q", "--detach", "old-walk"]);
    let head = git(&["rev-parse", "HEAD"]);
    let id = format!("graph-commit-{}", head.trim());
    let (handle, desk) = super::super::cache_tests::open_with(cx, config, backend, Duration::ZERO);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find(id.clone()).is_none());
        window.click("graph-show-refs", cx);
        assert_eq!(window.find("toolbar-current").label(), Some("Current"));
        window.click("toolbar-current", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        let centered = |window: &mut Window| {
            let row = window.find(id.clone());
            assert_eq!(row.selected(), Some(true));
            assert!((row.bounds().center().y - window.find("graph-list").bounds().center().y).abs() <= px(1.));
        };
        window.render_frame(cx);
        centered(window);
        let graph = &desk.read(cx).graph;
        let history = graph.history.as_ref().unwrap();
        assert_eq!(history.rows.len(), 3 * DEFAULT_COMMIT_LIMIT, "stop after finding HEAD");
        graph.scroll.scroll_to_item_strict(history.drafts.list_index(history.tip_row.unwrap()), ScrollStrategy::Top);
        window.render_frame(cx);
        assert!(window.find(id.clone()).bounds().center().y < window.find("graph-list").bounds().center().y);
        window.click("toolbar-current", cx);
        window.render_frame(cx);
        centered(window);
    })
    .unwrap();
    assert_eq!(graph_walk_commands(&runner, &path).len(), 1);
    assert_eq!(git(&["rev-parse", "HEAD"]), head);
}

#[gpui_kit::test]
fn toolbar_current_is_disabled_before_the_first_commit(cx: &mut TestAppContext) {
    let (mut config, backend) = crate::demo::build().unwrap();
    let path = backend.state_dir.join("unborn");
    backend.runner.run(&git::git(&backend.state_dir).args(["init", "-q", "unborn"])).unwrap().ok().unwrap();
    config.repos.iter_mut().find(|repo| repo.id == "shop").unwrap().path = path;
    config.save(&backend.config_path).unwrap();
    let (handle, desk) = super::super::cache_tests::open_with(cx, config, backend, Duration::ZERO);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let button = window.find("toolbar-current");
        assert_eq!(button.disabled(), Some(true));
        assert_eq!(button.description(), Some("Current · HEAD has no commits yet"));
    })
    .unwrap();
}

#[gpui_kit::test]
fn toolbar_current_returns_from_changes_and_reveals_the_checkout_despite_an_author_filter(cx: &mut TestAppContext) {
    let (handle, desk, _, _) = checkout_demo(cx);
    let id = desk.update(cx, |desk, cx| {
        let head = desk.active_repository().unwrap().configured_worktree().unwrap().sha.clone();
        desk.change_graph_authors("shop", Some(("missing@example.test", true)), cx);
        format!("graph-commit-{head}")
    });
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find(id.clone()).is_none());
        window.click("graph-show-changes", cx);
        assert!(desk.read(cx).changes.active);
        window.click("toolbar-current", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find(id).selected(), Some(true));
        assert!(!desk.read(cx).changes.active);
    })
    .unwrap();
}

#[gpui_kit::test]
fn graph_page_loading_tracks_only_the_requested_page(cx: &mut TestAppContext) {
    let (config, backend, path) = paged_graph_demo();
    let runner = backend.runner.clone();
    let (handle, desk) = super::super::cache_tests::open_with(cx, config, backend, Duration::ZERO);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    cx.run_until_parked();
    let request = |cx: &mut TestAppContext| {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            let button = window.find("graph-load-more");
            assert_eq!(button.label(), Some("Load 500 more"));
            assert_ne!(button.disabled(), Some(true));
            window.click("graph-load-more", cx);
            window.render_frame(cx);
            let button = window.find("graph-load-more");
            assert_eq!(button.label(), Some("Loading…"));
            assert_eq!(button.disabled(), Some(true));
        })
        .unwrap();
    };
    request(cx);
    cx.run_until_parked();
    request(cx);
    cx.update_window(handle, |_, window, cx| {
        desk.update(cx, |desk, cx| desk.change_graph_authors("shop", Some(("walk@example.test", true)), cx));
        window.render_frame(cx);
        let button = window.find("graph-load-more");
        assert_eq!(button.label(), Some("Load 500 more"));
        assert_eq!(button.disabled(), Some(true));
    })
    .unwrap();
    cx.run_until_parked();

    // Git cannot use a regular file as its working directory.
    let walk = git::GraphWalk::start(&*runner, &path.join(".git/HEAD"), &[], &git::GraphRoots::default()).unwrap();
    desk.update(cx, |desk, _| desk.graph.history.as_mut().unwrap().walk = Some(walk));
    request(cx);
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("graph-load-more").is_none());
        window.click("graph-retry", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("graph-load-more").label(), Some("Load 500 more"));
    })
    .unwrap();
}

#[gpui_kit::test]
fn graph_only_loads_more_on_request_and_reveals_old_branch_with_the_same_walk(cx: &mut TestAppContext) {
    use hj_desk_core::run::Runner as _;

    let (config, backend, path) = paged_graph_demo();
    let runner = backend.demo_runner.as_ref().unwrap().clone();
    let git = |args: &[&str]| runner.run(&git::git(&path).args(args.iter().copied())).unwrap().ok().unwrap();
    let old_tip = git(&["rev-parse", "old-walk"]).trim().to_owned();
    let log_count = || {
        let walks = graph_walk_commands(&runner, &path);
        assert!(walks.iter().all(|cmd| !cmd.args.iter().any(|arg| arg.starts_with("--skip"))));
        walks.len()
    };
    let (handle, desk) = super::super::cache_tests::open_with(cx, config, backend, std::time::Duration::ZERO);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    cx.run_until_parked();
    let rows = |cx: &mut TestAppContext| cx.read(|cx| desk.read(cx).graph.history.as_ref().unwrap().rows.len());
    assert_eq!(rows(cx), super::DEFAULT_COMMIT_LIMIT);
    assert_eq!(log_count(), 1);
    cx.update_window(handle, |_, window, cx| {
        desk.read(cx).graph.scroll.scroll_to_item(super::DEFAULT_COMMIT_LIMIT - 1, ScrollStrategy::Nearest);
        window.render_frame(cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert_eq!(rows(cx), super::DEFAULT_COMMIT_LIMIT, "scrolling must not bypass the initial commit cap");
    assert_eq!(log_count(), 1);

    cx.update_window(handle, |_, window, cx| {
        desk.update(cx, |desk, cx| desk.select_graph_revision(in_repo("shop", Kind::Local, "old-walk"), window, cx));
        window.render_frame(cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert_eq!(rows(cx), super::DEFAULT_COMMIT_LIMIT, "selecting an old branch does not request pages");
    for count in [2 * super::DEFAULT_COMMIT_LIMIT, 3 * super::DEFAULT_COMMIT_LIMIT] {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            window.click("graph-load-more", cx);
        })
        .unwrap();
        cx.run_until_parked();
        assert_eq!(rows(cx), count);
    }
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.find(format!("graph-commit-{old_tip}")).visible());
    })
    .unwrap();
    assert_eq!(rows(cx), 3 * super::DEFAULT_COMMIT_LIMIT);
    assert_eq!(log_count(), 1);

    git(&["-c", "commit.gpgsign=false", "commit", "--allow-empty", "-qm", "New generation"]);
    let new_tip = git(&["rev-parse", "HEAD"]);
    cx.update_window(handle, |_, window, cx| {
        desk.update(cx, |desk, cx| desk.refresh(super::super::RefreshKind::Keep, window, cx));
    })
    .unwrap();
    cx.run_until_parked();
    cx.read(|cx| assert_eq!(desk.read(cx).graph.history.as_ref().unwrap().rows[0].commit.sha, new_tip.trim()));
    assert_eq!(log_count(), 2, "Refresh replaces rather than extending the old walk");
}

#[gpui_kit::test]
fn graph_refresh_restarts_when_the_configured_worktree_head_moves(cx: &mut TestAppContext) {
    check_configured_worktree_head(cx, std::path::Path::to_path_buf);
}

#[cfg(unix)]
#[gpui_kit::test]
fn graph_refresh_restarts_when_a_symlinked_worktree_head_moves(cx: &mut TestAppContext) {
    check_configured_worktree_head(cx, |linked| {
        let alias = linked.with_file_name("graph-linked-alias");
        std::os::unix::fs::symlink(linked, &alias).unwrap();
        alias
    });
}

fn check_configured_worktree_head(cx: &mut TestAppContext, configured_path: impl FnOnce(&std::path::Path) -> PathBuf) {
    use hj_desk_core::run::Runner as _;

    let (mut config, backend) = crate::demo::build().unwrap();
    let repo = config.repos.iter_mut().find(|repo| repo.id == "shop").unwrap();
    let main = repo.path.clone();
    let linked = main.with_file_name("graph-linked");
    let runner = backend.demo_runner.as_ref().unwrap().clone();
    let run = |path, args: &[&str]| runner.run(&git::git(path).args(args.iter().copied())).unwrap().ok().unwrap();
    run(&main, &["worktree", "add", "-q", "--detach", linked.to_str().unwrap()]);
    let configured = configured_path(&linked);
    repo.path = configured.clone();
    config.save(&backend.config_path).unwrap();
    let log_count = || graph_walk_commands(&runner, &configured).len();
    let (handle, desk) = super::super::cache_tests::open_with(cx, config, backend, std::time::Duration::ZERO);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    let initial_walks = log_count();
    assert!(initial_walks > 0);
    let main_head = run(&main, &["rev-parse", "HEAD"]);
    let refs = || run(&main, &["show-ref"]);
    let before_refs = refs();
    runner
        .run(&git::git(&configured).env("GIT_COMMITTER_DATE", "2038-01-01T00:00:00Z").args([
            "-c",
            "commit.gpgsign=false",
            "commit",
            "--allow-empty",
            "-qm",
            "Linked HEAD moved",
        ]))
        .unwrap()
        .ok()
        .unwrap();
    let new_head = run(&configured, &["rev-parse", "HEAD"]);
    assert_eq!(run(&main, &["rev-parse", "HEAD"]), main_head);
    assert_eq!(refs(), before_refs, "only detached HEAD should move");
    assert_eq!(run(&configured, &["rev-list", "--topo-order", "--branches", "--remotes", "--tags", "HEAD", "-n1"]), new_head);
    cx.update_window(handle, |_, window, cx| {
        desk.update(cx, |desk, cx| desk.refresh(super::super::RefreshKind::Keep, window, cx));
    })
    .unwrap();
    cx.run_until_parked();
    cx.read(|cx| {
        let history = desk.read(cx).graph.history.as_ref().unwrap();
        assert_eq!(history.path, configured);
        assert_eq!(history.rows[0].commit.sha, new_head.trim(), "Graph kept an old HEAD from the configured linked Worktree");
    });
    assert_eq!(log_count(), initial_walks + 1, "a detached HEAD move must start one new walk");
}

#[test]
fn graph_repository_choices_keep_desk_ordinals_with_missing_repositories_and_ticket_links() {
    let repos: Vec<_> = (0..1_000).map(|index| format!("repo-{index}")).collect();
    let ready = repos.iter().enumerate().rev().filter(|(index, _)| index % 3 != 0).map(|(_, id)| id.as_str());
    let branches = HashMap::from([("repo-0", "missing"), ("repo-8", "ticket-b"), ("repo-5", "ticket-a")]);
    let choices: Vec<_> = super::graph_repository_choices(&repos, ready, &branches).collect();
    assert_eq!(&choices[..2], &[(5, "repo-5", Some("ticket-a")), (8, "repo-8", Some("ticket-b"))]);
    let expected = repos.iter().enumerate().filter(|(index, _)| index % 3 != 0 && ![5, 8].contains(index)).map(|(ordinal, id)| (ordinal, id.as_str(), None));
    assert!(choices[2..].iter().copied().eq(expected));
    let desk = hj_desk_core::config::Desk { repos, ..Default::default() };
    for (ordinal, id) in [(5, "repo-5"), (8, "repo-8"), (1, "repo-1")] {
        for dark in [false, true] {
            assert_eq!(super::repo_mark_color_at(desk.repos.len(), ordinal, dark), super::super::repo_mark_color(&desk, id, dark));
        }
    }
}

#[gpui_kit::test]
fn graph_repository_switcher_lists_ticket_repositories_first_and_drives_the_toolbar(cx: &mut TestAppContext) {
    let (mut config, backend) = crate::demo::build().unwrap();
    config.desk_mut(crate::demo::SHOP).unwrap().repos.push("pay".into());
    config.save(&backend.config_path).unwrap();
    let (window, desk) = super::super::cache_tests::open_with(cx, config, backend, std::time::Duration::ZERO);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    cx.run_until_parked();
    let (key, branch) = cx.read(|cx| {
        let state = desk.read(cx);
        let item = state.snapshot.items.iter().find(|item| item.repo == "pay" && !item.tickets.is_empty()).unwrap();
        (item.tickets[0].clone(), item.branch.clone())
    });
    let pay = format!("pay: {branch}");
    cx.update_window(window, |_, window, cx| {
        desk.update(cx, |desk, cx| {
            desk.ui.selected = Some(Selection::Ticket(key.clone()));
            desk.rebuild(window, cx);
        });
        window.render_frame(cx);
        assert_eq!(window.find("graph-repository").label(), Some("pay"));
        assert_eq!(window.within("graph-repository").find("repo-mark").bounds().size, gpui_kit::size(px(8.), px(8.)));
        window.click("graph-repository", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        let mut menu = window.within("popup-menu");
        let linked = menu.find_by_label(&pay);
        let other = menu.find_by_label("shop");
        assert!(linked.bounds().top() < other.bounds().top());
        assert_eq!(linked.checked(), Some(true));
        assert_eq!(menu.find_all("repo-mark").len(), 2);
        menu.click(other.path().last().unwrap().clone(), cx);
        assert_eq!(window.find("graph-repository").label(), Some("shop"));
        assert_eq!(window.find("toolbar-repo").label(), Some("Repository shop"));
        assert_eq!(desk.read(cx).ui.selected, Some(Selection::Ticket(key)));
        assert!(window.try_find("action-toast-message").is_none());
        desk.update(cx, |desk, cx| desk.switch_desk(crate::demo::PAY, window, cx));
        window.render_frame(cx);
        assert_eq!(window.find("graph-repository").label(), Some("pay"));
        assert!(window.within("graph-repository").try_find("repo-mark").is_none());
        window.click("graph-repository", cx);
        assert!(window.try_find("popup-menu").is_none());
    })
    .unwrap();
}

fn drag_column(window: &mut Window, cx: &mut App, column: Column, dx: f32) {
    let from = window.find(column.handle().0).bounds().center();
    window.drag(from, point(from.x + px(dx), from.y + px(30.)), cx);
}

#[gpui_kit::test]
fn s135_narrow_graph_shows_both_reset_subjects_and_keeps_custom_widths(cx: &mut TestAppContext) {
    let (handle, desk, _, _) = checkout_demo(cx);
    cx.simulate_window_resize(handle, gpui_kit::size(px(1440.), px(900.)));
    cx.update_window(handle, |_, window, cx| {
        window.click("tickets-row-ABC-135", cx);
        let viewport = window.find("graph-horizontal-scroll").bounds();
        assert_eq!(viewport.size.width, px(432.));
        let history = desk.read(cx).graph.history.as_ref().unwrap();
        let subjects = [("ABC-136 Use absolute reset links", "ABC-136 Use absolute…"), ("ABC-136 Add the reset link", "ABC-136 Add the reset…")];
        let heading = window.find("graph-column-description").bounds();
        for (subject, distinguishing_prefix) in subjects {
            let commit = history.rows.iter().find(|entry| entry.commit.subject == subject).unwrap();
            let row = window.within(SharedString::from(format!("graph-commit-{}", commit.commit.sha)));
            let cell = row.find("graph-subject").bounds();
            let text: SharedString = distinguishing_prefix.into();
            let run = window.text_style().to_run(text.len());
            let required = window.text_system().shape_line(text, ROW_FONT.to_pixels(window.rem_size()), &[run], None).width();
            assert_eq!((cell.left(), cell.right()), (heading.left(), heading.right()));
            assert!(
                cell.size.width >= required && cell.right() <= viewport.right(),
                "{distinguishing_prefix} needs {required:?} and must fit within {viewport:?}: {cell:?}"
            );
        }
        let refs = window.find("graph-column-refs").bounds().size.width;
        drag_column(window, cx, Column::Refs, 24.);
        assert_eq!(window.find("graph-column-refs").bounds().size.width, refs + px(24.));
    })
    .unwrap();
    cx.simulate_window_resize(handle, gpui_kit::size(px(1920.), px(900.)));
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let width = window.find("graph-column-refs").bounds().size.width;
        assert_eq!(width, px(136.));
        assert_eq!(window.find("graph-author-heading").bounds().size.width, px(60.));
        window.double_click(Column::Refs.handle().0, cx);
        assert_eq!(window.find("graph-column-refs").bounds().size.width, px(140.));
    })
    .unwrap();
}

#[gpui_kit::test]
fn graph_column_handles_move_the_header_and_rows_together(cx: &mut TestAppContext) {
    let (handle, desk, _, _) = checkout_demo(cx);
    // Keep Description above its minimum; the overflow test exercises the narrow case.
    cx.simulate_window_resize(handle, gpui_kit::size(px(1920.), px(900.)));
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let head = commit_ids(desk.read(cx))[0].clone();
        let check = |window: &mut Window, header, cell| {
            let header = window.find(header).bounds();
            let row = window.within(head.clone()).find(cell).bounds();
            assert_eq!((row.left(), row.size.width), (header.left(), header.size.width));
            header.size.width
        };
        let desc = |window: &mut Window| check(window, "graph-column-description", "graph-subject");
        for (column, header, cell, dx) in [
            (Column::Lanes, "graph-column-lanes", "graph-lanes-cell", 20.),
            (Column::Refs, "graph-column-refs", "graph-refs-cell", -48.),
            (Column::Author, "graph-author-heading", "graph-author-cell", -42.),
            (Column::Date, "graph-column-date", "graph-date-cell", -25.),
            (Column::Commit, "graph-column-commit", "graph-commit-cell", -15.),
        ] {
            let before = check(window, header, cell);
            let before_desc = desc(window);
            let handle = window.find(column.handle().0).bounds();
            assert_eq!(handle.size, gpui_kit::size(px(8.), px(21.)));
            let from = handle.left();
            drag_column(window, cx, column, dx);
            let delta = px(if column.expands_right() { dx } else { -dx });
            assert_eq!(check(window, header, cell), before + delta);
            assert_eq!(desc(window), before_desc - delta);
            assert_eq!(window.find(column.handle().0).bounds().left(), from + px(dx));
            assert!(window.try_find("graph-author-search").is_none());
        }
        let chip = SharedString::from(format!("graph-ref-{PAGING}"));
        let narrow_chip = window.find(chip.clone()).bounds().size.width;
        assert_eq!(check(window, "graph-column-refs", "graph-refs-cell"), px(92.));
        drag_column(window, cx, Column::Refs, -150.);
        assert_eq!(check(window, "graph-column-refs", "graph-refs-cell"), px(72.));
        drag_column(window, cx, Column::Refs, 400.);
        assert_eq!(check(window, "graph-column-refs", "graph-refs-cell"), px(320.));
        assert!(window.find(chip).bounds().size.width > narrow_chip);
        window.double_click(Column::Refs.handle().0, cx);
        assert_eq!(check(window, "graph-column-refs", "graph-refs-cell"), px(140.));
        window.right_click("graph-column-header", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let mut menu = window.within("popup-menu");
        let reset = menu.find_by_label("Reset column widths");
        assert_ne!(reset.disabled(), Some(true));
        menu.click(reset.path().last().unwrap().clone(), cx);
        assert_eq!(window.find("graph-author-heading").bounds().size.width, px(60.));
        assert_eq!(window.find("graph-column-date").bounds().size.width, px(52.));
        assert_eq!(window.find("graph-column-commit").bounds().size.width, px(46.));
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| window.right_click("graph-column-header", cx)).unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.within("popup-menu").find_by_label("Reset column widths").disabled(), Some(true));
    })
    .unwrap();
}

#[gpui_kit::test]
fn graph_column_guide_and_cancel_do_not_publish_the_drag(cx: &mut TestAppContext) {
    use gpui_kit::InputEvent as _;

    let (handle, desk, _, _) = checkout_demo(cx);
    let state = cx.read(|cx| desk.read(cx).session.as_ref().unwrap().backend.state_dir.join("graph-columns.json"));
    cx.update_window(handle, |_, window, cx| {
        window.click("tickets-row-ABC-135", cx);
        let (id, _) = Column::Refs.handle();
        let hairline = window.within(id).find("graph-resize-hairline").bounds();
        let scale = window.scale_factor();
        let border = cx.theme().border;
        let accent = cx.theme().primary;
        let has_color =
            |window: &Window, color: Hsla| window.painted_quads().iter().any(|quad| quad.bounds == hairline.scale(scale) && quad.background == color.into());
        assert_eq!(hairline.size.width, px(1.));
        assert!(has_color(window, border));
        window.hover(id, cx);
        assert!(has_color(window, accent));
        let origin = window.find(id).bounds().center();
        let position = point(origin.x + px(26.), origin.y + px(30.));
        let modifiers = Modifiers::default();
        window.dispatch_event(
            MouseDownEvent { button: MouseButton::Left, position: origin, modifiers, click_count: 1, first_mouse: false }.to_platform_input(),
            cx,
        );
        window.dispatch_event(MouseMoveEvent { position, pressed_button: Some(MouseButton::Left), modifiers }.to_platform_input(), cx);
        window.render_frame(cx);
        assert_eq!(window.find("graph-column-refs").bounds().size.width, px(138.));
        let guide = window.find("graph-resize-guide").bounds();
        assert_eq!(guide.center().x, window.find(id).bounds().center().x);
        assert_eq!(guide.size.width, px(1.));
        assert_eq!(guide.top(), window.find("graph-column-header").bounds().top());
        assert_eq!(guide.bottom(), window.find("graph-scroll").bounds().bottom());
        assert!(!state.exists());
        window.press("escape", cx);
        assert_eq!(window.find("graph-column-refs").bounds().size.width, px(112.));
        assert!(window.try_find("graph-resize-guide").is_none());
        window.dispatch_event(MouseUpEvent { button: MouseButton::Left, position, modifiers, click_count: 1 }.to_platform_input(), cx);
        drag_column(window, cx, Column::Refs, 0.);
        window.double_click(id, cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert!(!state.exists(), "cancelled and unchanged widths must not be written");
}

#[gpui_kit::test]
fn graph_column_reset_stays_responsive_and_saves_after_a_delayed_drag(cx: &mut TestAppContext) {
    let (handle, desk, _, _) = checkout_demo(cx);
    let (dir, store) = cx.read(|cx| {
        let desk = desk.read(cx);
        (desk.session.as_ref().unwrap().backend.state_dir.clone(), desk.graph.column_store.clone())
    });
    let pause = || {
        let (resume, gate) = smol::channel::bounded(1);
        store.0.try_send(ColumnIo::Pause(gate)).unwrap();
        resume
    };
    let stored = || store::load::<GraphColumnWidths>(&dir, COLUMN_STATE, COLUMN_STATE_VERSION).map(|widths| widths.data.refs);
    let drag_gate = pause();
    cx.update_window(handle, |_, window, cx| {
        window.click("tickets-row-ABC-135", cx);
        drag_column(window, cx, Column::Refs, 34.);
        assert_eq!(window.find("graph-column-refs").bounds().size.width, px(146.));
    })
    .unwrap();
    let reset_gate = pause();
    cx.update_window(handle, |_, window, cx| {
        window.double_click(Column::Refs.handle().0, cx);
        assert_eq!(window.find("graph-column-refs").bounds().size.width, px(112.));
    })
    .unwrap();
    cx.run_until_parked();
    assert_eq!(stored(), None, "reset frame rendered while drag save was pending");
    drag_gate.try_send(()).unwrap();
    cx.run_until_parked();
    assert_eq!(stored(), Some(Some(146.)));
    reset_gate.try_send(()).unwrap();
    cx.run_until_parked();
    assert_eq!(stored(), Some(None), "the last interaction owns the persisted width");
}

#[gpui_kit::test]
fn graph_column_overflow_keeps_the_commit_column_reachable(cx: &mut TestAppContext) {
    let (handle, desk, _, _) = checkout_demo(cx);
    cx.update_window(handle, |_, window, cx| {
        window.click("tickets-row-ABC-135", cx);
        drag_column(window, cx, Column::Lanes, 240.);
        drag_column(window, cx, Column::Refs, 250.);
        let viewport = window.find("graph-horizontal-scroll").bounds();
        let track = window.find("graph-horizontal-track").bounds();
        assert_eq!(viewport.bottom(), track.top());
        assert_eq!(track.size.height, Scrollbar::width());
        assert_eq!(window.find("graph-scroll").bounds().bottom(), track.top());
        assert_eq!(window.find("graph-column-description").bounds().size.width, px(148.));
        let heading = "graph-column-commit";
        assert!(window.find(heading).bounds().right() > viewport.right());
        window.scroll("graph-horizontal-scroll", gpui_kit::ScrollDelta::Pixels(point(px(-800.), px(0.))), cx);
        let header = window.find(heading).bounds();
        assert!(header.right() <= viewport.right());
        let cell = window.within(commit_ids(desk.read(cx))[0].clone()).find("graph-commit-cell").bounds();
        assert_eq!(cell.left(), header.left());
    })
    .unwrap();
}

#[gpui_kit::test]
fn vertical_scroll_does_not_scroll_graph_horizontally(cx: &mut TestAppContext) {
    let (handle, desk, _, _) = checkout_demo(cx);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        drag_column(window, cx, Column::Lanes, 240.);
        drag_column(window, cx, Column::Refs, 250.);
        assert_eq!(desk.read(cx).graph.horizontal_scroll.offset().x, px(0.));

        // Pure vertical mouse wheel and vertical-dominant trackpad swipes must never drift horizontally.
        window.scroll("graph-horizontal-scroll", gpui_kit::ScrollDelta::Lines(point(0., -3.)), cx);
        assert_eq!(desk.read(cx).graph.horizontal_scroll.offset().x, px(0.), "vertical mouse wheel must not scroll graph horizontally");
        window.scroll("graph-horizontal-scroll", gpui_kit::ScrollDelta::Pixels(point(px(-6.), px(-40.))), cx);
        assert_eq!(desk.read(cx).graph.horizontal_scroll.offset().x, px(0.), "vertical-dominant trackpad swipe must not scroll graph horizontally");

        // Explicit horizontal scrolling still reaches overflowed columns, and subsequent vertical scroll holds that x offset.
        window.scroll("graph-horizontal-scroll", gpui_kit::ScrollDelta::Pixels(point(px(-200.), px(0.))), cx);
        let scrolled_x = desk.read(cx).graph.horizontal_scroll.offset().x;
        assert!(scrolled_x < px(0.), "horizontal scroll must still move overflowed columns: {scrolled_x:?}");
        window.scroll("graph-horizontal-scroll", gpui_kit::ScrollDelta::Lines(point(0., 3.)), cx);
        assert_eq!(desk.read(cx).graph.horizontal_scroll.offset().x, scrolled_x, "vertical wheel must preserve current horizontal offset");
        window.scroll("graph-horizontal-scroll", gpui_kit::ScrollDelta::Pixels(point(px(5.), px(40.))), cx);
        assert_eq!(desk.read(cx).graph.horizontal_scroll.offset().x, scrolled_x, "vertical-dominant swipe must preserve current horizontal offset");
    })
    .unwrap();
}

#[gpui_kit::test]
fn checked_out_head_row_has_head_accent_without_selection(cx: &mut TestAppContext) {
    let (handle, desk, _, _) = checkout_demo(cx);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let (head_sha, other_sha) = {
            let rows = &desk.read(cx).graph.history.as_ref().unwrap().rows;
            (rows.iter().find(|r| r.refs.head).unwrap().commit.sha.clone(), rows.iter().find(|r| !r.refs.head).unwrap().commit.sha.clone())
        };
        let head_id = SharedString::from(format!("graph-commit-{head_sha}"));
        let other_id = SharedString::from(format!("graph-commit-{other_sha}"));
        // Select another commit so HEAD is unselected yet still visibly highlighted.
        window.click(other_id.clone(), cx);
        assert!(window.within(head_id.clone()).try_find("graph-head-accent").is_some(), "checked-out HEAD row must render its subtle head accent");
        assert!(window.within(other_id).try_find("graph-head-accent").is_none(), "non-HEAD row must not render head accent");
        let row = window.within(head_id);
        let band = row.find("graph-lane-band").bounds();
        let accent = row.find("graph-ref-accent").bounds();
        let chip = row.find("graph-ref-main").bounds();
        assert_eq!(band.right(), accent.left(), "Graph lane band must meet the ref accent bar with zero gap");
        assert_eq!(accent.size.width, px(1.5), "the accent should occupy three physical pixels at 2×");
        assert_eq!(chip.left() - accent.right(), px(3.5), "the branch chip should have a small gap after the accent");
    })
    .unwrap();
}

#[gpui_kit::test]
fn graph_column_widths_reopen_from_demo_state_and_ignore_corrupt_json(cx: &mut TestAppContext) {
    let (config, backend) = crate::demo::build().unwrap();
    let state = backend.state_dir.join("graph-columns.json");
    let mut open = |expected, dx| {
        let (window, desk) = super::super::cache_tests::open_with(cx, config.clone(), (backend.reconnect)(&config), std::time::Duration::ZERO);
        crate::tests::wait_for_first_snapshot(cx, &desk);
        cx.run_until_parked();
        cx.update_window(window, |_, window, cx| {
            window.click("tickets-row-ABC-135", cx);
            let width = |window: &Window| window.find("graph-column-refs").bounds().size.width;
            assert_eq!(width(window), px(expected));
            if let Some(dx) = dx {
                drag_column(window, cx, Column::Refs, dx);
                assert_eq!(width(window), px(expected + dx));
                // GPUI hasn't yielded to its background executor yet.
                assert!(!state.exists(), "committing widths must not write inside the input callback");
            }
        })
        .unwrap();
        cx.run_until_parked();
    };
    assert!(!state.exists());
    open(112., Some(34.));
    assert!(state.is_file());
    open(146., None);
    std::fs::write(&state, b"{").unwrap();
    open(112., None);
}

const CMD_CLICK: Modifiers = Modifiers { control: false, alt: false, shift: false, platform: true, function: false };
const SHIFT_CLICK: Modifiers = Modifiers { shift: true, platform: false, ..CMD_CLICK };

fn commit_ids(desk: &HjDesk) -> [String; 3] {
    std::array::from_fn(|ix| format!("graph-commit-{}", desk.graph.history.as_ref().unwrap().rows[ix].commit.sha))
}

#[gpui_kit::test]
fn detail_visibility_follows_a_plain_click_on_the_same_commit(cx: &mut TestAppContext) {
    let (handle, desk, _, _) = checkout_demo(cx);
    cx.update_window(handle, |_, window, cx| {
        let [first, _, _] = commit_ids(desk.read(cx));
        window.within(first.clone()).click("graph-subject", cx);
        assert_eq!(window.find(first.clone()).selected(), Some(true));
        assert!(window.find("detail-pane").visible());
        window.within(first.clone()).double_click("graph-subject", cx);
        assert_eq!(window.find(first.clone()).selected(), Some(true), "a double click does not toggle Detail off");
        window.within(first.clone()).click("graph-subject", cx);
        assert_eq!(window.find(first).selected(), Some(false));
        assert!(window.try_find("detail-pane").is_none());
    })
    .unwrap();
}

#[gpui_kit::test]
fn detail_close_clears_graph_range_and_command_selection(cx: &mut TestAppContext) {
    let (handle, desk, _, _) = checkout_demo(cx);
    cx.update_window(handle, |_, window, cx| {
        let [first, middle, last] = commit_ids(desk.read(cx));
        for modifiers in [SHIFT_CLICK, CMD_CLICK] {
            window.within(first.clone()).click("graph-subject", cx);
            window.within(last.clone()).click_with_modifiers("graph-subject", modifiers, cx);
            assert_eq!(window.find("detail-title").label(), Some(if modifiers.shift { "3 commits selected" } else { "2 commits selected" }));
            window.click("detail-close", cx);
            assert!(window.try_find("detail-pane").is_none());
            assert!(window.try_find("graph-selected-count").is_none());
            for id in [&first, &middle, &last] {
                assert_eq!(window.find(id.clone()).selected(), Some(false));
            }
            assert!(desk.read(cx).graph.history.as_ref().unwrap().selection.is_none());
        }
    })
    .unwrap();
}

#[gpui_kit::test]
fn a_selected_work_item_draft_still_opens_changes(cx: &mut TestAppContext) {
    let (handle, _, _, _) = checkout_demo(cx);
    cx.update_window(handle, |_, window, cx| {
        let work = format!("work-item-shop-{MAIL}");
        window.click(work.clone(), cx);
        window.click(format!("graph-draft-{MAIL}"), cx);
        assert!(window.find("changes-pane").visible());
        assert!(window.find("detail-pane").visible());
        assert_eq!(window.find(work.clone()).selected(), Some(true));
        window.click("detail-close", cx);
        assert!(window.find("changes-pane").visible(), "closing Detail does not close the separate Changes view");
        assert_eq!(window.find(work).selected(), Some(false));
    })
    .unwrap();
}

#[gpui_kit::test]
fn cmd_click_adds_a_commit_to_the_selection(cx: &mut TestAppContext) {
    let (handle, desk, _, _) = checkout_demo(cx);
    cx.update_window(handle, |_, window, cx| {
        let [first, middle, last] = commit_ids(desk.read(cx));
        window.within(first.clone()).click("graph-subject", cx);
        window.within(last.clone()).click_with_modifiers("graph-subject", CMD_CLICK, cx);
        assert_eq!(window.find(first.clone()).selected(), Some(true));
        assert_eq!(window.find(middle).selected(), Some(false));
        assert_eq!(window.find(last.clone()).selected(), Some(true));
        assert_eq!(window.find("graph-selected-count").label(), Some("2 selected"));
        assert_eq!(window.find("detail-title").label(), Some("2 commits selected"));
        for id in [&first, &last] {
            let row = window.find(id.clone()).bounds();
            let accent = window.within(id.clone()).find("graph-selected-accent").bounds();
            assert_eq!(accent.origin, row.origin);
            assert_eq!(accent.size, gpui_kit::size(px(2.), row.size.height));
        }
        window.within(last.clone()).click_with_modifiers("graph-subject", CMD_CLICK, cx);
        assert_eq!(window.find(first).selected(), Some(true));
        assert_eq!(window.find(last).selected(), Some(false));
        assert!(window.try_find("graph-selected-count").is_none());
    })
    .unwrap();
}

#[gpui_kit::test]
fn shift_click_selects_a_range(cx: &mut TestAppContext) {
    let (handle, desk, _, _) = checkout_demo(cx);
    cx.update_window(handle, |_, window, cx| {
        let [first, middle, last] = commit_ids(desk.read(cx));
        window.within(last.clone()).click("graph-subject", cx);
        window.within(first.clone()).click_with_modifiers("graph-subject", SHIFT_CLICK, cx);
        for id in [&first, &middle, &last] {
            assert_eq!(window.find(id.clone()).selected(), Some(true));
        }
        let detail = window.within("detail-selected-commits");
        let oldest = detail.find(last.replacen("graph-commit-", "detail-selected-commit-", 1));
        let newest = detail.find(first.replacen("graph-commit-", "detail-selected-commit-", 1));
        assert!(oldest.bounds().top() < newest.bounds().top());
        window.press("escape", cx);
        assert!(window.try_find("graph-selected-count").is_none());
        assert_eq!(window.find(last).selected(), Some(true));
    })
    .unwrap();
}

#[gpui_kit::test]
fn a_plain_click_resets_the_selection(cx: &mut TestAppContext) {
    let (handle, desk, _, _) = checkout_demo(cx);
    cx.update_window(handle, |_, window, cx| {
        let [first, middle, last] = commit_ids(desk.read(cx));
        window.within(first.clone()).click("graph-subject", cx);
        window.within(last.clone()).click_with_modifiers("graph-subject", SHIFT_CLICK, cx);
        window.within(middle.clone()).click("graph-subject", cx);
        assert!(window.try_find("graph-selected-count").is_none());
        assert_eq!(window.find(first).selected(), Some(false));
        assert_eq!(window.find(middle.clone()).selected(), Some(true));
        assert_eq!(window.find(last).selected(), Some(false));
        window.within(middle).right_click("graph-subject", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.within("popup-menu").find_by_label("Cherry-pick onto main");
    })
    .unwrap();
}

#[gpui_kit::test]
fn repeated_detail_frames_reuse_the_target_for_ten_thousand_selected_commits(cx: &mut TestAppContext) {
    const COUNT: usize = 10_000;
    let (handle, desk, _, _) = checkout_demo(cx);
    let sha = |ix| format!("{ix:040x}");
    desk.update(cx, |desk, cx| {
        let history = desk.graph.history.as_mut().unwrap();
        let commit = history.rows[0].commit.clone();
        let lanes = history.rows[0].lanes.clone();
        history.rows = (0..COUNT).map(|ix| Entry::new(Commit { sha: sha(ix), ..commit.clone() }, lanes.clone())).collect();
        // The synthetic history has none of the real Worktree HEADs.
        history.drafts = DraftRows::default();
        history.more = false;
        cx.notify();
    });
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.within(format!("graph-commit-{}", sha(0))).click("graph-subject", cx);
        desk.read(cx).graph.scroll.scroll_to_item(COUNT - 1, ScrollStrategy::Nearest);
        window.render_frame(cx);
        window.within(format!("graph-commit-{}", sha(COUNT - 1))).click_with_modifiers("graph-subject", SHIFT_CLICK, cx);
        let Some(Target::Commits { shas: target, .. }) = desk.read(cx).graph_commit_target() else { panic!("no multi-commit action") };
        assert_eq!(target.len(), COUNT);
        assert_eq!(target.first(), Some(&sha(0)));
        assert_eq!(target.last(), Some(&sha(COUNT - 1)));
        for _ in 0..4 {
            window.render_frame(cx);
            assert_eq!(window.find("detail-title").label(), Some("10000 commits selected"));
            let Some(Target::Commits { shas, .. }) = desk.read(cx).graph_commit_target() else { panic!("Graph selection was lost") };
            assert!(Arc::ptr_eq(&target, &shas));
        }
        assert_eq!(desk.read(cx).graph.materialized_commit_shas, COUNT, "only the selection change materializes SHAs");
        // Detaching at the same SHA invalidates the cached availability, even if no ref tip moved.
        desk.update(cx, |desk, cx| {
            let mut snapshot = (*desk.snapshot).clone();
            let main = snapshot.envs.iter_mut().find(|repo| repo.id == "shop").unwrap().worktrees.iter_mut().find(|tree| tree.is_main).unwrap();
            main.branch = None;
            desk.apply_snapshot(snapshot, window, cx);
        });
        assert!(desk.read(cx).graph_commit_action().is_none());
    })
    .unwrap();
}

#[gpui_kit::test]
fn a_selection_including_head_cannot_cherry_pick_from_detail_or_palette(cx: &mut TestAppContext) {
    let (handle, desk, _, _) = checkout_demo(cx);
    cx.update_window(handle, |_, window, cx| {
        let history = desk.read(cx).graph.history.as_ref().unwrap();
        let id = |head| format!("graph-commit-{}", history.rows.iter().find(|entry| entry.refs.head == head).unwrap().commit.sha);
        let (head, other) = (id(true), id(false));
        window.within(other).click("graph-subject", cx);
        window.within(head).click_with_modifiers("graph-subject", CMD_CLICK, cx);
        assert_eq!(window.find("detail-cherry-pick-commits").disabled(), Some(true));
        window.press("cmd-k", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let item = window.within("desk-palette").find_by_label("Cherry-pick 2 commits onto main… (the selection includes HEAD)");
        assert_eq!(item.disabled(), Some(true));
    })
    .unwrap();
}

fn cherry_pick_fixture(cx: &mut TestAppContext, conflict: bool) {
    use hj_desk_core::run::Runner as _;

    let (handle, desk, runner, repo) = checkout_demo(cx);
    let run = |args: &[&str]| runner.run(&git::git(&repo).args(args.iter().copied())).unwrap().ok().unwrap();
    let file = "cherry-pick-fixture.txt";
    let commit = |contents, title| {
        std::fs::write(repo.join(file), contents).unwrap();
        run(&["add", "--", file]);
        run(&["commit", "-m", title]);
        run(&["rev-parse", "HEAD"]).trim().to_owned()
    };
    commit("base\n", "Create cherry-pick fixture base");
    run(&["switch", "-c", "cherry-pick-fixture"]);
    let old = commit("first change\n", "First cherry-pick fixture change");
    let new = commit("second change\n", "Second cherry-pick fixture change");
    run(&["switch", "main"]);
    let head = if conflict { commit("incompatible change\n", "Conflicting cherry-pick fixture change") } else { run(&["rev-parse", "HEAD"]).trim().into() };
    cx.update_window(handle, |_, window, cx| desk.update(cx, |desk, cx| desk.refresh(super::super::RefreshKind::Keep, window, cx))).unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let old_row = format!("graph-commit-{old}");
        let new_row = format!("graph-commit-{new}");
        // Click oldest first; the graph displays newest first.
        window.within(old_row).click("graph-subject", cx);
        window.within(new_row.clone()).click_with_modifiers("graph-subject", CMD_CLICK, cx);
        window.within(new_row).right_click("graph-subject", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let mut popup = window.within("popup-menu");
        let item = popup.find_by_label("Cherry-pick 2 commits onto main…");
        popup.click(item.path().last().unwrap().clone(), cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let confirm = window.find_by_label("Cherry-pick");
        window.click(confirm.path().last().unwrap().clone(), cx);
        if conflict {
            // Assert while the action is registered, before advancing the executor.
            let Target::Commits { shas: running, .. } = desk.read(cx).graph_commit_target().unwrap() else { unreachable!() };
            assert_eq!(window.find("detail-cherry-pick-commits").disabled(), Some(true));
            window.within(format!("graph-commit-{new}")).click("graph-subject", cx);
            window.within(format!("graph-commit-{old}")).click_with_modifiers("graph-subject", CMD_CLICK, cx);
            let Target::Commits { shas: reselected, .. } = desk.read(cx).graph_commit_target().unwrap() else { unreachable!() };
            assert!(!Arc::ptr_eq(&running, &reselected));
            assert_eq!(running, reselected);
            assert_eq!(window.find("detail-cherry-pick-commits").disabled(), Some(true));
        }
    })
    .unwrap();
    cx.run_until_parked();

    let picked: Vec<_> = runner.commands().into_iter().filter(|cmd| cmd.program == "git" && cmd.args.get(2).is_some_and(|arg| arg == "cherry-pick")).collect();
    assert_eq!(picked, [git::git(&repo).args(["cherry-pick", "--", &old, &new])]);
    if conflict {
        assert_eq!(run(&["rev-parse", "HEAD"]).trim(), head);
        assert_eq!(run(&["rev-parse", "CHERRY_PICK_HEAD"]).trim(), old);
        assert!(run(&["status", "--short", "--", file]).starts_with("UU "));
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            window.within("desk-status").find("menu-action-failed");
            assert_ne!(window.find("detail-cherry-pick-commits").disabled(), Some(true));
        })
        .unwrap();
    } else {
        assert_eq!(run(&["log", "-2", "--format=%s"]).lines().collect::<Vec<_>>(), ["Second cherry-pick fixture change", "First cherry-pick fixture change"]);
        assert_eq!(std::fs::read_to_string(repo.join(file)).unwrap(), "second change\n");
    }
}

#[gpui_kit::test]
fn cherry_picking_two_commits_runs_one_command_oldest_first(cx: &mut TestAppContext) {
    cherry_pick_fixture(cx, false);
}

#[gpui_kit::test]
fn cherry_picking_two_commits_stops_at_the_first_conflict(cx: &mut TestAppContext) {
    cherry_pick_fixture(cx, true);
}

fn assert_checkouts(runner: &crate::demo::DemoRunner, repo: &std::path::Path, args: Option<&[&str]>) {
    let checkouts: Vec<_> = runner.commands().into_iter().filter(|cmd| cmd.program == "git" && cmd.args.get(2).is_some_and(|arg| arg == "checkout")).collect();
    let expected: Vec<_> = args.into_iter().map(|args| git::git(repo).args(args.iter().copied())).collect();
    assert_eq!(checkouts, expected);
}

#[gpui_kit::test]
fn double_clicking_a_local_branch_chip_checks_it_out(cx: &mut TestAppContext) {
    let (handle, desk, runner, repo) = checkout_demo(cx);
    cx.update_window(handle, |_, window, cx| window.double_click(format!("graph-ref-{PAGING}"), cx)).unwrap();
    cx.run_until_parked();
    assert_checkouts(&runner, &repo, Some(&["checkout", PAGING]));
    cx.read(|cx| assert_eq!(desk.read(cx).snapshot.repo_env("shop").unwrap().head(), Some(PAGING)));
}

#[gpui_kit::test]
fn double_clicking_a_remote_chip_creates_the_local_branch(cx: &mut TestAppContext) {
    use hj_desk_core::run::Runner as _;

    const BRANCH: &str = "feature/ABC-1-checkout";
    let (handle, desk, runner, repo) = checkout_demo(cx);
    let run = |args: &[&str]| runner.run(&git::git(&repo).args(args.iter().copied())).unwrap().ok().unwrap();
    // Give the remote its own tip so no local branch can take its chip slot.
    let sha = run(&["commit-tree", "HEAD^{tree}", "-p", "HEAD", "-m", "Remote checkout fixture"]);
    let remote = format!("origin/{BRANCH}");
    run(&["update-ref", &format!("refs/remotes/{remote}"), sha.trim()]);
    cx.update_window(handle, |_, window, cx| desk.update(cx, |desk, cx| desk.refresh(super::super::RefreshKind::Keep, window, cx))).unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.double_click(format!("graph-ref-{remote}"), cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert_checkouts(&runner, &repo, Some(&["checkout", "-b", BRANCH, "--track", &format!("refs/remotes/{remote}")]));
    let branches = git::branches(runner.as_ref(), &repo).unwrap();
    let head = branches.iter().find(|b| b.is_head).unwrap();
    assert_eq!(head.name, BRANCH);
    assert_eq!(head.upstream.as_deref(), Some(remote.as_str()));
}

#[gpui_kit::test]
fn double_clicking_a_branch_held_by_a_worktree_selects_its_work_item(cx: &mut TestAppContext) {
    let (handle, desk, runner, repo) = checkout_demo(cx);
    cx.update_window(handle, |_, window, cx| {
        window.double_click(format!("graph-ref-{MAIL}"), cx);
        assert_eq!(window.find(format!("work-item-shop-{MAIL}")).selected(), Some(true));
    })
    .unwrap();
    cx.run_until_parked();
    assert_checkouts(&runner, &repo, None);
    cx.read(|cx| assert!(!matches!(desk.read(cx).menus.message, Some(super::super::menus::Status::Failed(_)))));
}

#[gpui_kit::test]
fn a_single_click_on_a_chip_only_selects(cx: &mut TestAppContext) {
    let (handle, _, runner, repo) = checkout_demo(cx);
    cx.update_window(handle, |_, window, cx| {
        window.click(format!("graph-ref-{PAGING}"), cx);
        assert_eq!(window.find(format!("work-item-shop-{PAGING}")).selected(), Some(true));
    })
    .unwrap();
    cx.run_until_parked();
    assert_checkouts(&runner, &repo, None);
}

#[gpui_kit::test]
fn double_clicking_a_branch_row_in_refs_checks_it_out(cx: &mut TestAppContext) {
    let (handle, desk, runner, repo) = checkout_demo(cx);
    cx.update_window(handle, |_, window, cx| {
        window.click("graph-show-refs", cx);
        let mut refs = window.within("graph-refs-list");
        let branch = refs.find_by_label("dev").path().last().unwrap().clone();
        refs.double_click(branch, cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert_checkouts(&runner, &repo, Some(&["checkout", "dev"]));
    cx.read(|cx| assert_eq!(desk.read(cx).snapshot.repo_env("shop").unwrap().head(), Some("dev")));
}

#[gpui_kit::test]
fn graph_refs_group_remotes_with_bare_labels_but_checkout_the_exact_ref(cx: &mut TestAppContext) {
    use gpui_kit::base::test_support::texts;
    use hj_desk_core::run::Runner as _;

    const BRANCH: &str = "feature/shared-name";
    let (handle, desk, runner, repo) = checkout_demo(cx);
    let run = |args: &[&str]| runner.run(&git::git(&repo).args(args.iter().copied())).unwrap().ok().unwrap();
    let origin_url = run(&["remote", "get-url", "origin"]);
    run(&["remote", "add", "upstream", origin_url.trim()]);
    let origin = run(&["commit-tree", "HEAD^{tree}", "-p", "HEAD", "-m", "Origin checkout fixture"]);
    let upstream = run(&["commit-tree", "HEAD^{tree}", "-p", "HEAD", "-m", "Upstream checkout fixture"]);
    let origin_name = format!("origin/{BRANCH}");
    let upstream_name = format!("upstream/{BRANCH}");
    let origin_ref = format!("refs/remotes/{origin_name}");
    let upstream_ref = format!("refs/remotes/{upstream_name}");
    run(&["update-ref", &origin_ref, origin.trim()]);
    run(&["update-ref", &upstream_ref, upstream.trim()]);
    let origin_count = git::branches(runner.as_ref(), &repo).unwrap().iter().filter(|branch| branch.name.starts_with("origin/")).count();
    cx.update_window(handle, |_, window, cx| desk.update(cx, |desk, cx| desk.refresh(super::super::RefreshKind::Keep, window, cx))).unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.click("graph-show-refs", cx);
        let drawn = texts(window);
        let mut refs = window.within("graph-refs-list");
        let origin_group = refs.find_by_label(&format!("ORIGIN {origin_count}"));
        let upstream_group = refs.find_by_label("UPSTREAM 1");
        let origin_row = refs.find_by_label(&origin_name);
        let upstream_row = refs.find_by_label(&upstream_name);
        assert!(origin_group.bounds().top() < origin_row.bounds().top());
        assert!(origin_row.bounds().top() < upstream_group.bounds().top());
        assert!(upstream_group.bounds().top() < upstream_row.bounds().top());
        for row in [&origin_row, &upstream_row] {
            let labels: Vec<_> = drawn.iter().filter(|text| text.path().starts_with(row.path())).map(|text| text.text()).collect();
            assert_eq!(labels, [BRANCH]);
        }
        refs.double_click(upstream_row.path().last().unwrap().clone(), cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert_checkouts(&runner, &repo, Some(&["checkout", "-b", BRANCH, "--track", &upstream_ref]));
    assert_eq!(run(&["rev-parse", "HEAD"]).trim(), upstream.trim());
}

#[gpui_kit::test]
fn graph_draws_a_draft_row_above_the_worktree_head(cx: &mut TestAppContext) {
    let (handle, desk, _, _) = checkout_demo(cx);
    cx.update_window(handle, |_, window, cx| {
        let sha = &desk.read(cx).snapshot.item("shop", MAIL).unwrap().worktree.as_ref().unwrap().sha;
        let head = window.find(format!("graph-commit-{sha}")).bounds();
        let draft = window.find(format!("graph-draft-{MAIL}")).bounds();
        assert_eq!(draft.bottom(), head.top());
    })
    .unwrap();
}

#[gpui_kit::test]
fn a_new_draft_row_keeps_the_first_visible_commit_in_place(cx: &mut TestAppContext) {
    let (handle, desk, _, _) = checkout_demo(cx);
    cx.update_window(handle, |_, window, cx| {
        let (path, head, stat) = {
            let snapshot = &desk.read(cx).snapshot;
            let tree = snapshot.item("shop", MAIL).unwrap().worktree.as_ref().unwrap();
            let head = format!("graph-commit-{}", tree.sha);
            (tree.path.clone(), head, snapshot.draft("shop", &tree.path).unwrap().clone())
        };
        let set = |desk: &mut HjDesk, stat, cx: &mut Context<HjDesk>| {
            Snapshot::replace_draft(&mut desk.snapshot, "shop", &path, stat);
            desk.sync_graph(cx);
            cx.notify();
        };
        desk.update(cx, |desk, cx| {
            // The default demo fits its entire history in one screen.
            // Keep existing real commit/HEAD positions, but make this list scrollable.
            let history = desk.graph.history.as_mut().unwrap();
            let entry = &history.rows[0];
            let commit = entry.commit.clone();
            let lanes = entry.lanes.clone();
            history.rows.extend((1..128).map(|ix| Entry::new(Commit { sha: format!("{ix:040x}"), ..commit.clone() }, lanes.clone())));
            set(desk, DraftStat { files: 0, ..stat.clone() }, cx);
        });
        window.render_frame(cx);
        assert!(window.try_find(format!("graph-draft-{MAIL}")).is_none());
        // Start at the commit that the newly inserted Draft will precede.
        desk.update(cx, |desk, _| {
            let history = desk.graph.history.as_ref().unwrap();
            let index = history.rows.iter().position(|entry| head == format!("graph-commit-{}", entry.commit.sha)).unwrap();
            desk.graph.scroll.0.borrow().base_handle.set_offset(point(px(0.), -px(index as f32 * ROW)));
        });
        window.render_frame(cx);
        let prior = window.find(head.clone()).bounds().top();
        desk.update(cx, |desk, cx| set(desk, stat, cx));
        window.render_frame(cx);
        assert_eq!(window.find(head).bounds().top(), prior);
    })
    .unwrap();
}

#[gpui_kit::test]
fn dragging_a_commit_onto_another_opens_compare_with_no_menu(cx: &mut TestAppContext) {
    let (handle, desk, _, _) = checkout_demo(cx);
    let (older, newer) = cx.read(|cx| {
        let history = desk.read(cx).graph.history.as_ref().unwrap();
        let first = &history.rows[0].commit;
        (first.parents[0].clone(), first.sha.clone())
    });
    cx.update_window(handle, |_, window, cx| {
        window.drag_to(format!("graph-commit-{older}"), format!("graph-commit-{newer}"), cx);
        assert!(window.try_find("popup-menu").is_none());
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("diff-scope-label").label(), Some(format!("{} → {}", short(&older), short(&newer)).as_str()));
    })
    .unwrap();
}

#[gpui_kit::test]
fn filtered_drag_preview_and_drop_agree_across_a_hidden_parent(cx: &mut TestAppContext) {
    use gpui_kit::InputEvent as _;
    use hj_desk_core::run::Runner as _;

    let (handle, desk, runner, repo) = checkout_demo(cx);
    let git = |args: &[&str]| runner.run(&git::git(&repo).args(args.iter().copied())).unwrap().ok().unwrap().trim().to_owned();
    let alice = "alice-graph@example.test";
    let commit = |title, author| {
        git(&["-c", "commit.gpgsign=false", "commit", "--allow-empty", "-qm", title, "--author", author]);
        git(&["rev-parse", "HEAD"])
    };
    let ancestor = commit("Visible ancestor", "Alice <alice-graph@example.test>");
    let hidden = commit("Hidden parent", "Bob <bob-graph@example.test>");
    let descendant = commit("Visible descendant", "Alice <alice-graph@example.test>");
    cx.update_window(handle, |_, window, cx| {
        desk.update(cx, |desk, cx| {
            desk.change_graph_authors("shop", Some((alice, true)), cx);
            desk.refresh(super::super::RefreshKind::Keep, window, cx);
        });
    })
    .unwrap();
    cx.run_until_parked();
    cx.read(|cx| {
        let rows = &desk.read(cx).graph.history.as_ref().unwrap().rows;
        assert_eq!(rows.iter().map(|row| row.commit.sha.as_str()).collect::<Vec<_>>(), [&descendant, &ancestor]);
        assert_eq!(rows[0].commit.parents, [hidden]);
    });
    let move_at = |position, window: &mut Window, cx: &mut App| {
        window.dispatch_event(MouseMoveEvent { position, pressed_button: Some(MouseButton::Left), modifiers: Modifiers::default() }.to_platform_input(), cx);
        window.render_frame(cx);
    };
    let onto = cx
        .update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            let row = |sha| format!("graph-commit-{sha}");
            let from = window.find(row(&ancestor)).bounds().center();
            let onto = window.find(row(&descendant)).bounds().center();
            window.hover(row(&ancestor), cx);
            window.dispatch_event(
                MouseDownEvent { button: MouseButton::Left, position: from, modifiers: Modifiers::default(), click_count: 1, first_mouse: false }
                    .to_platform_input(),
                cx,
            );
            move_at(point(from.x + px(10.), from.y), window, cx);
            move_at(onto, window, cx);
            onto
        })
        .unwrap();
    cx.run_until_parked();
    let label = format!("{} → {}", short(&ancestor), short(&descendant));
    cx.update_window(handle, |_, window, cx| {
        for dx in 0..5 {
            move_at(point(onto.x + px(dx as f32), onto.y), window, cx);
        }
        let preview = compare_preview(&desk.downgrade(), cx).unwrap();
        assert_eq!(preview.read(cx).label(), format!("Compare {label}"));
        window.dispatch_event(
            MouseUpEvent { button: MouseButton::Left, position: onto, modifiers: Modifiers::default(), click_count: 1 }.to_platform_input(),
            cx,
        );
        assert!(window.try_find("popup-menu").is_none());
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("diff-scope-label").label(), Some(label.as_str()));
    })
    .unwrap();
    assert_eq!(runner.commands().iter().filter(|cmd| cmd.args.iter().any(|arg| arg == "--is-ancestor")).count(), 1, "reuse the hover's exact result on drop");
}

#[gpui_kit::test]
fn dirty_detached_worktree_draft_follows_its_unreferenced_tip(cx: &mut TestAppContext) {
    use hj_desk_core::run::Runner as _;

    let (handle, desk, runner, repo) = checkout_demo(cx);
    let state = cx.read(|cx| desk.read(cx).session.as_ref().unwrap().backend.state_dir.clone());
    let detached = state.join("graph-detached");
    let review = state.join("review/graph-hidden");
    let git = |dir: &std::path::Path, args: &[&str]| runner.run(&git::git(dir).args(args.iter().copied())).unwrap().ok().unwrap().trim().to_owned();
    git(&repo, &["worktree", "add", "--detach", detached.to_str().unwrap(), "HEAD"]);
    git(&repo, &["worktree", "add", "--detach", review.to_str().unwrap(), "HEAD"]);
    let commit = |dir, message| {
        git(dir, &["-c", "commit.gpgsign=false", "commit", "--allow-empty", "-qm", message]);
        git(dir, &["rev-parse", "HEAD"])
    };
    let review_tip = commit(&review, "Hidden review Worktree");
    let refresh = |cx: &mut TestAppContext| {
        cx.update_window(handle, |_, window, cx| desk.update(cx, |desk, cx| desk.refresh(super::super::RefreshKind::Keep, window, cx))).unwrap();
        cx.run_until_parked();
    };
    let walks = || graph_walk_commands(&runner, &repo).len();
    let initial = walks();
    std::fs::write(detached.join("draft.txt"), "draft\n").unwrap();
    refresh(cx);
    assert_eq!(walks(), initial, "a dirty Worktree at an existing root must not reopen the walk");
    std::fs::remove_file(detached.join("draft.txt")).unwrap();
    for (ix, title) in ["Unreferenced detached tip", "Moved detached tip"].into_iter().enumerate() {
        let before = walks();
        let tip = commit(&detached, title);
        refresh(cx);
        if ix == 0 {
            let clean_walks = walks();
            std::fs::write(detached.join("draft.txt"), "draft\n").unwrap();
            refresh(cx);
            assert_eq!(walks(), clean_walks, "an orphan tip participates even while clean; becoming dirty does not reopen the walk");
        }
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            let head = window.find(format!("graph-commit-{tip}")).bounds();
            let draft = window.find(format!("graph-draft-{tip}")).bounds();
            assert_eq!(draft.bottom(), head.top());
            assert!(window.try_find(format!("graph-commit-{review_tip}")).is_none());
        })
        .unwrap();
        assert_eq!(walks(), before + 1);
        refresh(cx);
        assert_eq!(walks(), before + 1, "unchanged detached tips reuse the walk");
    }
}

#[gpui_kit::test]
fn diff_file_action_opens_the_whole_draft_file_without_toggling_it_off(cx: &mut TestAppContext) {
    let (handle, desk, _, _) = checkout_demo(cx);
    let invoke = |cx: &mut TestAppContext| {
        cx.update_window(handle, |_, window, cx| {
            desk.update(cx, |desk, cx| {
                let dir = desk.snapshot.item("shop", MAIL).unwrap().worktree_path().unwrap().clone();
                let target = Target::File { dir, path: "README.md".into(), staged: None, unstaged: Some(git::Change::Modified) };
                desk.invoke(target, "diff.file", window, cx);
            });
        })
        .unwrap();
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find("diff-mode-file-README.md").checked(), Some(true));
        })
        .unwrap();
    };
    invoke(cx);
    invoke(cx);
}

#[gpui_kit::test]
fn two_commit_compare_can_swap_but_draft_cannot(cx: &mut TestAppContext) {
    let (handle, desk, _, _) = checkout_demo(cx);
    let (from, to) = cx
        .update_window(handle, |_, window, cx| {
            let [first, _, last] = commit_ids(desk.read(cx));
            window.within(first.clone()).click("graph-subject", cx);
            window.within(last.clone()).click_with_modifiers("graph-subject", CMD_CLICK, cx);
            assert_eq!(window.find("graph-selected-count").label(), Some("2 selected"));
            window.press("cmd-d", cx);
            (first, last)
        })
        .unwrap();
    cx.run_until_parked();
    let selected = cx.read(|cx| desk.read(cx).visible_review_scope().unwrap().label.clone());
    let (left, right) = selected.split_once(" → ").unwrap();
    assert!([from, to].iter().all(|id| id["graph-commit-".len()..].starts_with(left) || id["graph-commit-".len()..].starts_with(right)));
    cx.update_window(handle, |_, window, cx| window.press("s", cx)).unwrap();
    cx.run_until_parked();
    cx.read(|cx| assert_eq!(desk.read(cx).visible_review_scope().unwrap().label, format!("{right} → {left}")));
    cx.update_window(handle, |_, window, cx| {
        desk.update(cx, |desk, cx| {
            let tree = desk.snapshot.item("shop", MAIL).unwrap().worktree.clone().unwrap();
            desk.compare_with_draft("shop", &tree.sha, &tree.path, window, cx);
        })
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("diff-swap").disabled(), Some(true));
        let before = desk.read(cx).visible_review_scope().unwrap().label.clone();
        window.press("s", cx);
        assert_eq!(desk.read(cx).visible_review_scope().unwrap().label, before);
    })
    .unwrap();
}

#[gpui_kit::test]
fn dragging_a_commit_onto_a_local_branch_chip_still_offers_cherry_pick(cx: &mut TestAppContext) {
    let (handle, desk, _, _) = checkout_demo(cx);
    cx.update_window(handle, |_, window, cx| {
        let [_, _, from] = commit_ids(desk.read(cx));
        let sha = short(&from["graph-commit-".len()..]);
        window.drag_to(from.clone(), "graph-ref-main", cx);
        let popup = window.within("popup-menu");
        let compare = popup.find_by_label(&format!("Compare {sha} with main"));
        let pick = popup.find_by_label(&format!("Cherry-pick {sha} onto main"));
        assert!(compare.bounds().top() < pick.bounds().top());
    })
    .unwrap();
}

#[gpui_kit::test]
fn dragging_a_branch_chip_opens_the_drop_menu_without_selecting_or_checking_out(cx: &mut TestAppContext) {
    let (handle, desk, runner, repo) = checkout_demo(cx);
    let selected = cx.read(|cx| desk.read(cx).ui.selected.clone());
    cx.update_window(handle, |_, window, cx| {
        window.drag_to(format!("graph-ref-{PAGING}"), "graph-ref-main", cx);
        let popup = window.within("popup-menu");
        let compare = popup.find_by_label(&format!("Compare {PAGING} with main"));
        let merge = popup.find_by_label(&format!("Merge {PAGING} into main"));
        assert!(compare.bounds().top() < merge.bounds().top());
    })
    .unwrap();
    cx.run_until_parked();
    assert_checkouts(&runner, &repo, None);
    cx.read(|cx| assert_eq!(desk.read(cx).ui.selected, selected));
}

#[gpui_kit::test]
fn double_clicking_the_head_chip_a_commit_row_or_a_tag_does_not_checkout(cx: &mut TestAppContext) {
    let (handle, desk, runner, repo) = checkout_demo(cx);
    let head = cx.read(|cx| desk.read(cx).snapshot.repo_env("shop").unwrap().worktrees[0].sha.clone());
    cx.update_window(handle, |_, window, cx| {
        window.double_click("graph-ref-main", cx);
        window.within(format!("graph-commit-{head}")).double_click("graph-subject", cx);
        window.click("graph-show-refs", cx);
        let mut refs = window.within("graph-refs-list");
        let tag = refs.find_by_label("v1.0.0").path().last().unwrap().clone();
        refs.double_click(tag, cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert_checkouts(&runner, &repo, None);
    cx.read(|cx| assert_eq!(desk.read(cx).snapshot.repo_env("shop").unwrap().head(), Some("main")));
}

#[gpui_kit::test]
fn graph_chips_and_refs_share_the_work_selection(cx: &mut TestAppContext) {
    let (handle, desk) = crate::tests::open_demo(cx);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    cx.update_window(handle, |_, window, cx| window.render_frame(cx)).unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.click(SharedString::from(format!("graph-ref-{MAIL}")), cx);
        let work = SharedString::from(format!("work-item-shop-{MAIL}"));
        assert_eq!(window.find(work).selected(), Some(true));
        window.click("graph-show-refs", cx);
        assert!(window.try_find("graph-list").is_none());
        let branch = window.within("graph-refs-list").find_by_label(MAIL);
        assert_eq!(branch.selected(), Some(true));
        window.click("graph-show-history", cx);
        let chip = window.find(SharedString::from(format!("graph-ref-{MAIL}")));
        let row = window.within("graph-pane").find_all_by_role(Role::ListItem).into_iter().find(|row| chip.path().starts_with(row.path())).unwrap();
        window.within(row.path().last().unwrap().clone()).click("graph-subject", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("detail-commit-message").label(), Some("ABC-136 Use absolute reset links"));
        window.within("detail-commit-list").find_by_label("src/reset.ts");
    })
    .unwrap();
}
