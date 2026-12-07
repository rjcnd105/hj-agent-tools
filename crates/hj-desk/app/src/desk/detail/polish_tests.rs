use super::*;
use crate::{
    demo::MAIL,
    tests::{open_demo, wait_for_first_snapshot},
};
use gpui_kit::{AnyWindowHandle, TestAppContext, test::TestWindowExt as _};
use hj_desk_core::ticket::TicketKey;

fn open(cx: &mut TestAppContext) -> (AnyWindowHandle, Entity<HjDesk>) {
    let (handle, desk) = open_demo(cx);
    wait_for_first_snapshot(cx, &desk);
    (handle, desk)
}

fn select(cx: &mut TestAppContext, handle: AnyWindowHandle, desk: &Entity<HjDesk>, selection: Selection) {
    cx.update_window(handle, |_, window, cx| {
        desk.update(cx, |this, cx| {
            this.ui.selected = Some(selection);
            this.reload_detail(window, cx);
        })
    })
    .unwrap();
    cx.run_until_parked();
}

fn in_shop(kind: SelectionKind, name: impl Into<String>) -> Selection {
    Selection::InRepo { repo: "shop".into(), kind, name: name.into() }
}

#[gpui_kit::test]
fn polish_commit_uses_short_sha_local_time_and_badged_files_without_a_self_row(cx: &mut TestAppContext) {
    let (handle, desk) = open(cx);
    let sha = cx.read(|cx| desk.read(cx).snapshot.item("shop", MAIL).unwrap().local.as_ref().unwrap().sha.clone());
    select(cx, handle, &desk, in_shop(SelectionKind::Commit, sha.clone()));
    let parent = cx
        .update_window(handle, |_, window, cx| {
            let (parent, date) = {
                let this = desk.read(cx);
                let commit = &this.detail.git().unwrap().work.commits[0];
                (commit.parents[0].clone(), format!("{} · {}", model::ago(this.snapshot_time(), commit.authored_at), time::local_day_clock(commit.authored_at)))
            };
            // The demo tip really changes reset.ts. Include the other three change
            // kinds in this rendered-row exercise; core tests pin Git's -z records.
            desk.update(cx, |this, cx| {
                let files = this.detail.expanded_files.as_mut().unwrap().as_mut().unwrap();
                assert!(files.iter().any(|file| file.path == "src/reset.ts" && file.change == Change::Modified));
                files.extend([
                    git::CommitFile { path: "added.rs".into(), change: Change::Added },
                    git::CommitFile { path: "deleted.rs".into(), change: Change::Deleted },
                    git::CommitFile { path: "renamed.rs".into(), change: Change::Renamed },
                ]);
                this.detail.sync_commit_rows();
                cx.notify();
            });
            window.render_frame(cx);
            assert_eq!(window.find("detail-title").label(), Some(short_sha(&sha)));
            assert_eq!(window.find("detail-commit-time").label(), Some(date.as_str()));
            assert!(window.try_find(format!("detail-commit-{sha}")).is_none());
            assert!(window.within("detail-pane").try_find("Commits").is_none());
            window.find("Changed files");
            for (path, code) in [("src/reset.ts", "M"), ("added.rs", "A"), ("deleted.rs", "D"), ("renamed.rs", "R")] {
                let row = window.within(format!("detail-commit-file-{sha}-{path}"));
                assert_eq!(row.find("detail-commit-file-status").label(), Some(code));
            }
            assert_eq!(window.find(("detail-commit-parent", 0usize)).label(), Some(short_sha(&parent)));
            window.click("detail-copy-sha", cx);
            parent
        })
        .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        let runner = desk.read(cx).session.as_ref().unwrap().backend.demo_runner.as_ref().unwrap();
        let commands = runner.commands();
        let copy = commands.iter().find(|cmd| cmd.program == "pbcopy").expect("click dispatches the canonical copy action");
        assert_eq!(copy.stdin.as_deref(), Some(sha.as_str()));
        window.render_frame(cx);
        window.click(("detail-commit-parent", 0usize), cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(desk.read(cx).ui.selected, Some(in_shop(SelectionKind::Commit, parent.clone())));
        assert_eq!(window.find("detail-title").label(), Some(short_sha(&parent)));
        assert_eq!(window.find(format!("graph-commit-{parent}")).selected(), Some(true));
    })
    .unwrap();
}

