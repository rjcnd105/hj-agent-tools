use super::*;
use crate::{
    demo::{DemoRunner, MAIL, PAGING},
    tests::{open_demo, wait_for_first_snapshot},
};
use gpui_kit::{
    AnyWindowHandle, ScrollDelta, TestAppContext,
    component::ActiveTheme as _,
    point, px, size,
    test::{ElementSnapshot, TestWindowExt as _},
};
use hj_desk_core::run::Runner as _;
use std::{
    cell::RefCell,
    future::poll_fn,
    path::PathBuf,
    rc::Rc,
    task::{Poll, Waker},
    time::Duration,
};

const REPO: &str = "shop";

// Hold a completed read until the test releases it, without a real or simulated timer.
#[derive(Clone, Default)]
pub(super) struct ReadGate(Rc<RefCell<ReadGateState>>);

#[derive(Default)]
struct ReadGateState {
    released: bool,
    waiter: Option<Waker>,
}

impl ReadGate {
    pub(super) async fn wait(self) {
        poll_fn(|cx| {
            let mut state = self.0.borrow_mut();
            if state.released {
                Poll::Ready(())
            } else {
                state.waiter = Some(cx.waker().clone());
                Poll::Pending
            }
        })
        .await;
    }

    fn release(self) {
        let waiter = {
            let mut state = self.0.borrow_mut();
            state.released = true;
            state.waiter.take()
        };
        waiter.expect("the completed read is parked at the gate").wake();
    }
}

fn source(window: &mut Window, text: &str) -> Option<ElementSnapshot> {
    window.within("diff-view").elements().into_iter().find(|element| element.value() == Some(text))
}

fn assert_source(window: &mut Window, text: &str) {
    assert!(source(window, text).is_some(), "missing rendered source line {text:?}");
}

fn frame<R>(cx: &mut TestAppContext, handle: AnyWindowHandle, f: impl FnOnce(&mut Window, &mut App) -> R) -> R {
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        f(window, cx)
    })
    .unwrap()
}

fn settle(cx: &mut TestAppContext, handle: AnyWindowHandle) {
    for _ in 0..3 {
        cx.run_until_parked();
        frame(cx, handle, |_, _| ());
    }
    cx.run_until_parked();
}

fn demo(cx: &mut TestAppContext) -> (AnyWindowHandle, Entity<HjDesk>, Arc<DemoRunner>, PathBuf) {
    let (handle, desk) = open_demo(cx);
    wait_for_first_snapshot(cx, &desk);
    let (runner, dir) = cx.read(|cx| {
        let desk = desk.read(cx);
        (desk.session.as_ref().unwrap().backend.demo_runner.as_ref().unwrap().clone(), desk.snapshot.item(REPO, MAIL).unwrap().worktree_path().unwrap().clone())
    });
    cx.simulate_window_resize(handle, size(px(1800.), px(900.)));
    (handle, desk, runner, dir)
}

fn show_mail(cx: &mut TestAppContext, handle: AnyWindowHandle) {
    frame(cx, handle, |window, cx| window.click(format!("work-item-shop-{MAIL}"), cx));
    settle(cx, handle);
    frame(cx, handle, |window, cx| window.click("graph-show-changes", cx));
    settle(cx, handle);
}

fn type_key(cx: &mut TestAppContext, handle: AnyWindowHandle, key: &str) {
    frame(cx, handle, |window, cx| window.press(key, cx));
    settle(cx, handle);
}

fn no_editor(runner: &DemoRunner) {
    assert!(
        runner
            .commands()
            .iter()
            .all(|cmd| cmd.program != "open" && cmd.program != "zed" && cmd.program != "cursor" && !cmd.args.iter().any(|arg| arg == "--diff"))
    );
}

fn long_file(runner: &DemoRunner, dir: &Path) {
    let text = (1..=120).map(|line| format!("ordinary line {line:03}\n")).collect::<String>();
    std::fs::write(dir.join("README.md"), &text).unwrap();
    runner.run(&git::git(dir).args(["add", "--", "README.md"])).unwrap().ok().unwrap();
    runner.run(&git::git(dir).args(["commit", "--quiet", "-m", "S118 long test file"])).unwrap().ok().unwrap();
    std::fs::write(dir.join("README.md"), text.replace("ordinary line 005", "first changed line").replace("ordinary line 085", "second changed line")).unwrap();
}

fn choose_compare(cx: &mut TestAppContext, handle: AnyWindowHandle) {
    settle(cx, handle);
    frame(cx, handle, |window, cx| {
        let mut popup = window.within("popup-menu");
        let compare = popup.find_by_label("Compare with current branch");
        popup.find_by_label("Compare with working directory");
        popup.click(compare.path().last().unwrap().clone(), cx);
    });
    settle(cx, handle);
}

#[gpui_kit::test]
fn comparison_in_zed_uses_the_visible_direction_and_only_the_requested_file(cx: &mut TestAppContext) {
    let (handle, _, runner, _) = demo(cx);
    let latest = || runner.commands().into_iter().rev().find(|cmd| cmd.args.first().is_some_and(|s| s == "--diff")).expect("Zed comparison");
    frame(cx, handle, |window, cx| window.right_click(format!("work-item-shop-{PAGING}"), cx));
    choose_compare(cx, handle);
    frame(cx, handle, |window, cx| window.click("diff-open-comparison", cx));
    settle(cx, handle);
    let all = latest();
    assert!(!Path::new(&all.args[1]).join("src/paging.ts").exists());
    assert!(Path::new(&all.args[2]).join("src/paging.ts").is_file());
    frame(cx, handle, |window, cx| window.click("diff-swap", cx));
    settle(cx, handle);
    frame(cx, handle, |window, cx| window.click("diff-open-editor-src/paging.ts", cx));
    settle(cx, handle);
    let single = latest();
    assert!(Path::new(&single.args[1]).join("src/paging.ts").is_file());
    assert!(!Path::new(&single.args[2]).join("src/paging.ts").exists());
    assert_eq!(std::fs::read_dir(&single.args[1]).unwrap().count(), 1);
    type_key(cx, handle, "escape");
    assert!(Path::new(&all.args[2]).join("src/paging.ts").is_file(), "edits are not removed while Zed still needs them");
}

