use hj_desk_core::git::{self, Worktree};
use hj_desk_core::herdr::{self, AgentSpec};
use hj_desk_core::packet::{self, RepoContext};
use hj_desk_core::review::{self, Event, Review, Revision, ScopeKey, State, Subject, Verdict};
use hj_desk_core::run::{Cmd, Output, Runner, System};
use hj_desk_core::ticket::{Ticket, TicketKey};
use hj_desk_core::workitem::WorkItem;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

fn queued(id: &str, at: i64) -> Review {
    Review::queued(
        id.into(),
        Subject { repo: "demo".into(), scope: ScopeKey::Pr(at as u64) },
        Revision { base_sha: Some("a".repeat(40)), head_sha: Some("b".repeat(40)), draft_digest: None },
        format!("PR #{at}"),
        "agent".into(),
        at,
    )
}

fn item() -> WorkItem {
    let branch = "feature/ABC-1-ABC-2-reviews";
    WorkItem {
        repo: "demo".into(),
        branch: branch.into(),
        tickets: ["ABC-1", "ABC-2"].into_iter().map(|key| TicketKey::parse(key).unwrap()).collect(),
        local: None,
        remote: None,
        worktree: Some(Worktree {
            path: PathBuf::from("/scratch/demo-feature"),
            sha: "a".repeat(40),
            branch: Some(branch.into()),
            is_main: false,
            locked: false,
            prunable: false,
        }),
        prs: vec![],
        agents: vec![],
        servers: vec![],
    }
}

#[test]
fn review_task_names_scope_base_head_patch_and_result_and_fits_512() {
    let base = "a".repeat(40);
    let head = "b".repeat(40);
    let cmd = format!("git diff {base} {head} --");
    let folder = Path::new("/Users/hj/.local/state/hj-desk/review/12345678-1234-1234-1234-123456789abc");
    let patch = folder.join(review::PATCH_FILE);
    let result = folder.join(review::RESULT_FILE);
    let label = "PR #42 feature → main";
    let task = packet::review_task(label, Some(&base), Some(&head), &patch, &cmd, &result).unwrap();
    for text in [
        &format!("Scope: {label}\n"),
        &format!("Base: {base}  Head: {head}"),
        &format!("In {}:", folder.display()),
        "Diff: changes.patch",
        &format!("Or: {cmd}\n"),
        "Write only result.md.",
        "Line 1: \"Verdict: ok\" or \"Verdict: findings\".",
        "Never comment on, approve, or change a pull request, a Ticket, or a chat.",
    ] {
        assert!(task.contains(text), "missing {text}");
    }
    assert!(task.chars().count() < 512);
    let long = packet::review_task(&"리뷰".repeat(300), None, None, &patch, "git diff HEAD --", &result).unwrap();
    assert_eq!(long.chars().count(), 511);
    assert!(long.contains("Base: HEAD  Head: worktree"));
    assert!(long.contains("git diff HEAD --") && long.contains("result.md"));
    assert!(packet::review_task("Draft", None, None, &patch, &"x".repeat(512), &result).is_err());
}

#[test]
fn packet_for_a_review_keeps_ticket_context_and_stays_under_4096() {
    let tickets: Vec<Ticket> = [("ABC-1", "First review ticket"), ("ABC-2", "Second review ticket")]
        .into_iter()
        .map(|(key, title)| Ticket { description: "설명".repeat(1200).into(), ..hj_desk_core::fixture::ticket(key, title, "Open", None) })
        .collect();
    let repo = RepoContext { forge: None, trackers: vec!["acli (Jira)"] };
    let item = item();
    let task = packet::review_task("Draft", None, None, Path::new("/r/changes.patch"), "git diff HEAD --", Path::new("/r/result.md")).unwrap();
    let message = packet::review_packet(&tickets, Some(&item), "demo", &repo, &task).unwrap();
    let (context, text) = message.split_once("\nRequested task:\n").unwrap();
    assert_eq!(context, packet::context_packet(&tickets, &item, &repo));
    assert_eq!(text, task);
    for expected in
        ["ABC-1: First review ticket [Open]", "ABC-2: Second review ticket [Open]", "ABC-1 description excerpt:", "ABC-2 description excerpt:", "설명"]
    {
        assert!(context.contains(expected), "missing {expected}");
    }
    assert!(message.len() < 4096);
    let no_work_item = packet::review_packet(&tickets, None, "demo", &repo, &task).unwrap();
    assert!(no_work_item.starts_with("Repository: demo\nTools: tracker — acli (Jira); forge — none configured\n"));
    assert!(!no_work_item.contains("ABC-1") && !no_work_item.contains("Worktree:"));
}