#[gpui_kit::test]
fn polish_pr_has_compact_aligned_sections_and_existing_inline_actions(cx: &mut TestAppContext) {
    let (handle, desk) = open(cx);
    select(cx, handle, &desk, in_shop(SelectionKind::PullRequest, "7"));
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let detail = window.within("detail-pr-scroll");
        let chip = detail.find("detail-pr-status-chip").bounds();
        let title = detail.find("detail-pr-title").bounds();
        assert_eq!(chip.size.height, px(15.));
        assert_eq!(chip.left(), title.left());
        for section in ["Reviewers", "Linked Tickets", "Description"] {
            assert_eq!(detail.find(section).bounds().left(), title.left());
        }
        let description = desk.read(cx).detail.pr_description.as_ref().unwrap();
        assert_eq!(detail.find(("input", description.entity_id())).bounds().left() + Size::Small.input_px(), title.left());
        let open = detail.find("detail-pr-open");
        assert_eq!(open.label(), Some("Open in browser"));
        assert_eq!(open.bounds().size, size(px(24.), px(24.)));
        for control in ["detail-pr-approve", "detail-pr-merge"] {
            let button = detail.find(control);
            assert_eq!(button.bounds().size.height, px(24.));
            assert_ne!(button.disabled(), Some(true));
        }
        window.click("detail-pr-approve", cx);
        assert_eq!(desk.read(cx).menus.last_request.as_ref().unwrap().id, "pr.approve");
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.click("detail-pr-merge", cx);
        assert_eq!(desk.read(cx).menus.last_request.as_ref().unwrap().id, "pr.merge:merge");
    })
    .unwrap();
    // Use the demo Snapshot, not a live Forge, for terminal PR states.
    for state in [PrState::Merged, PrState::Declined] {
        cx.update_window(handle, |_, window, cx| {
            desk.update(cx, |this, cx| {
                Arc::make_mut(&mut this.snapshot)
                    .repos
                    .iter_mut()
                    .find(|repo| repo.id == "shop")
                    .unwrap()
                    .prs
                    .iter_mut()
                    .find(|pr| pr.id == 7)
                    .unwrap()
                    .state = state;
                this.reload_detail(window, cx);
            })
        })
        .unwrap();
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find("detail-pr-approve").disabled(), Some(true));
            assert_eq!(window.find("detail-pr-merge").disabled(), Some(true));
            assert_ne!(window.find("detail-pr-open").disabled(), Some(true));
        })
        .unwrap();
    }
}

#[gpui_kit::test]
fn polish_ticket_and_commit_forms_use_compact_controls(cx: &mut TestAppContext) {
    let (handle, desk) = open(cx);
    select(cx, handle, &desk, Selection::Ticket(TicketKey::parse("ABC-136").unwrap()));
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("detail-ticket-status-pill").bounds().size.height, px(15.));
        assert_eq!(window.find("detail-ticket-status-chip").bounds().size.height, px(24.));
        assert_eq!(window.find("detail-comment-submit").bounds().size.height, px(24.));
        window.within("detail-comment-input").find_by_label("Add a comment");
    })
    .unwrap();
    select(cx, handle, &desk, in_shop(SelectionKind::Local, MAIL));
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("detail-summary-input").bounds().size.height, px(24.));
        assert_eq!(window.find("detail-generate").bounds().size.height, px(24.));
        assert_eq!(window.find("detail-commit-submit").bounds().size.height, px(24.));
        window.within("detail-body-input").find_by_label("Commit description");
    })
    .unwrap();
}