#[gpui_kit::test]
fn graph_commit_opens_a_comparison_against_head_in_zed_without_checkout(cx: &mut TestAppContext) {
    let (handle, desk, runner, _) = demo(cx);
    let repo = cx.read(|cx| desk.read(cx).snapshot.repo_env(REPO).unwrap().path.clone());
    let rev = |name: &str| runner.run(&git::git(&repo).args(["rev-parse", name])).unwrap().ok().unwrap().trim().to_owned();
    let head = rev("HEAD");
    let selected = rev(PAGING);
    frame(cx, handle, |window, cx| window.right_click(format!("graph-commit-{selected}"), cx));
    settle(cx, handle);
    frame(cx, handle, |window, cx| {
        let mut popup = window.within("popup-menu");
        let item = popup.find_by_label("Compare with HEAD in Zed");
        popup.click(item.path().last().unwrap().clone(), cx);
    });
    settle(cx, handle);
    let cmd = runner.commands().into_iter().find(|cmd| cmd.args.first().is_some_and(|s| s == "--diff")).expect("Zed comparison");
    assert!(cmd.args[1].ends_with(&selected[..8]) && cmd.args[2].ends_with(&head[..8]));
    assert_eq!(rev("HEAD"), head);
    assert!(!cx.read(|cx| desk.read(cx).changes.active));
}

#[gpui_kit::test]
fn branch_comparison_from_work_keeps_the_file_on_swap_and_returns_to_the_graph(cx: &mut TestAppContext) {
    let (handle, desk, runner, _) = demo(cx);
    let selected = cx.read(|cx| desk.read(cx).ui.selected.clone());
    frame(cx, handle, |window, cx| window.right_click(format!("work-item-shop-{PAGING}"), cx));
    choose_compare(cx, handle);
    frame(cx, handle, |window, cx| {
        assert_eq!(window.find("diff-scope-label").label(), Some(format!("main → {PAGING}").as_str()));
        assert_eq!(window.find("diff-stat").label(), Some("2 files +2 −0"));
        assert_source(window, "export const pageSize = 20;");
        window.click("diff-file-src/paging.ts", cx);
    });
    settle(cx, handle);
    frame(cx, handle, |window, cx| window.click("diff-swap", cx));
    settle(cx, handle);
    frame(cx, handle, |window, _| {
        assert_eq!(window.find("diff-scope-label").label(), Some(format!("{PAGING} → main").as_str()));
        assert_eq!(window.find("diff-stat").label(), Some("2 files +0 −2"));
        assert_eq!(window.find("diff-file-src/paging.ts").selected(), Some(true));
    });
    type_key(cx, handle, "escape");
    frame(cx, handle, |window, cx| {
        assert_eq!(window.find("graph-show-history").checked(), Some(true));
        assert_eq!(desk.read(cx).ui.selected, selected);
        assert_eq!(desk.read(cx).snapshot.repo_env(REPO).unwrap().head(), Some("main"));
    });
    no_editor(&runner);
}

#[gpui_kit::test]
fn branch_comparison_offers_new_commits_without_replacing_the_open_diff(cx: &mut TestAppContext) {
    let (handle, desk, runner, _) = demo(cx);
    let root = cx.read(|cx| desk.read(cx).snapshot.repo_env(REPO).unwrap().path.clone());
    frame(cx, handle, |window, cx| window.click("graph-show-refs", cx));
    settle(cx, handle);
    frame(cx, handle, |window, cx| {
        let mut refs = window.within("graph-refs-list");
        let remote = refs.find_by_label("origin/dev").path().last().unwrap().clone();
        refs.right_click(remote, cx);
    });
    choose_compare(cx, handle);
    frame(cx, handle, |window, _| {
        assert_eq!(window.find("diff-stat").label(), Some("1 file +1 −0"));
        assert!(window.try_find("diff-update-comparison").is_none());
    });

    runner.run(&git::git(&root).args(["branch", "origin/dev", "main"])).unwrap().ok().unwrap();
    runner.run(&git::git(&root).args(["update-ref", "refs/remotes/origin/dev", PAGING])).unwrap().ok().unwrap();
    frame(cx, handle, |window, cx| desk.update(cx, |desk, cx| desk.git_changed(vec![crate::desk::RepoChanged(REPO.into())], window, cx)));
    settle(cx, handle);
    frame(cx, handle, |window, _| {
        assert_eq!(window.find("diff-stat").label(), Some("1 file +1 −0"));
        assert_eq!(window.find("diff-update-comparison").label(), Some("Update comparison"));
    });
    type_key(cx, handle, "s");
    frame(cx, handle, |window, cx| window.click("diff-update-comparison", cx));
    settle(cx, handle);
    frame(cx, handle, |window, _| {
        assert_eq!(window.find("diff-scope-label").label(), Some("origin/dev → main"));
        assert_eq!(window.find("diff-stat").label(), Some("2 files +0 −2"));
        assert!(window.try_find("diff-update-comparison").is_none());
    });

    runner.run(&git::git(&root).args(["merge", "--ff-only", "dev"])).unwrap().ok().unwrap();
    frame(cx, handle, |window, cx| desk.update(cx, |desk, cx| desk.refresh(crate::desk::RefreshKind::Keep, window, cx)));
    settle(cx, handle);
    frame(cx, handle, |window, cx| {
        window.click("diff-file-src/paging.ts", cx);
        window.click("diff-update-comparison", cx);
    });
    settle(cx, handle);
    frame(cx, handle, |window, _| {
        assert_eq!(window.find("diff-stat").label(), Some("1 file +0 −1"));
        assert_eq!(window.find("diff-file-src/paging.ts").selected(), Some(true));
    });

    runner.run(&git::git(&root).args(["update-ref", "-d", "refs/remotes/origin/dev"])).unwrap().ok().unwrap();
    frame(cx, handle, |window, cx| desk.update(cx, |desk, cx| desk.refresh(crate::desk::RefreshKind::Keep, window, cx)));
    settle(cx, handle);
    frame(cx, handle, |window, _| {
        assert_eq!(window.find("diff-stat").label(), Some("1 file +0 −1"));
        assert!(window.try_find("diff-update-comparison").is_none());
        assert_eq!(window.find("diff-branch-unavailable").label(), Some("Branch unavailable. Showing the original commits."));
    });
}

#[gpui_kit::test]
fn toolbar_branch_search_can_compare_even_when_checkout_is_blocked(cx: &mut TestAppContext) {
    let (handle, desk, runner, _) = demo(cx);
    let root = cx.read(|cx| desk.read(cx).snapshot.repo_env(REPO).unwrap().path.clone());
    frame(cx, handle, |window, cx| window.click("toolbar-branch", cx));
    frame(cx, handle, |window, cx| {
        assert!(window.find("branch-option-dev").bounds().size.width >= px(200.), "short branch names should have a full row to click");
        window.right_click("branch-option-dev", cx);
    });
    settle(cx, handle);
    frame(cx, handle, |window, _| {
        window.within("popup-menu").find_by_label("Compare with current branch");
    });
    type_key(cx, handle, "escape");
    frame(cx, handle, |window, _| {
        assert!(window.try_find("popup-menu").is_none());
        assert!(window.try_find("changes-pane").is_none());
    });
    for branch in [PAGING, MAIL] {
        frame(cx, handle, |window, cx| window.click("toolbar-branch", cx));
        frame(cx, handle, |window, cx| window.input(branch, cx));
        settle(cx, handle);
        frame(cx, handle, |window, cx| window.right_click(format!("branch-option-{branch}"), cx));
        settle(cx, handle);
        frame(cx, handle, |window, _| {
            assert!(window.try_find(format!("branch-option-{branch}")).is_none(), "the picker should close on right-click");
        });
        choose_compare(cx, handle);
        frame(cx, handle, |window, _| {
            assert_eq!(window.find("diff-scope-label").label(), Some(format!("main → {branch}").as_str()));
            assert_eq!(window.find("toolbar-branch").label(), Some("Branch main"));
        });
        type_key(cx, handle, "escape");
        assert_eq!(runner.run(&git::git(&root).args(["branch", "--show-current"])).unwrap().ok().unwrap().trim(), "main");
    }
}

