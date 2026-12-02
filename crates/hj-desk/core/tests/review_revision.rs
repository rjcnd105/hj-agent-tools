use hj_desk_core::diff::{self, Rev, Scope};
use hj_desk_core::run::{BoundedOutput, Cmd, Output, Runner, StdoutLimit, System};
use hj_desk_core::{exec, herdr, packet, review};
use std::{fs, path::Path, process::Command, sync::Mutex};
use tempfile::TempDir;

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git").current_dir(dir).args(args).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

#[test]
fn digest_tracks_equal_stat_contents_and_base_for_draft_and_compare() {
    let tmp = TempDir::new().unwrap();
    let dir = tmp.path();
    git(dir, &["init", "-q"]);
    git(dir, &["config", "user.email", "test@example.test"]);
    git(dir, &["config", "user.name", "test"]);
    fs::write(dir.join("tracked"), "base\n").unwrap();
    git(dir, &["add", "."]);
    git(dir, &["commit", "-qm", "base"]);
    let base = git(dir, &["rev-parse", "HEAD"]);
    fs::write(dir.join("tracked"), "aaaa\n").unwrap();
    fs::write(dir.join("new"), "1111\n").unwrap();
    for scope in [Scope::Draft { dir: dir.into() }, Scope::Compare { old: Rev::Sha(base.clone()), new: Rev::Worktree(dir.into()) }] {
        let digest = || {
            let changes = diff::changes(&System, dir, &scope).unwrap();
            diff::worktree_review_digest(&System, dir, &changes).unwrap().unwrap()
        };
        let first = digest();
        fs::write(dir.join("tracked"), "bbbb\n").unwrap();
        assert_ne!(first, digest());
        let second = digest();
        fs::write(dir.join("new"), "2222\n").unwrap();
        assert_ne!(second, digest());
        fs::write(dir.join("tracked"), "aaaa\n").unwrap();
        fs::write(dir.join("new"), "1111\n").unwrap();
    }
    git(dir, &["add", "tracked"]);
    git(dir, &["commit", "-qm", "second"]);
    let second_base = git(dir, &["rev-parse", "HEAD"]);
    fs::write(dir.join("tracked"), "cccc\n").unwrap();
    let digest_for = |sha: String| {
        let scope = Scope::Compare { old: Rev::Sha(sha), new: Rev::Worktree(dir.into()) };
        let changes = diff::changes(&System, dir, &scope).unwrap();
        diff::worktree_review_digest(&System, dir, &changes).unwrap().unwrap()
    };
    assert_ne!(digest_for(base), digest_for(second_base));
}

#[derive(Default)]
struct LaunchRunner(Mutex<Vec<Cmd>>, Mutex<Option<std::path::PathBuf>>);
impl Runner for LaunchRunner {
    fn run(&self, cmd: &Cmd) -> anyhow::Result<Output> {
        if cmd.program == "git" {
            return System.run(cmd);
        }
        self.0.lock().unwrap().push(cmd.clone());
        let stdout = match cmd.program.as_str() {
            "herdr-app" => "{\"spaces\":[]}",
            "hc" => "{\"address\":\"t-test\"}",
            other => panic!("unexpected {other}"),
        };
        Ok(Output { code: 0, stdout: stdout.into(), stderr: String::new() })
    }
    fn run_bounded(&self, cmd: &Cmd, limit: StdoutLimit) -> anyhow::Result<BoundedOutput> {
        let result = System.run_bounded(cmd, limit)?;
        if cmd.args.iter().any(|arg| arg == "--patch")
            && let Some(path) = self.1.lock().unwrap().take()
        {
            fs::write(path, "raced\n").unwrap();
        }
        Ok(result)
    }
}