#[test]
fn fourth_review_waits_until_one_of_three_finishes() {
    let mut reviews = [queued("fourth", 4), queued("second", 2), queued("first", 1), queued("third", 3)];
    assert_eq!(review::MAX_RUNNING, 3);
    for expected in ["first", "second", "third"] {
        let next = review::next_to_start(&reviews).unwrap();
        assert_eq!(reviews[next].id, expected);
        review::apply_event(&mut reviews[next], Event::Starting, 5);
    }
    assert_eq!(review::next_to_start(&reviews), None);
    review::apply_event(&mut reviews[2], Event::Status { from: Some("working"), to: Some("blocked"), result: None }, 6);
    assert_eq!(review::next_to_start(&reviews), None);
    review::apply_event(&mut reviews[1], Event::TerminalGone { result: Some("Verdict: ok") }, 7);
    assert_eq!(review::next_to_start(&reviews).map(|n| reviews[n].id.as_str()), Some("fourth"));
}

#[test]
fn events_move_a_review_through_running_waiting_done_and_failed() {
    let mut review = queued("r1", 1);
    review::apply_event(&mut review, Event::TerminalAppeared("t1"), 2);
    assert_eq!(review.state, State::Running { waiting: false });
    assert_eq!(review.started_at, Some(2));
    assert_eq!(review.terminal.as_deref(), Some("t1"));
    for status in ["idle", "blocked", "done"] {
        let mut waiting = review.clone();
        review::apply_event(&mut waiting, Event::Status { from: None, to: Some(status), result: Some("Verdict: ok") }, 3);
        assert_eq!(waiting.state, State::Running { waiting: false });
        review::apply_event(&mut waiting, Event::Status { from: Some("working"), to: Some(status), result: None }, 3);
        assert_eq!(waiting.state, State::Running { waiting: true });
        review::apply_event(&mut waiting, Event::Status { from: Some(status), to: Some("working"), result: None }, 4);
        assert_eq!(waiting.state, State::Running { waiting: false });
        review::apply_event(&mut waiting, Event::Status { from: Some("working"), to: Some(status), result: Some("Verdict: ok\n# Report") }, 5);
        assert_eq!(waiting.state, State::Done { verdict: Verdict::Ok });
        assert_eq!(waiting.finished_at, Some(5));
        review::apply_event(&mut waiting, Event::TerminalGone { result: None }, 6);
        assert_eq!(waiting.state, State::Done { verdict: Verdict::Ok });
        assert!(waiting.terminal.is_none());
    }
    for (result, state) in [
        (Some("Verdict: findings"), State::Done { verdict: Verdict::Findings }),
        (None, State::Failed { reason: "The agent stopped without writing a review".into() }),
    ] {
        let mut review = review.clone();
        review::apply_event(&mut review, Event::TerminalGone { result }, 7);
        assert_eq!(review.state, state);
        assert_eq!(review.finished_at, Some(7));
        assert!(review.terminal.is_none());
    }
    review::apply_event(&mut review, Event::StartFailed("failed to launch\nlong detail"), 8);
    assert_eq!(review.state, State::Failed { reason: "failed to launch".into() });
    let mut cancelled = queued("cancelled", 1);
    review::apply_event(&mut cancelled, Event::Cancel, 9);
    assert_eq!(cancelled.state, State::Cancelled);
    assert_eq!(review::next_to_start(&[cancelled]), None);
}

#[test]
fn verdict_is_ok_or_findings_and_anything_else_is_findings() {
    assert_eq!(review::parse_verdict("Verdict: ok\r\n\r\nEverything checked."), Verdict::Ok);
    for result in ["Verdict: findings\n", "", "Verdict: OK", "Verdict: ok now", "\nVerdict: ok", "Looks good."] {
        assert_eq!(review::parse_verdict(result), Verdict::Findings, "{result:?}");
    }
}