#[gpui_kit::test]
fn branch_comparison_from_a_graph_chip_does_not_flip_an_older_target(cx: &mut TestAppContext) {
    let (handle, desk, runner, _) = demo(cx);
    let root = cx.read(|cx| desk.read(cx).snapshot.repo_env(REPO).unwrap().path.clone());
    runner.run(&git::git(&root).args(["switch", "-q", "dev"])).unwrap().ok().unwrap();
    frame(cx, handle, |window, cx| desk.update(cx, |desk, cx| desk.refresh(crate::desk::RefreshKind::Keep, window, cx)));
    settle(cx, handle);
    frame(cx, handle, |window, cx| window.right_click("graph-ref-main", cx));
    choose_compare(cx, handle);
    frame(cx, handle, |window, _| {
        assert_eq!(window.find("diff-scope-label").label(), Some("dev → main"));
        assert_eq!(window.find("diff-stat").label(), Some("1 file +0 −1"));
    });
    type_key(cx, handle, "s");
    frame(cx, handle, |window, _| {
        assert_eq!(window.find("diff-scope-label").label(), Some("main → dev"));
        assert_eq!(window.find("diff-stat").label(), Some("1 file +1 −0"));
    });
    assert_eq!(runner.run(&git::git(&root).args(["branch", "--show-current"])).unwrap().ok().unwrap().trim(), "dev");
}

#[cfg(unix)]
#[gpui_kit::test]
fn comparisons_follow_the_linked_checkout_behind_a_symlink_even_after_detaching(cx: &mut TestAppContext) {
    let (mut config, backend) = crate::demo::build().unwrap();
    let repo = config.repos.iter_mut().find(|repo| repo.id == REPO).unwrap();
    let runner = backend.demo_runner.as_ref().unwrap().clone();
    let trees = git::worktrees(runner.as_ref(), &repo.path).unwrap();
    let linked = trees.iter().find(|t| t.branch.as_deref() == Some(MAIL)).unwrap();
    let alias = repo.path.with_file_name("linked-alias");
    std::os::unix::fs::symlink(&linked.path, &alias).unwrap();
    repo.path = alias.clone();
    config.save(&backend.config_path).unwrap();
    let (handle, desk) = crate::desk::cache_tests::open_with(cx, config, backend, Duration::ZERO);
    wait_for_first_snapshot(cx, &desk);
    frame(cx, handle, |window, cx| {
        use hj_desk_core::action;
        let owner = desk.read(cx);
        let env = owner.snapshot.env(&owner.session.as_ref().unwrap().config);
        let target = Target::Worktree { repo: REPO.into(), tree: linked.clone() };
        let menu = action::menu(&target, &env);
        assert!(menu.iter().any(|item| item.id == "worktree.remove" && item.disabled.is_some()));
        assert!(action::plan("worktree.remove", &target, &action::Answers::new(), &env).is_err());
        assert_eq!(window.find("toolbar-branch").label(), Some(format!("Branch {MAIL}").as_str()));
        window.right_click(format!("work-item-shop-{PAGING}"), cx);
    });
    choose_compare(cx, handle);
    frame(cx, handle, |window, _| assert_eq!(window.find("diff-scope-label").label(), Some(format!("{MAIL} → {PAGING}").as_str())));
    type_key(cx, handle, "escape");

    runner.run(&git::git(&alias).args(["switch", "--detach", "-q"])).unwrap().ok().unwrap();
    frame(cx, handle, |window, cx| desk.update(cx, |desk, cx| desk.refresh(crate::desk::RefreshKind::Keep, window, cx)));
    settle(cx, handle);
    frame(cx, handle, |window, cx| window.right_click(format!("work-item-shop-{PAGING}"), cx));
    frame(cx, handle, |window, cx| {
        let mut popup = window.within("popup-menu");
        let compare = popup.find_by_label("Compare with HEAD");
        popup.click(compare.path().last().unwrap().clone(), cx);
    });
    settle(cx, handle);
    frame(cx, handle, |window, _| {
        assert_eq!(window.find("diff-scope-label").label(), Some(format!("HEAD → {PAGING}").as_str()));
        assert_source(window, "export const pageSize = 20;");
    });
}

#[gpui_kit::test]
fn branch_comparison_from_refs_names_a_remote_even_when_the_tips_match(cx: &mut TestAppContext) {
    let (handle, _, _, _) = demo(cx);
    frame(cx, handle, |window, cx| {
        window.click("graph-show-refs", cx);
        let mut refs = window.within("graph-refs-list");
        let remote = refs.find_by_label("origin/main").path().last().unwrap().clone();
        refs.right_click(remote, cx);
    });
    choose_compare(cx, handle);
    frame(cx, handle, |window, _| {
        assert_eq!(window.find("diff-scope-label").label(), Some("main → origin/main"));
        assert_eq!(window.find("diff-empty").label(), Some("No file changes between main and origin/main"));
    });
    type_key(cx, handle, "escape");
    frame(cx, handle, |window, _| assert_eq!(window.find("graph-show-refs").checked(), Some(true)));
}

#[gpui_kit::test]
fn branch_without_a_worktree_offers_a_read_only_comparison_in_detail(cx: &mut TestAppContext) {
    let (handle, desk, runner, _) = demo(cx);
    frame(cx, handle, |window, cx| window.click(format!("work-item-shop-{PAGING}"), cx));
    settle(cx, handle);
    frame(cx, handle, |window, cx| window.click("detail-compare-branch", cx));
    settle(cx, handle);
    frame(cx, handle, |window, cx| {
        assert_eq!(window.find("diff-scope-label").label(), Some(format!("main → {PAGING}").as_str()));
        assert_eq!(window.find("diff-stat").label(), Some("2 files +2 −0"));
        let root = &desk.read(cx).snapshot.repo_env(REPO).unwrap().path;
        let trees = git::worktrees(runner.as_ref(), root).unwrap();
        assert!(trees.iter().all(|tree| tree.branch.as_deref() != Some(PAGING)));
    });
}