#[test]
fn large_worktree_review_fallback_uses_resolved_base_and_includes_untracked() {
    let tmp = TempDir::new().unwrap();
    let dir = tmp.path().join("repo with a ' quote");
    fs::create_dir(&dir).unwrap();
    let dir = dir.canonicalize().unwrap();
    git(&dir, &["init", "-q"]);
    git(&dir, &["config", "user.email", "test@example.test"]);
    git(&dir, &["config", "user.name", "test"]);
    fs::write(dir.join("tracked"), "old\n").unwrap();
    git(&dir, &["add", "."]);
    git(&dir, &["commit", "-qm", "base"]);
    let base = git(&dir, &["rev-parse", "HEAD"]);
    fs::write(dir.join("tracked"), "middle\n").unwrap();
    git(&dir, &["commit", "-qam", "head"]);
    fs::write(dir.join("tracked"), "changed\n".repeat(300_000)).unwrap();
    fs::write(dir.join("new file"), "untracked marker\n").unwrap();
    let agent = herdr::AgentSpec { name: "agent".into(), argv: vec!["agent".into()], oneshot: vec![], view_limit: Default::default() };
    let context = packet::RepoContext { forge: None, trackers: vec![] };
    for (id, scope) in
        [("draft", Scope::Draft { dir: dir.clone() }), ("compare", Scope::Compare { old: Rev::Sha(base.clone()), new: Rev::Worktree(dir.clone()) })]
    {
        let runner = LaunchRunner::default();
        let mut record = review::Review::queued(
            id.into(),
            review::Subject { repo: "repo".into(), scope: review::ScopeKey::Draft(dir.clone()) },
            review::Revision { base_sha: None, head_sha: None, draft_digest: None },
            id.into(),
            "agent".into(),
            0,
        );
        let state = tmp.path().join("state");
        exec::launch_review(
            &runner,
            &mut record,
            exec::ReviewLaunch {
                root: &dir,
                state_dir: &state,
                scope: &scope,
                fetch: None,
                agent: &agent,
                item: None,
                tickets: &[],
                context: &context,
                commit_after_review: false,
            },
        )
        .unwrap();
        let patch = fs::read_to_string(state.join("review").join(id).join(review::PATCH_FILE)).unwrap();
        assert!(patch.contains("Patch too large"));
        let cmds = runner.0.lock().unwrap();
        let cmd = cmds.iter().find(|cmd| cmd.program == "hc").unwrap();
        let task = cmd.args.last().unwrap();
        let fallback = task.split("\nOr: ").nth(1).unwrap().split('\n').next().unwrap();
        assert_eq!(fallback, format!("sh ./{}", review::WORKTREE_PATCH_SCRIPT));
        let review_dir = state.join("review").join(id);
        let script = fs::read_to_string(review_dir.join(review::WORKTREE_PATCH_SCRIPT)).unwrap();
        assert!(script.contains(record.revision.base_sha.as_deref().unwrap()));
        let output = Command::new("sh").arg("-c").arg(fallback).current_dir(&review_dir).output().unwrap();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        let text = String::from_utf8(output.stdout).unwrap();
        assert!(text.contains("untracked marker"));
        assert!(text.contains(if id == "draft" { "-middle" } else { "-old" }));
        assert!(record.revision.draft_digest.as_deref().unwrap().starts_with("review-v2:"));
    }
    let runner = LaunchRunner::default();
    *runner.1.lock().unwrap() = Some(dir.join("tracked"));
    let mut record = review::Review::queued(
        "race".into(),
        review::Subject { repo: "repo".into(), scope: review::ScopeKey::Draft(dir.clone()) },
        review::Revision { base_sha: None, head_sha: None, draft_digest: None },
        "race".into(),
        "agent".into(),
        0,
    );
    let state = tmp.path().join("state");
    let scope = Scope::Draft { dir: dir.clone() };
    let err = exec::launch_review(
        &runner,
        &mut record,
        exec::ReviewLaunch {
            root: &dir,
            state_dir: &state,
            scope: &scope,
            fetch: None,
            agent: &agent,
            item: None,
            tickets: &[],
            context: &context,
            commit_after_review: false,
        },
    )
    .unwrap_err();
    assert!(err.to_string().contains("changed while preparing"));
    assert!(!state.join("review/race/changes.patch").exists());
    assert!(!runner.0.lock().unwrap().iter().any(|cmd| cmd.program == "hc"));
}