#[test]
fn a_moved_draft_or_tip_marks_the_review_outdated() {
    let mut draft = queued("draft", 1);
    draft.subject.scope = ScopeKey::Draft(PathBuf::from("/scratch/demo-feature"));
    draft.revision.head_sha = None;
    draft.revision.draft_digest = Some("before".into());
    let mut moved = draft.clone();
    moved.revision.draft_digest = Some("after".into());
    assert_eq!(draft.subject, moved.subject);
    assert!(draft.outdated(&moved.revision));
    assert!(!draft.outdated(&draft.revision));
    for scope in [ScopeKey::Branch { tip_ref: "feature/ABC-1".into(), base_ref: "main".into() }, ScopeKey::Pr(1)] {
        let mut review = queued("ref", 2);
        review.subject.scope = scope;
        let mut current = review.revision.clone();
        current.head_sha = Some("c".repeat(40));
        assert!(review.outdated(&current));
        assert!(!review.outdated(&review.revision));
    }
}

#[test]
fn review_worktree_lives_under_the_state_dir_and_is_removed_with_its_last_review() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    let state = dir.path().join("state");
    let git = |args: &[&str]| {
        let cmd = Cmd::new("git").args(args.iter().copied()).env("GIT_CONFIG_GLOBAL", "/dev/null").env("GIT_CONFIG_NOSYSTEM", "1");
        System.run(&cmd).unwrap().ok().unwrap()
    };
    git(&["-c", "init.templateDir=", "init", "-q", "-b", "main", repo.to_str().unwrap()]);
    git(&[
        "-C",
        repo.to_str().unwrap(),
        "-c",
        "user.name=Fixture",
        "-c",
        "user.email=fixture@example.test",
        "-c",
        "commit.gpgsign=false",
        "commit",
        "--allow-empty",
        "-qm",
        "first",
    ]);
    let sha = git(&["-C", repo.to_str().unwrap(), "rev-parse", "HEAD"]).trim().to_owned();
    let folder = review::worktree_path(&state, "demo", &sha).unwrap();
    assert_eq!(folder, state.join("review").join("demo").join(&sha[..7]));
    assert!(review::worktree_path(&state, "../bad", &sha).is_err());
    assert!(review::worktree_path(&state, "demo", "--option").is_err());
    let cmd = review::add_worktree_cmd(&repo, &state, "demo", &sha).unwrap();
    assert_eq!(
        cmd.argv(),
        ["git", "-C", repo.to_str().unwrap(), "-c", "core.hooksPath=/dev/null", "worktree", "add", "--detach", "--", folder.to_str().unwrap(), &sha],
    );
    System.run(&cmd).unwrap().ok().unwrap();
    assert!(git::worktrees(&System, &repo).unwrap().iter().any(|tree| tree.path == folder.canonicalize().unwrap() && tree.branch.is_none()));
    let mut first = queued("r1", 1);
    first.folder = Some(folder.clone());
    first.owns_worktree = true;
    first.revision.head_sha = Some(sha);
    first.save(&state).unwrap();
    assert!(state.join("review/r1/review.json").is_file());
    assert_eq!(review::load(&state).unwrap(), [first.clone()]);
    let mut second = first.clone();
    second.id = "r2".into();
    assert!(review::remove_worktree_cmds(&repo, &state, &first, &[second]).is_empty());
    first.terminal = Some("t1".into());
    assert!(review::remove_worktree_cmds(&repo, &state, &first, &[]).is_empty());
    first.terminal = None;
    first.owns_worktree = false;
    assert!(review::remove_worktree_cmds(&repo, &state, &first, &[]).is_empty());
    first.owns_worktree = true;
    let commands = review::remove_worktree_cmds(&repo, &state, &first, &[]);
    assert_eq!(commands.len(), 2);
    assert_eq!(commands[0].argv(), ["git", "-C", repo.to_str().unwrap(), "worktree", "remove", "--force", "--", folder.to_str().unwrap()]);
    assert_eq!(commands[1].argv(), ["git", "-C", repo.to_str().unwrap(), "worktree", "prune"]);
    for cmd in commands {
        System.run(&cmd).unwrap().ok().unwrap();
    }
    assert!(!folder.exists());
    let worktrees = git::worktrees(&System, &repo).unwrap();
    assert_eq!(worktrees.len(), 1);
    assert!(worktrees[0].is_main);
}

#[derive(Default)]
struct FakeHerdr {
    seen: Mutex<Vec<Cmd>>,
    fail_label: bool,
}