#[gpui_kit::test]
fn actions_compares_the_remote_selected_in_refs_even_when_it_is_hidden_in_work(cx: &mut TestAppContext) {
    let (handle, _, _, _) = demo(cx);
    frame(cx, handle, |window, cx| window.click("graph-show-refs", cx));
    settle(cx, handle);
    frame(cx, handle, |window, cx| {
        let mut refs = window.within("graph-refs-list");
        let remote = refs.find_by_label("origin/dev").path().last().unwrap().clone();
        refs.click(remote, cx);
    });
    settle(cx, handle);
    frame(cx, handle, |window, cx| window.click("toolbar-actions", cx));
    frame(cx, handle, |window, cx| window.input("compare current", cx));
    frame(cx, handle, |window, cx| {
        let mut palette = window.within("desk-palette");
        let item = palette.find_by_label("Compare with current branch");
        palette.click(item.path().last().unwrap().clone(), cx);
    });
    settle(cx, handle);
    frame(cx, handle, |window, _| {
        assert_eq!(window.find("diff-scope-label").label(), Some("main → origin/dev"));
        assert_eq!(window.find("diff-stat").label(), Some("1 file +1 −0"));
    });
}

#[gpui_kit::test]
fn changes_tab_shows_the_draft_of_the_mail_worktree(cx: &mut TestAppContext) {
    let (handle, _, _, _) = demo(cx);
    show_mail(cx, handle);
    frame(cx, handle, |window, _| {
        assert_eq!(window.find("diff-scope-label").label(), Some(format!("Draft · {MAIL}").as_str()));
        window.find("diff-file-README.md");
        assert_eq!(window.find("diff-stat").label(), Some("2 files +3 −0"));
        assert_source(window, "This is the shop worktree.");
    });
}

#[gpui_kit::test]
fn resolve_preview_undo_and_continue_in_a_linked_checkout(cx: &mut TestAppContext) {
    let (handle, desk, runner, dir) = demo(cx);
    let path = dir.join("README.md");
    let run = |args: &[&str]| runner.run(&git::git(&dir).args(args.iter().copied())).unwrap();
    let git = |args: &[&str]| run(args).ok().unwrap();
    git(&["add", "--all"]);
    git(&["commit", "-qm", "Base for conflict"]);
    git(&["checkout", "-qb", "bring-in"]);
    std::fs::write(&path, "incoming\n").unwrap();
    git(&["commit", "-qam", "change theirs"]);
    git(&["checkout", "-q", MAIL]);
    std::fs::write(&path, "mine\n").unwrap();
    git(&["commit", "-qam", "change ours"]);
    assert_eq!(run(&["merge", "bring-in", "-m", "combine"]).code, 1);
    let source = std::fs::read_to_string(&path).unwrap();
    frame(cx, handle, |window, cx| desk.update(cx, |desk, cx| desk.refresh(crate::desk::RefreshKind::Keep, window, cx)));
    settle(cx, handle);
    frame(cx, handle, |window, cx| window.click(format!("work-item-shop-{MAIL}"), cx));
    settle(cx, handle);
    frame(cx, handle, |window, cx| {
        let status = window.find("git-operation");
        let label = status.label().unwrap();
        assert!(label.contains("Merge in progress · 1 conflict"));
        assert!(label.contains("Current = checked-out branch · Incoming = branch being merged"), "{label}");
        window.click("operation-review", cx);
    });
    settle(cx, handle);
    frame(cx, handle, |window, cx| {
        assert_eq!(window.find("resolution-status").label(), Some("0/1 chosen · README.md"));
        assert_source(window, "mine");
        assert_source(window, "incoming");
        window.click(("accept-current", 0usize), cx);
    });
    settle(cx, handle);
    frame(cx, handle, |window, cx| {
        assert_eq!(window.find("resolution-status").label(), Some("1/1 chosen · README.md"));
        desk.update(cx, |desk, cx| desk.reload_visible_changes(window, cx));
    });
    settle(cx, handle);
    frame(cx, handle, |window, cx| window.click(("undo-resolution", 0usize), cx));
    settle(cx, handle);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), source);
    frame(cx, handle, |window, cx| {
        assert_eq!(window.find("resolution-status").label(), Some("0/1 chosen · README.md"));
        window.click(("accept-both", 0usize), cx);
    });
    settle(cx, handle);
    frame(cx, handle, |window, cx| window.click("resolution-save", cx));
    settle(cx, handle);
    assert_eq!(git(&["show", ":README.md"]), "mine\nincoming\n");
    frame(cx, handle, |window, cx| {
        let status = window.find("git-operation");
        let label = status.label().unwrap();
        assert!(label.contains("Ready to continue"));
        assert!(!label.contains("Incoming ="));
        assert!(window.try_find("resolution-save").is_none());
        window.click("operation-continue", cx);
    });
    settle(cx, handle);
    frame(cx, handle, |window, _| assert!(window.try_find("git-operation").is_none()));
    assert_eq!(git(&["show", "HEAD:README.md"]), "mine\nincoming\n");
    assert_eq!(git(&["status", "--short"]), "");
    no_editor(&runner);
}

#[gpui_kit::test]
fn stage_and_unstage_a_hunk_without_leaving_the_diff(cx: &mut TestAppContext) {
    let (handle, _, runner, dir) = demo(cx);
    cx.simulate_window_resize(handle, size(px(1590.), px(880.)));
    let path = dir.join("README.md");
    let git = |args: &[&str]| runner.run(&git::git(&dir).args(args.iter().copied())).unwrap().ok().unwrap();
    let base = (0..36).map(|i| format!("row {i}\n")).collect::<String>();
    let first = base.replace("row 1\n", "ship\n");
    let both = first.replace("row 30\n", "leave\n");
    std::fs::write(&path, &base).unwrap();
    git(&["add", "README.md"]);
    git(&["commit", "-qm", "base for partial commit"]);
    std::fs::write(&path, &both).unwrap();

    frame(cx, handle, |window, cx| window.click(format!("work-item-shop-{MAIL}"), cx));
    settle(cx, handle);
    frame(cx, handle, |window, cx| window.click("detail-unstaged-README.md", cx));
    settle(cx, handle);
    frame(cx, handle, |window, cx| {
        assert_source(window, "ship");
        assert_eq!(window.find("detail-Staged").label(), Some("Staged (0)"));
        assert_eq!(window.find("detail-files").bounds().size.height, px(72.));
        window.click("diff-file.stage-hunk-README.md-2", cx);
    });
    settle(cx, handle);
    assert_eq!(git(&["show", ":README.md"]), first);
    frame(cx, handle, |window, cx| {
        let list = window.find("detail-files").bounds();
        assert_eq!(list.size.height, px(96.), "staging a hunk adds a visible row");
        for name in ["detail-unstaged-README.md", "detail-staged-README.md"] {
            let row = window.find(name).bounds();
            assert!(row.top() >= list.top() && row.bottom() <= list.bottom(), "{name} should fit after staging: {row:?} vs {list:?}");
        }
        assert_source(window, "leave");
        assert!(source(window, "ship").is_none(), "the staged hunk must leave Unstaged immediately");
        window.click("diff-staged", cx);
    });
    settle(cx, handle);
    frame(cx, handle, |window, cx| {
        assert_source(window, "ship");
        assert!(source(window, "leave").is_none());
        assert_eq!(window.find("detail-files").bounds().size.height, px(96.), "the staged row stays visible when reviewing its hunk");
        window.click("diff-file.unstage-hunk-README.md-2", cx);
    });
    settle(cx, handle);
    assert_eq!(git(&["show", ":README.md"]), base);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), both);
    no_editor(&runner);
}

