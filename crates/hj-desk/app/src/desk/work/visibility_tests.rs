use super::*;
use crate::demo::{PAY, SHOP};
use gpui_kit::{TestAppContext, test::TestWindowExt as _};

#[gpui_kit::test]
fn work_visible_toggle_ax_default(cx: &mut TestAppContext) {
    let (handle, desk) = crate::tests::open_demo(cx);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let toggle = window.find("work-visible-only");
        assert_eq!(toggle.role(), Some(Role::Button));
        assert_eq!(toggle.label(), Some("Limit Work branches to Graph"));
        assert_eq!(toggle.checked(), Some(true));
        assert_eq!(toggle.bounds().size.height, px(24.));
        let filter = window.find("work-filter").bounds();
        window.click("work-visible-only", cx);
        window.render_frame(cx);
        assert_eq!(window.find("work-visible-only").checked(), Some(false));
        assert_eq!(window.find("work-filter").bounds(), filter);
    })
    .unwrap();
}

#[gpui_kit::test]
fn all_branches_reinstalls_visible_repo_rows_after_a_snapshot_only_update_and_graph_scope_change(cx: &mut TestAppContext) {
    let (handle, desk) = crate::tests::open_demo(cx);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.click("work-visible-only", cx);
        window.render_frame(cx);
        assert_eq!(window.find("work-visible-only").checked(), Some(false));
        assert!(window.find("work-repo-shop-shop").visible());

        window.click("graph-scope", cx);
        window.render_frame(cx);
        desk.update(cx, |this, _| {
            // Summary can publish a new Snapshot without rebuilding Work.
            Arc::make_mut(&mut this.snapshot).feed_fetched_at = Some(1);
        });
        let mut menu = window.within("popup-menu");
        let all = menu.find_by_label("All").path().last().unwrap().clone();
        menu.click(all, cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("graph-scope").label(), Some("Graph scope: All"));
        assert_eq!(window.find("work-visible-only").checked(), Some(false));
        assert!(window.find("work-repo-shop-shop").visible());
    })
    .unwrap();
}

#[gpui_kit::test]
fn unloaded_repo_prunes_three_thousand_branches_and_keeps_the_index_on_filter_and_fold(cx: &mut TestAppContext) {
    let (handle, desk) = crate::tests::open_demo(cx);
    crate::tests::wait_for_first_snapshot(cx, &desk);
    let scope_dir = cx
        .update_window(handle, |_, window, cx| {
            desk.update(cx, |this, cx| {
                let config = Arc::make_mut(&mut this.session.as_mut().unwrap().config);
                config.desk_mut(SHOP).unwrap().repos.push("pay".into());
                let snapshot = Arc::make_mut(&mut this.snapshot);
                let repo = snapshot.repos.iter_mut().find(|repo| repo.id == "pay").unwrap();
                repo.branches.retain(|branch| branch.kind == RefKind::Local);
                let local = repo.branches[0].clone();
                repo.branches.extend((0..3000).map(|ix| Branch {
                    name: format!("origin/scale-{ix:04}"),
                    kind: RefKind::Remote { remote: "origin".into() },
                    sha: format!("{ix:040x}"),
                    committed_at: 1_793_000_000 + ix,
                    upstream: None,
                    worktree: None,
                    is_head: false,
                    ..local.clone()
                }));
                let env = snapshot.envs.iter().find(|env| env.id == "pay").unwrap();
                snapshot.items.retain(|item| item.repo != "pay");
                snapshot.items.extend(hj_desk_core::workitem::build("pay", &repo.branches, &env.worktrees, &repo.prs, &snapshot.terminals));
                assert_eq!(snapshot.items.iter().filter(|item| item.branch.starts_with("scale-")).count(), 3000);
                this.ui.set_remote_expanded("pay", "origin", true);
                this.rebuild(window, cx);
                let branches = |this: &HjDesk| {
                    this.work
                        .rows
                        .iter()
                        .filter(|entry| matches!(&entry.row, Row::Branch { repo, branch } if repo == "pay" && branch.kind != RefKind::Local))
                        .count()
                };
                let remote_count = |this: &HjDesk| {
                    this.work.rows.iter().find_map(|entry| match &entry.row {
                        Row::Remote { repo, name, count, .. } if repo == "pay" && name == "origin" => Some(*count),
                        _ => None,
                    })
                };
                assert!(this.ui.work_visible_only);
                assert_eq!(branches(this), 15);
                assert_eq!(remote_count(this), Some(15));
                assert!(this.work.rows.len() < 110, "passive remotes must not reappear as Work Items");
                let roots = this.work.branch_index.root_passes;
                this.apply_work_filter("scale-29", cx);
                assert_eq!(branches(this), 15);
                this.apply_work_filter("scale-0000", cx);
                assert_eq!(branches(this), 0);
                this.apply_work_filter("", cx);
                this.set_work_visible_only(false, cx);
                assert_eq!(branches(this), 3000);
                assert_eq!(remote_count(this), Some(3000));
                this.ui.set_remote_expanded("pay", "origin", false);
                this.rebuild(window, cx);
                assert_eq!(branches(this), 0);
                assert_eq!(remote_count(this), Some(3000));
                assert!(this.work.rows.len() < 90, "collapsed all-branches must not materialize duplicate passive Work Items");
                this.ui.set_remote_expanded("pay", "origin", true);
                this.set_work_visible_only(true, cx);
                assert_eq!(branches(this), 15);
                assert_eq!(this.work.branch_index.root_passes, roots, "scope, Snapshot and installed History were stable");

                let hidden = "origin/scale-0000".to_string();
                this.ui.reveal = Some(("pay".into(), hidden.clone()));
                this.rebuild(window, cx);
                assert_eq!(this.ui.selected, Some(Selection::InRepo { repo: "pay".into(), kind: model::SelectionKind::RemoteBranch, name: hidden.clone() }));
                assert!(this.ui.work_visible_only, "explicit Reveal does not change the Work scope");
                assert!(!this.work.rows.iter().any(|entry| entry.row.ref_name() == Some(("pay", hidden.as_str()))));

                this.set_work_visible_only(false, cx);
                this.switch_desk(PAY, window, cx);
                assert!(this.ui.work_visible_only, "other Desks default to Graph-visible");
                this.switch_desk(SHOP, window, cx);
                assert!(!this.ui.work_visible_only, "the first Desk restores its own setting");
                this.work.preference_dir.clone().unwrap()
            })
        })
        .unwrap();
    cx.run_until_parked();
    let saved = WorkPreferences::load(&scope_dir);
    assert_eq!(saved.all_work_branches, BTreeSet::from([SHOP.to_owned()]));
    assert!(serde_json::from_str::<WorkPreferences>("{}").unwrap().all_work_branches.is_empty());
}