impl Runner for FakeHerdr {
    fn run(&self, cmd: &Cmd) -> anyhow::Result<Output> {
        self.seen.lock().unwrap().push(cmd.clone());
        let stdout = match cmd.argv().as_slice() {
            ["herdr-app", "ls"] => r#"{"spaces":[{"id":"repo-space","folder":"/scratch/demo"}]}"#,
            ["herdr-app", "do", "tab.new", ..] => r#"{"terminal":"t-tab"}"#,
            ["hc", "label", "--", "t-tab", ..] if self.fail_label => {
                return Ok(Output { code: 1, stdout: String::new(), stderr: "could not attach label".into() });
            }
            ["hc", "label", "--", "t-tab", ..] => "",
            ["hc", "run", "--bg", ..] => r#"{"address":"t-bg"}"#,
            args => panic!("unexpected Herdr command: {args:?}"),
        };
        Ok(Output { code: 0, stdout: stdout.into(), stderr: String::new() })
    }
}

#[test]
fn start_command_carries_the_review_label_and_does_not_focus() {
    let fake = FakeHerdr::default();
    let agent = AgentSpec { name: "agent".into(), argv: vec!["agent-bin".into(), "--safe".into()], oneshot: vec![], view_limit: Default::default() };
    let item = item();
    let roots = || herdr::RepositoryWorktrees { main: Path::new("/scratch/demo"), trees: &[] };
    let worktree = item.worktree_path().unwrap();
    let tab = herdr::start_review(&fake, &agent, roots(), Some(&item), worktree, "r1", "review task").unwrap();
    assert_eq!(tab.address, "t-tab");
    assert!(tab.label_error.is_none());
    let detached = herdr::start_review(&fake, &agent, roots(), Some(&item), Path::new("/state/review/demo/bbbbbbb"), "r2", "review task").unwrap();
    assert_eq!(detached.address, "t-bg");
    assert!(detached.label_error.is_none());
    let seen = fake.seen.into_inner().unwrap();
    assert_eq!(seen.len(), 4);
    let tab: Value = serde_json::from_str(&seen[1].args[2]).unwrap();
    assert_eq!(tab["focus"], false);
    assert_eq!(tab["space"], "repo-space");
    assert_eq!(tab["task"], "review task");
    assert!(seen[2].argv().contains(&"hj-desk.review=r1"));
    assert_eq!(
        seen[3].argv(),
        [
            "hc",
            "run",
            "--bg",
            "--json",
            "--no-parent",
            "--cwd",
            "/state/review/demo/bbbbbbb",
            "--label",
            "hj-desk.review=r2",
            "--label",
            "hj-desk.branch=feature/ABC-1-ABC-2-reviews",
            "--label",
            "hj-desk.tickets=ABC-1,ABC-2",
            "--",
            "agent-bin",
            "--safe",
            "review task",
        ],
    );
}

#[test]
fn a_failed_review_label_keeps_the_started_address_and_queue_slot_until_exit() {
    let fake = FakeHerdr { fail_label: true, ..FakeHerdr::default() };
    let agent = AgentSpec { name: "agent".into(), argv: vec!["agent-bin".into()], oneshot: vec![], view_limit: Default::default() };
    let item = item();
    let mut reviews = [queued("r1", 1), queued("r2", 2), queued("r3", 3), queued("r4", 4)];
    for _ in 0..3 {
        let index = review::next_to_start(&reviews).unwrap();
        review::apply_event(&mut reviews[index], Event::Starting, 5);
    }
    let roots = herdr::RepositoryWorktrees { main: Path::new("/scratch/demo"), trees: &[] };
    let started = herdr::start_review(&fake, &agent, roots, Some(&item), item.worktree_path().unwrap(), &reviews[2].id, "review task").unwrap();
    assert_eq!(started.address, "t-tab");
    assert_eq!(started.label_error.unwrap().to_string(), "could not attach label (exit 1)");
    review::apply_event(&mut reviews[2], Event::TerminalAppeared(&started.address), 6);
    assert_eq!(reviews[2].terminal.as_deref(), Some("t-tab"));
    assert_eq!(reviews[2].state, State::Running { waiting: false });
    assert!(review::next_to_start(&reviews).is_none());
    review::apply_event(&mut reviews[2], Event::TerminalGone { result: None }, 7);
    assert_eq!(review::next_to_start(&reviews), Some(3));
    assert_eq!(fake.seen.into_inner().unwrap().len(), 3);
}