#[gpui_kit::test]
fn detail_rows_preview_only_the_part_being_staged_or_committed(cx: &mut TestAppContext) {
    let (handle, _, _, _) = demo(cx);
    frame(cx, handle, |window, cx| window.click(format!("work-item-shop-{MAIL}"), cx));
    settle(cx, handle);
    for (row, shown, hidden) in [("detail-staged-src/mail.ts", "src/mail.ts", "README.md"), ("detail-unstaged-README.md", "README.md", "src/mail.ts")] {
        frame(cx, handle, |window, cx| window.click(row, cx));
        settle(cx, handle);
        frame(cx, handle, |window, _| {
            assert_eq!(window.find(format!("diff-file-{shown}")).selected(), Some(true));
            assert!(window.try_find(format!("diff-file-{hidden}")).is_none(), "a staging preview must not mix both sides");
        });
    }
}

#[gpui_kit::test]
fn clicking_a_detail_file_row_opens_its_diff(cx: &mut TestAppContext) {
    let (handle, _, runner, _) = demo(cx);
    frame(cx, handle, |window, cx| window.click(format!("work-item-shop-{MAIL}"), cx));
    settle(cx, handle);
    for (row, file) in [("detail-unstaged-README.md", "README.md"), ("detail-staged-src/mail.ts", "src/mail.ts"), ("detail-draft-diff", "src/mail.ts")] {
        frame(cx, handle, |window, cx| window.click(row, cx));
        settle(cx, handle);
        frame(cx, handle, |window, _| assert_eq!(window.find(format!("diff-file-{file}")).selected(), Some(true)));
    }
    no_editor(&runner);
}

#[gpui_kit::test]
fn clicking_a_commit_file_row_opens_the_commit_scope(cx: &mut TestAppContext) {
    let (handle, desk, runner, _) = demo(cx);
    frame(cx, handle, |window, cx| window.click(format!("work-item-shop-{MAIL}"), cx));
    settle(cx, handle);
    let sha = cx.read(|cx| desk.read(cx).snapshot.item(REPO, MAIL).unwrap().worktree.as_ref().unwrap().sha.clone());
    frame(cx, handle, |window, cx| window.click(format!("detail-commit-{sha}"), cx));
    settle(cx, handle);
    frame(cx, handle, |window, cx| window.click(format!("detail-commit-file-{sha}-src/reset.ts"), cx));
    settle(cx, handle);
    frame(cx, handle, |window, _| {
        assert!(window.find("diff-scope-label").label().unwrap().contains(&sha[..7]));
        assert_eq!(window.find("diff-file-src/reset.ts").selected(), Some(true));
        assert_source(window, "export const absoluteLinks = true;");
    });
    no_editor(&runner);
}

#[gpui_kit::test]
fn next_and_previous_file_keys_move_the_selected_file(cx: &mut TestAppContext) {
    let (handle, _, _, _) = demo(cx);
    show_mail(cx, handle);
    type_key(cx, handle, "]");
    frame(cx, handle, |window, _| assert_eq!(window.find("diff-file-src/mail.ts").selected(), Some(true)));
    type_key(cx, handle, "[");
    frame(cx, handle, |window, _| assert_eq!(window.find("diff-file-README.md").selected(), Some(true)));
}

#[gpui_kit::test]
fn n_and_p_move_between_hunks(cx: &mut TestAppContext) {
    let (handle, _, runner, dir) = demo(cx);
    long_file(&runner, &dir);
    show_mail(cx, handle);
    cx.simulate_window_resize(handle, size(px(1800.), px(320.)));
    settle(cx, handle);
    let visible = |cx: &mut TestAppContext, text: &str| {
        frame(cx, handle, |window, _| {
            let viewport = window.find("diff-view").bounds();
            source(window, text).is_some_and(|line| viewport.contains(&line.bounds().center()))
        })
    };
    type_key(cx, handle, "n");
    assert!(visible(cx, "first changed line"));
    type_key(cx, handle, "n");
    assert!(visible(cx, "second changed line"));
    assert!(!visible(cx, "first changed line"));
    type_key(cx, handle, "p");
    assert!(visible(cx, "first changed line"));
}

#[gpui_kit::test]
fn v_toggles_the_file_viewer_and_back(cx: &mut TestAppContext) {
    let (handle, _, runner, dir) = demo(cx);
    long_file(&runner, &dir);
    show_mail(cx, handle);
    type_key(cx, handle, "v");
    frame(cx, handle, |window, _| {
        assert_eq!(window.find("diff-mode-file-README.md").checked(), Some(true));
        assert_source(window, "ordinary line 018");
    });
    type_key(cx, handle, "v");
    frame(cx, handle, |window, _| {
        assert_eq!(window.find("diff-mode-diff-README.md").checked(), Some(true));
        assert!(source(window, "ordinary line 018").is_none());
    });
}

fn select_line(cx: &mut TestAppContext, handle: AnyWindowHandle, text: &str) {
    frame(cx, handle, |window, cx| {
        let target = source(window, text).expect("painted line").bounds().center();
        let origin = window.find("diff-view").bounds().origin;
        window.click_at("diff-view", target - origin, cx);
    });
}

fn selected_line(desk: &Entity<HjDesk>, cx: &App) -> Option<DiffLineRange> {
    desk.read(cx).changes.diff.as_ref().unwrap().read(cx).selected_lines()
}

fn assert_viewer_line(cx: &mut TestAppContext, handle: AnyWindowHandle, desk: &Entity<HjDesk>, text: &str, line: usize) {
    frame(cx, handle, |window, cx| {
        assert_eq!(window.find("diff-mode-file-README.md").checked(), Some(true));
        assert_source(window, text);
        assert_eq!(selected_line(desk, cx), Some(DiffLineRange::new("README.md", DiffSide::Modified, line, line)));
    });
}

#[gpui_kit::test]
fn enter_on_a_diff_line_opens_the_viewer_at_that_line(cx: &mut TestAppContext) {
    let (handle, desk, runner, dir) = demo(cx);
    long_file(&runner, &dir);
    show_mail(cx, handle);
    select_line(cx, handle, "first changed line");
    type_key(cx, handle, "enter");
    assert_viewer_line(cx, handle, &desk, "first changed line", 5);
}