#[gpui_kit::test]
fn polish_agent_tail_is_event_driven_and_a_late_result_cannot_replace_a_ticket(cx: &mut TestAppContext) {
    let (handle, desk) = open(cx);
    let runner = cx.read(|cx| desk.read(cx).session.as_ref().unwrap().backend.demo_runner.as_ref().unwrap().clone());
    let screen = (1..=25).map(|n| format!("line {n}\n┌──┐\n")).collect::<String>();
    cx.run_until_parked(); // Needs You may have read the initial blocked Agent independently.
    let reads = || runner.commands().iter().filter(|cmd| cmd.argv() == ["hc", "read", "--", "demo-agent"]).count();
    let baseline = reads();
    runner.set_terminal_screen("demo-agent", screen);
    let agent = in_shop(SelectionKind::Agent, "demo-agent");
    select(cx, handle, &desk, agent.clone());
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let pane = window.within("detail-pane");
        assert!(pane.try_find_by_label("No additional details").is_none());
        assert_eq!(pane.find("detail-agent-status").label(), Some("Blocked"));
        assert_eq!(pane.find(("detail-agent-line", 0usize)).label(), Some("line 6"));
        assert_eq!(pane.find(("detail-agent-line", 19usize)).label(), Some("line 25"));
        assert!(pane.try_find(("detail-agent-line", 20usize)).is_none());
        pane.find_by_label("Go to agent");
        pane.find_by_label("Reply in one line");
    })
    .unwrap();
    let count = reads();
    assert_eq!(count, baseline + 1);
    cx.executor().advance_clock(std::time::Duration::from_secs(8));
    cx.run_until_parked();
    assert_eq!(reads(), count, "waiting must not poll the terminal");
    runner.set_terminal_screen("demo-agent", "question at the next turn".into());
    cx.update_window(handle, |_, window, cx| {
        desk.update(cx, |this, cx| {
            let mut terminals = this.snapshot.terminals.clone();
            terminals.iter_mut().find(|term| term.address == "demo-agent").unwrap().turn = Some(2);
            let spaces = this.snapshot.herdr_spaces.clone();
            this.apply_herdr(&terminals, &spaces, None, window, cx);
        })
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find(("detail-agent-line", 0usize)).label(), Some("question at the next turn"));
    })
    .unwrap();
    let ticket = Selection::Ticket(TicketKey::parse("ABC-136").unwrap());
    select(cx, handle, &desk, ticket.clone());
    cx.update_window(handle, |_, window, cx| {
        desk.update(cx, |this, cx| this.present_detail(agent, Ok(Content::Agent(Some(Arc::from(["stale".to_owned()])))), window, cx));
        window.render_frame(cx);
        assert_eq!(desk.read(cx).ui.selected, Some(ticket));
        assert_eq!(window.find("detail-title").label(), Some("ABC-136"));
        assert!(window.try_find("detail-agent-tail").is_none());
    })
    .unwrap();
}

#[gpui_kit::test]
fn polish_agent_reply_rechecks_the_screen_and_only_sends_after_review(cx: &mut TestAppContext) {
    let (handle, desk) = open(cx);
    let runner = cx.read(|cx| desk.read(cx).session.as_ref().unwrap().backend.demo_runner.as_ref().unwrap().clone());
    runner.set_terminal_screen("demo-agent", "Question A".into());
    select(cx, handle, &desk, in_shop(SelectionKind::Agent, "demo-agent"));
    runner.set_terminal_screen("demo-agent", "Question B".into());
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.click("detail-agent-reply", cx);
        window.input("private reply text", cx);
        window.click("detail-agent-reply-send", cx);
    })
    .unwrap();
    cx.run_until_parked();
    let sends = || runner.commands().into_iter().filter(|cmd| cmd.program == "hc" && cmd.args.first().is_some_and(|part| part == "send")).collect::<Vec<_>>();
    assert!(sends().is_empty());
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find(("detail-agent-line", 0usize)).label(), Some("Question B"));
        assert_eq!(window.find("detail-agent-reply-note").label(), Some("The terminal changed. Check it and send again."));
        let reply = window.within("detail-agent-reply").find_by_label("Reply in one line");
        assert_eq!(reply.value(), Some("private reply text"));
        window.click("detail-agent-reply-send", cx);
    })
    .unwrap();
    cx.run_until_parked();
    let sends = sends();
    assert_eq!(sends.len(), 1);
    assert_eq!(sends[0].argv(), ["hc", "send", "--force", "--", "demo-agent", "private reply text"]);
    assert_eq!(sends[0].display(), "reply to demo-agent");
}