#[gpui_kit::test]
fn a_late_patch_for_another_file_preserves_the_selected_line(cx: &mut TestAppContext) {
    let (handle, desk, runner, dir) = demo(cx);
    long_file(&runner, &dir);
    std::fs::write(dir.join("src/mail.ts"), "export const late = true;\n").unwrap();
    let patch = ReadGate::default();
    cx.update(|cx| desk.update(cx, |desk, _| desk.changes.delay_patch = Some((1, patch.clone()))));
    show_mail(cx, handle);
    let second_file_pending = |cx: &App| desk.read(cx).changes.patches.contains_key(&1);
    assert!(cx.read(second_file_pending), "the second visible patch must still be pending");
    select_line(cx, handle, "first changed line");
    let original = cx.read(|cx| selected_line(&desk, cx)).expect("selected README line");
    assert_eq!(original.start(), 5);
    let line_bounds = |cx: &mut TestAppContext| frame(cx, handle, |window, _| source(window, "first changed line").expect("painted README line").bounds());
    let before = line_bounds(cx);
    patch.release();
    settle(cx, handle);
    assert!(!cx.read(second_file_pending), "the second patch must have arrived before Enter");
    assert_eq!(cx.read(|cx| selected_line(&desk, cx)), Some(original));
    assert_eq!(line_bounds(cx), before);
    type_key(cx, handle, "enter");
    assert_viewer_line(cx, handle, &desk, "first changed line", 5);
}

#[gpui_kit::test]
fn enter_on_a_deleted_line_uses_the_next_surviving_line_after_an_earlier_insertion(cx: &mut TestAppContext) {
    let (handle, desk, runner, dir) = demo(cx);
    long_file(&runner, &dir);
    let text = (1..=120)
        .filter(|&line| line != 40)
        .map(|line| format!("ordinary line {line:03}\n"))
        .collect::<String>()
        .replace("ordinary line 005\n", &format!("{}ordinary line 005\n", "inserted line\n".repeat(10)));
    std::fs::write(dir.join("README.md"), text).unwrap();
    show_mail(cx, handle);
    select_line(cx, handle, "ordinary line 040");
    assert_eq!(cx.read(|cx| selected_line(&desk, cx)), Some(DiffLineRange::new("README.md", DiffSide::Original, 40, 40)));
    type_key(cx, handle, "enter");
    assert_viewer_line(cx, handle, &desk, "ordinary line 041", 50);
}

#[gpui_kit::test]
fn a_late_file_viewer_read_does_not_pull_the_viewport_back(cx: &mut TestAppContext) {
    let (handle, desk, runner, dir) = demo(cx);
    long_file(&runner, &dir);
    std::fs::write(dir.join("src/mail.ts"), (0..100).map(|line| format!("// mail {line:03}\n")).collect::<String>()).unwrap();
    runner.run(&git::git(&dir).args(["add", "--", "src/mail.ts"])).unwrap().ok().unwrap();
    let viewer = ReadGate::default();
    cx.update(|cx| desk.update(cx, |desk, _| desk.changes.delay_viewer = Some(viewer.clone())));
    show_mail(cx, handle);
    type_key(cx, handle, "v");
    assert!(cx.read(|cx| desk.read(cx).changes.viewers.contains_key(&0)));
    type_key(cx, handle, "]");
    let verify_mail = |cx: &App| {
        let changes = &desk.read(cx).changes;
        assert_eq!(changes.current.as_ref().unwrap().selected_path(), Some("src/mail.ts"));
        assert_eq!(changes.diff.as_ref().unwrap().read(cx).top_file().map(SharedString::as_str), Some("src/mail.ts"));
    };
    cx.read(verify_mail);
    viewer.release();
    settle(cx, handle);
    assert!(cx.read(|cx| desk.read(cx).changes.current.as_ref().unwrap().slots[0].whole.is_some()));
    cx.read(verify_mail);
}

#[gpui_kit::test]
fn escape_returns_to_history_with_its_selection(cx: &mut TestAppContext) {
    let (handle, desk, _, _) = demo(cx);
    show_mail(cx, handle);
    let selected = cx.read(|cx| desk.read(cx).ui.selected.clone());
    type_key(cx, handle, "escape");
    frame(cx, handle, |window, cx| {
        assert!(window.try_find("changes-pane").is_none());
        assert_eq!(window.find("graph-show-history").checked(), Some(true));
        assert_eq!(desk.read(cx).ui.selected, selected);
    });
}

#[gpui_kit::test]
fn embedded_diff_leaves_its_edges_to_the_surrounding_separators(cx: &mut TestAppContext) {
    let (handle, _, _, _) = demo(cx);
    show_mail(cx, handle);
    frame(cx, handle, |window, cx| {
        let view = window.find("diff-view").bounds();
        let files = window.find("diff-files").bounds();
        assert_eq!(window.find("diff-body").bounds(), view, "the diff must fill its viewport without a frame on any edge");
        assert_eq!(window.find("diff-file-README.md").bounds().right(), files.right(), "the docked file list must not inset its rows for a border");
        let scale = window.scale_factor();
        assert!(
            window.painted_quads().iter().any(|quad| {
                quad.background == cx.theme().border.into()
                    && quad.bounds.left() == view.left().scale(scale)
                    && quad.bounds.size.width == px(1.).scale(scale)
                    && quad.bounds.size.height == view.size.height.scale(scale)
            }),
            "the file/diff split must still paint its own one-pixel divider"
        );
    });
}

#[gpui_kit::test]
fn file_list_hides_under_600_px_and_the_toggle_shows_it(cx: &mut TestAppContext) {
    let (handle, _, _, _) = demo(cx);
    show_mail(cx, handle);
    frame(cx, handle, |window, _| {
        let width = window.find("changes-pane").bounds().size.width;
        assert!(width >= px(600.), "Changes viewport is {width:?}, window is {:?}", window.bounds().size);
        assert!(window.find("diff-files").bounds().size.width > px(200.));
    });
    cx.simulate_window_resize(handle, size(px(1100.), px(720.)));
    settle(cx, handle);
    frame(cx, handle, |window, cx| {
        assert!(window.find("changes-pane").bounds().size.width < px(600.));
        assert!(window.try_find("diff-files").is_none());
        window.click("diff-files-toggle", cx);
    });
    settle(cx, handle);
    frame(cx, handle, |window, _| {
        let panel = window.find("diff-files").bounds();
        let row = window.find("diff-file-README.md").bounds();
        assert_eq!(panel.size.width, px(240.));
        assert_eq!(row.left(), panel.left());
        assert_eq!(row.right(), panel.right() - px(1.), "the floating drawer leaves space for its edge");
    });
    type_key(cx, handle, "escape");
    frame(cx, handle, |window, _| {
        assert!(window.try_find("diff-files").is_none());
        assert!(window.try_find("changes-pane").is_some(), "Escape should dismiss the drawer first");
    });
    type_key(cx, handle, "escape");
    frame(cx, handle, |window, _| assert!(window.try_find("changes-pane").is_none()));
}

#[gpui_kit::test]
fn empty_error_and_unfetched_states_have_their_text_and_one_button(cx: &mut TestAppContext) {
    let (handle, desk, _, _) = demo(cx);
    frame(cx, handle, |window, cx| window.click("graph-show-changes", cx));
    settle(cx, handle);
    frame(cx, handle, |window, cx| {
        assert_eq!(window.find("diff-empty").label(), Some("Select a worktree, branch, commit or pull request to see its changes"));
        desk.update(cx, |desk, cx| desk.open_commit_changes(REPO, "no-such-test-commit", None, "missing".into(), window, cx));
    });
    settle(cx, handle);
    frame(cx, handle, |window, cx| {
        assert_eq!(window.find("diff-error").label(), Some("Could not read the changes."));
        window.find("diff-retry");
        assert!(window.try_find("diff-fetch").is_none());
        desk.update(cx, |desk, cx| {
            let env = desk.snapshot.repo_env(REPO).unwrap();
            let mut pr = desk.snapshot.repos.iter().find(|repo| repo.id == REPO).unwrap().prs[0].clone();
            pr.source = "unfetched-test-branch".into();
            let scope = desk.changes_pr_scope(env, &pr);
            desk.open_changes(scope, None, window, cx);
        });
    });
    settle(cx, handle);
    frame(cx, handle, |window, _| {
        assert_eq!(window.find("diff-unfetched").label(), Some("This pull request's commits are not fetched yet."));
        window.find("diff-fetch");
        assert!(window.try_find("diff-retry").is_none());
    });
}

fn open_pr(desk: &mut HjDesk, id: u64, window: &mut Window, cx: &mut Context<HjDesk>) {
    let scope = desk.changes_pr_scope(desk.snapshot.repo_env(REPO).unwrap(), desk.snapshot.pull_request(REPO, id).unwrap());
    desk.open_changes(scope, None, window, cx);
}

#[gpui_kit::test]
fn pr_fetch_survives_navigation_without_reloading_the_new_pull_request(cx: &mut TestAppContext) {
    let (config, backend) = crate::demo::build_batch_fixture().unwrap();
    let (handle, desk) = crate::desk::cache_tests::open_with(cx, config, backend, Duration::ZERO);
    wait_for_first_snapshot(cx, &desk);
    frame(cx, handle, |window, cx| desk.update(cx, |desk, cx| open_pr(desk, 5, window, cx)));
    settle(cx, handle);
    let (release, pause) = smol::channel::bounded(1);
    frame(cx, handle, |window, cx| {
        desk.update(cx, |desk, _| desk.menus.pause_local_reply = Some(pause));
        window.click("diff-fetch", cx);
        desk.update(cx, |desk, cx| {
            assert!(desk.fetching_changes());
            open_pr(desk, 7, window, cx);
            assert!(!desk.fetching_changes());
        });
    });
    settle(cx, handle);
    cx.executor().advance_clock(Duration::from_millis(300));
    cx.run_until_parked();
    let revision = frame(cx, handle, |window, cx| {
        assert_eq!(window.find("footer-open-activity").label(), Some("Fetch PR #5 · shop"));
        let desk = desk.read(cx);
        desk.check_git_activities();
        desk.changes.revision
    });
    release.try_send(()).unwrap();
    settle(cx, handle);
    frame(cx, handle, |window, cx| {
        let desk = desk.read(cx);
        assert_eq!(desk.changes.scope.as_ref().unwrap().pr_id, Some(7));
        assert_eq!(desk.changes.revision, revision);
        assert!(desk.activities().next().is_none());
        assert!(window.try_find("footer-open-activity").is_none());
    });
}

#[gpui_kit::test]
fn fetched_refs_reload_the_pull_request_that_is_still_open(cx: &mut TestAppContext) {
    let (config, backend) = crate::demo::build_batch_fixture().unwrap();
    let (handle, desk) = crate::desk::cache_tests::open_with(cx, config, backend, Duration::ZERO);
    wait_for_first_snapshot(cx, &desk);
    frame(cx, handle, |window, cx| desk.update(cx, |desk, cx| open_pr(desk, 5, window, cx)));
    settle(cx, handle);
    frame(cx, handle, |window, cx| window.click("diff-fetch", cx));
    settle(cx, handle);
    frame(cx, handle, |window, cx| {
        let desk = desk.read(cx);
        let scope = desk.changes.scope.as_ref().unwrap();
        assert_eq!(scope.pr_id, Some(5));
        assert!(matches!(&scope.source, Scope::Pr {source, target} if source.starts_with("origin/") && target.starts_with("origin/")));
        assert!(desk.changes.current.is_some());
        assert!(window.try_find("diff-fetch").is_none());
        assert!(desk.activities().next().is_none());
    });
}

#[gpui_kit::test]
fn queued_pr_fetch_waits_for_the_repository_and_keeps_the_requesting_desk(cx: &mut TestAppContext) {
    use crate::{
        demo::{PAY, SHOP},
        desk::menus::activity::ActivityState,
        model::git_logs::GitStatus,
    };
    let (handle, desk, _, _) = demo(cx);
    let (release, pause) = smol::channel::bounded(1);
    frame(cx, handle, |window, cx| {
        desk.update(cx, |desk, cx| {
            open_pr(desk, 7, window, cx);
            desk.menus.pause_local_reply = Some(pause);
            desk.enqueue_local_task(
                LocalAction::new(Target::Repo { repo: REPO.into() }, Lane::Repo(REPO.into()), "test.block", "Holding Repository"),
                |_, _| Ok(|| Ok(())),
                |_, _, _, _| {},
                window,
                cx,
            );
            desk.fetch_changes(window, cx);
            desk.fetch_changes(window, cx);
        })
    });
    settle(cx, handle);
    frame(cx, handle, |window, cx| {
        desk.update(cx, |desk, cx| {
            let rows = desk.activities().collect::<Vec<_>>();
            assert_eq!(rows.len(), 2);
            assert_eq!(rows[1].state, ActivityState::Queued);
            assert_eq!(rows[1].label, "Fetch PR #7");
            assert!(desk.session.as_ref().unwrap().backend.git.logs.list(SHOP, false).visible.is_empty());
            desk.switch_desk(PAY, window, cx);
        })
    });
    release.try_send(()).unwrap();
    settle(cx, handle);
    cx.read(|cx| {
        let desk = desk.read(cx);
        let logs = &desk.session.as_ref().unwrap().backend.git.logs;
        let runs = logs.list(SHOP, false).visible;
        assert_eq!(runs.len(), 1);
        assert!(runs[0].command.starts_with("git fetch -- origin "));
        assert_eq!(runs[0].status, GitStatus::Exit(0));
        assert!(logs.list(PAY, false).visible.is_empty());
        assert!(desk.activities().next().is_none());
    });
}

#[gpui_kit::test]
fn pr_fetch_deduplicates_only_the_same_desk_and_scope(cx: &mut TestAppContext) {
    use crate::{
        demo::{PAY, SHOP},
        desk::menus::activity::ActivityState,
    };
    let (mut config, backend) = crate::demo::build_batch_fixture().unwrap();
    config.desks.iter_mut().find(|desk| desk.name == PAY).unwrap().repos.push(REPO.into());
    let (handle, desk) = crate::desk::cache_tests::open_with(cx, config, backend, Duration::ZERO);
    wait_for_first_snapshot(cx, &desk);
    let (release, pause) = smol::channel::bounded(1);
    frame(cx, handle, |window, cx| {
        desk.update(cx, |desk, cx| {
            open_pr(desk, 5, window, cx);
            desk.menus.pause_local_reply = Some(pause);
            desk.fetch_changes(window, cx);
            desk.fetch_changes(window, cx);
            assert_eq!(desk.activities().count(), 1);
            let data = Arc::make_mut(&mut desk.snapshot).repos.iter_mut().find(|repo| repo.id == REPO).unwrap();
            let pr = data.prs.iter_mut().find(|pr| pr.id == 5).unwrap();
            pr.target = if pr.target == "dev" { "main" } else { "dev" }.into();
            open_pr(desk, 5, window, cx);
            assert!(!desk.fetching_changes(), "new target branch must allow a fetch");
            desk.fetch_changes(window, cx);
            desk.fetch_changes(window, cx);
            assert!(desk.fetching_changes());
            assert_eq!(desk.activities().count(), 2);
            let scope = desk.changes.scope.clone().unwrap();
            desk.switch_desk(PAY, window, cx);
            desk.open_changes(scope, None, window, cx);
            assert!(!desk.fetching_changes(), "same Repository in another Desk must allow a fetch");
            desk.fetch_changes(window, cx);
            desk.fetch_changes(window, cx);
            let rows = desk.activities().collect::<Vec<_>>();
            assert_eq!(rows.len(), 3);
            assert!(rows[1..].iter().all(|row| row.state == ActivityState::Queued));
        })
    });
    settle(cx, handle);
    release.try_send(()).unwrap();
    settle(cx, handle);
    cx.read(|cx| {
        let desk = desk.read(cx);
        let logs = &desk.session.as_ref().unwrap().backend.git.logs;
        let shop = logs.list(SHOP, false).visible;
        assert_eq!(shop.len(), 2);
        assert_ne!(shop[0].command, shop[1].command);
        assert_eq!(logs.list(PAY, false).visible.len(), 1);
        assert!(!desk.fetching_changes());
        assert!(desk.changes.current.is_some());
    });
}

#[gpui_kit::test]
fn a_file_far_below_the_viewport_is_not_read(cx: &mut TestAppContext) {
    const FILE_COUNT: usize = 40;
    let (handle, _, runner, dir) = demo(cx);
    for n in 0..FILE_COUNT {
        std::fs::write(dir.join(format!("lazy-{n:02}.txt")), format!("content for file {n:02}\n")).unwrap();
    }
    runner.run(&git::git(&dir).args(["add", "--", "."])).unwrap().ok().unwrap();
    cx.simulate_window_resize(handle, size(px(1560.), px(640.)));
    show_mail(cx, handle);
    let read = |path: &str| runner.commands().iter().any(|cmd| cmd.args.iter().any(|arg| arg == "--patch") && cmd.args.last().is_some_and(|arg| arg == path));
    assert!(read("lazy-00.txt"));
    assert!(!read("lazy-39.txt"));
    // Expanding the first batch of visible patches increases the scroll extent.
    // Keep scrolling until the final file actually enters the viewport.
    for _ in 0..FILE_COUNT {
        frame(cx, handle, |window, cx| window.scroll("diff-view", ScrollDelta::Pixels(point(px(0.), px(-8000.))), cx));
        settle(cx, handle);
        if read("lazy-39.txt") {
            break;
        }
    }
    assert!(read("lazy-39.txt"));
}

#[gpui_kit::test]
fn new_files_are_visible_until_the_user_resizes_the_file_list(cx: &mut TestAppContext) {
    let (handle, desk, _, dir) = demo(cx);
    show_mail(cx, handle);
    let change_dir = |cx: &mut TestAppContext, path: &str| {
        std::fs::write(dir.join(path), "new file\n").unwrap();
        frame(cx, handle, |window, cx| desk.update(cx, |desk, cx| desk.refresh_activated_detail(window, cx)));
        settle(cx, handle);
    };
    let height = |cx: &mut TestAppContext| frame(cx, handle, |window, _| window.find("detail-files").bounds().size.height);
    assert_eq!(height(cx), px(96.));
    change_dir(cx, "visible.txt");
    assert_eq!(height(cx), px(120.), "the staged file must not scroll away when an unstaged file appears");
    frame(cx, handle, |window, cx| {
        let list = window.find("detail-files").bounds();
        let seam = point(list.center().x, window.find("Commits").bounds().top() - px(4.));
        window.drag(seam, point(seam.x, seam.y - px(30.)), cx);
    });
    settle(cx, handle);
    let resized = height(cx);
    assert!(resized < px(120.));
    change_dir(cx, "also-new.txt");
    assert_eq!(height(cx), resized, "preserve the user's split");
}

#[gpui_kit::test]
fn a_changed_draft_reloads_without_a_blank_frame(cx: &mut TestAppContext) {
    let (handle, desk, _, dir) = demo(cx);
    show_mail(cx, handle);
    std::fs::write(dir.join("README.md"), "# shop\n\nUpdated while Changes was open.\n").unwrap();
    frame(cx, handle, |window, cx| {
        desk.update(cx, |desk, cx| desk.reload_visible_changes(window, cx));
        window.render_frame(cx);
        assert_source(window, "This is the shop worktree.");
    });
    settle(cx, handle);
    frame(cx, handle, |window, _| {
        assert_source(window, "Updated while Changes was open.");
        assert_eq!(window.find("diff-file-README.md").selected(), Some(true));
    });
}

#[gpui_kit::test]
fn changes_idle_does_not_read_again(cx: &mut TestAppContext) {
    let (handle, _, runner, _) = demo(cx);
    show_mail(cx, handle);
    let commands = runner.commands().len();
    cx.executor().advance_clock(Duration::from_secs(2));
    settle(cx, handle);
    assert_eq!(runner.commands().len(), commands);
}
