use super::super::{
    git_logs::{GitLogs, RunScope},
    git_runner::GitRunner,
};
use super::{HookTrace, TARGET};
use hj_desk_core::{
    config::Config,
    run::{Cmd, Runner, System},
};
use std::{
    fs,
    io::{Read as _, Write as _},
    os::unix::{fs::PermissionsExt as _, net::UnixStream},
    path::{Path, PathBuf},
    process::Command,
    sync::Arc,
    thread,
    time::{Duration, Instant},
};
use tempfile::TempDir;

fn git(dir: &Path, args: &[&str]) -> Cmd {
    Cmd::new("git")
        .cwd(dir)
        .clean_env()
        .env("PATH", std::env::var("PATH").unwrap())
        .env("HOME", dir.to_string_lossy())
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .args(["-c", "user.name=Desk", "-c", "user.email=desk@example.invalid", "-c", "commit.gpgsign=false"])
        .args(args.iter().copied())
}

fn repository() -> TempDir {
    let dir = tempfile::tempdir().unwrap();
    for args in [
        &["init", "-q", "--template=", "-b", "main"][..],
        &["commit", "-q", "--allow-empty", "-m", "base"],
        &["init", "-q", "--template=", "--bare", "remote.git"],
    ] {
        System.run(&git(dir.path(), args)).unwrap().ok().unwrap();
    }
    dir
}

fn hook(dir: &Path, name: &str, body: &str) {
    let file = dir.join(".git").join(name);
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(&file, format!("#!/bin/sh\n{body}\n")).unwrap();
    fs::set_permissions(file, fs::Permissions::from_mode(0o700)).unwrap();
}

fn socket(dir: &Path) -> PathBuf {
    let value = fs::read_to_string(dir.join(".git/target")).unwrap();
    PathBuf::from(value.trim().strip_prefix("af_unix:stream:").unwrap())
}

fn runner(logs: &GitLogs) -> GitRunner {
    GitRunner::new(Arc::new(System), &Config::default(), logs.clone()).for_action("Work".into(), 7)
}

fn current(logs: &GitLogs) -> Option<Arc<str>> {
    logs.live().latest(7).and_then(|(_, live)| live.hook.clone())
}

#[test]
fn command_display_omits_the_trace_target_but_preserves_other_environment() {
    let cmd = Cmd::new("git").env("LANG", "C").env("GIT_TRACE2_EVENT", "af_unix:stream:/private/socket").arg("push");
    assert_eq!(cmd.display(), "LANG=C git push");
}

// Trace2 is process-wide. Run only the current test in a short, private TMPDIR
// without touching the environment of other tests or an existing trace target.
fn run_in_trace_process() -> bool {
    const CHILD: &str = "HJ_DESK_TEST_TRACE_CHILD";
    if std::env::var_os(CHILD).is_some() {
        return false;
    }
    let temp = tempfile::tempdir_in("/tmp").unwrap();
    let output = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", thread::current().name().unwrap()])
        .env(CHILD, "1")
        .env_remove(TARGET)
        .env("TMPDIR", temp.path())
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(output.status.success() && stdout.contains("1 passed"), "{stdout}\n{}", String::from_utf8_lossy(&output.stderr));
    true
}

#[test]
fn real_hooks_are_live_ignore_nested_git_and_preserve_output() {
    if run_in_trace_process() {
        return;
    }
    for (name, args) in
        [("pre-commit", &["commit", "--allow-empty", "-m", "zz-private-message"][..]), ("pre-push", &["push", "./remote.git", "HEAD:refs/heads/main"])]
    {
        let repo = repository();
        let dir = repo.path();
        let hold = r#"
echo "$GIT_TRACE2_EVENT" >.git/target
echo 'hook is live' >&2
touch .git/ready
i=0; while test ! -f .git/release; do i=$((i+1)); test "$i" -lt 200 || exit 2; sleep 0.05; done
exit 1"#;
        if name == "pre-commit" {
            hook(dir, "hooks/pre-commit", "git -c core.hooksPath=.git/nested push ./remote.git HEAD:refs/heads/main; exit 1");
            hook(dir, "nested/pre-push", hold);
        } else {
            hook(dir, "hooks/pre-push", hold);
        }
        let logs = GitLogs::default();
        let runner = runner(&logs);
        let cmd = git(dir, args);
        let traced = thread::scope(|scope| {
            let worker = scope.spawn(|| runner.run_action(&cmd).unwrap());
            let deadline = Instant::now() + Duration::from_secs(5);
            while !(dir.join(".git/ready").exists() && current(&logs).is_some()) && !worker.is_finished() && Instant::now() < deadline {
                thread::sleep(Duration::from_millis(10));
            }
            let active = current(&logs);
            let blocked = !worker.is_finished() && dir.join(".git/ready").exists();
            fs::write(dir.join(".git/release"), "").unwrap();
            let output = worker.join().unwrap();
            assert!(blocked, "{output:?}");
            assert_eq!(active.as_deref(), Some(name));
            output
        });
        assert!(logs.live().latest(7).is_none());
        assert!(!socket(dir).exists());
        assert_ne!(traced.code, 0);
        assert!(traced.stderr.contains("hook is live"));
        assert_eq!(traced, System.run(&cmd).unwrap());
    }
}

fn wait_for(condition: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !condition() {
        assert!(Instant::now() < deadline, "trace event not observed");
        thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn wt_ignores_bad_records_and_clears_only_matching_top_level_hooks_before_exit() {
    if run_in_trace_process() {
        return;
    }
    let repo = tempfile::tempdir().unwrap();
    let dir = repo.path();
    // This program only waits for our socket client on a traced action.
    hook(
        dir,
        "wt",
        r#"
if test -n "$GIT_TRACE2_EVENT"; then
  echo "$GIT_TRACE2_EVENT" >.git/target
  touch .git/ready
  i=0; while test ! -f .git/release; do i=$((i+1)); test "$i" -lt 200 || exit 2; sleep 0.05; done
fi
echo finished"#,
    );
    let cmd = Cmd::new("wt")
        .args(["-C", dir.to_str().unwrap(), "switch", "topic"])
        .cwd(dir)
        .clean_env()
        .env("PATH", format!("{}:/bin:/usr/bin", dir.join(".git").display()));
    let logs = GitLogs::default();
    let runner = runner(&logs);
    let plain = runner.run(&cmd).unwrap();
    assert_eq!(plain.stdout, "finished\n");
    assert!(!dir.join(".git/target").exists());

    thread::scope(|scope| {
        let worker = scope.spawn(|| runner.run_action(&cmd).unwrap());
        wait_for(|| dir.join(".git/ready").exists());
        let path = socket(dir);
        let mut stream = UnixStream::connect(&path).unwrap();
        stream.set_read_timeout(Some(Duration::from_secs(1))).unwrap();
        let changes = logs.changes();
        let _ = changes.try_recv();
        let start = |sid: &str, id, class: &str, name: &str| serde_json::json!({"event":"child_start", "sid":sid, "child_id":id, "child_class":class, "hook_name":name, "argv":["zz-secret"]});
        let exit = |sid: &str, id| serde_json::json!({"event":"child_exit", "sid":sid, "child_id":id});
        writeln!(stream, "{}", start("root", 1, "hook", "pre-commit")).unwrap();
        wait_for(|| changes.try_recv().is_ok());
        assert_eq!(current(&logs).as_deref(), Some("pre-commit"));

        writeln!(stream, "bad json\n{}", "x".repeat(100_000)).unwrap();
        for event in [
            exit("root/nested", 1),
            exit("unknown", 1),
            exit("root", 2),
            start("root/nested", 1, "hook", "pre-push"),
            start("root", 2, "child", "post-commit"),
            start("root", 3, "hook", "bad label"),
            start("root", 4, "hook", ""),
            start("root", 5, "hook", &"a".repeat(33)),
            start("other", 1, "hook", "post-checkout"),
        ] {
            writeln!(stream, "{event}").unwrap();
        }
        wait_for(|| current(&logs).as_deref() == Some("post-checkout"));
        writeln!(stream, "{}", exit("other", 1)).unwrap();
        wait_for(|| current(&logs).as_deref() == Some("pre-commit"));
        let _ = changes.try_recv();
        writeln!(stream, "{}", exit("root", 1)).unwrap();
        wait_for(|| changes.try_recv().is_ok() && current(&logs).is_none());
        assert!(!worker.is_finished());
        assert!(!format!("{:?}", logs.snapshot("Work", false)).contains("zz-secret"));

        // Keep our connection open until after the command and trace thread have ended.
        fs::write(dir.join(".git/release"), "").unwrap();
        assert_eq!(worker.join().unwrap(), plain);
        assert!(!path.exists());
        assert_eq!(stream.read(&mut [0]).unwrap(), 0);
    });
}

#[test]
fn trace_setup_failures_do_not_change_git_output_or_override_an_explicit_target() {
    let logs = GitLogs::default();
    let repo = repository();
    let cmd = git(repo.path(), &["rev-parse", "HEAD"]);
    let plain = System.run(&cmd).unwrap();
    let scope = RunScope { desks: vec!["Work".into()], repo: "shop".into(), cwd: ".".into(), action: Some(7) };
    let id = logs.begin(scope, &cmd);
    let occupied = tempfile::tempdir().unwrap();
    fs::write(occupied.path().join("s"), "").unwrap();
    let long = tempfile::Builder::new().prefix(&"h".repeat(104)).tempdir().unwrap();
    for dir in [occupied, long] {
        let path = dir.path().to_owned();
        let trace = HookTrace::bind(&cmd, &logs, 7, id, dir);
        assert!(trace.is_none());
        assert!(!path.exists());
        assert_eq!(System.run(trace.as_ref().map_or(&cmd, |trace| &trace.cmd)).unwrap(), plain);
    }
    let explicit = cmd.env(TARGET, "0");
    assert!(HookTrace::start(&explicit, &logs, 7, id).is_none());
    assert_eq!(runner(&logs).run_action(&explicit).unwrap(), plain);
}

#[test]
fn errors_and_unwinding_release_the_live_run_and_its_open_socket() {
    if run_in_trace_process() {
        return;
    }
    struct Interrupted {
        logs: GitLogs,
        send: std::sync::mpsc::Sender<(PathBuf, UnixStream)>,
        panic: bool,
    }
    impl Runner for Interrupted {
        fn supports_hook_trace(&self) -> bool {
            System.supports_hook_trace()
        }

        fn run(&self, cmd: &Cmd) -> anyhow::Result<hj_desk_core::run::Output> {
            let (_, value) = cmd.env.iter().find(|(name, _)| name == TARGET).unwrap();
            let path = PathBuf::from(value.strip_prefix("af_unix:stream:").unwrap());
            let mut stream = UnixStream::connect(&path)?;
            stream.set_read_timeout(Some(Duration::from_secs(1)))?;
            stream.write_all(
                br#"{"event":"child_start","sid":"root","child_class":"hook","child_id":0,"hook_name":"pre-push"}
"#,
            )?;
            wait_for(|| current(&self.logs).is_some());
            self.send.send((path, stream)).unwrap();
            if self.panic {
                panic!("interrupted");
            }
            anyhow::bail!("interrupted")
        }
    }
    for panic in [false, true] {
        let logs = GitLogs::default();
        let (send, recv) = std::sync::mpsc::channel();
        let inner = Interrupted { logs: logs.clone(), send, panic };
        let runner = GitRunner::new(Arc::new(inner), &Config::default(), logs.clone()).for_action("Work".into(), 7);
        let result = thread::spawn(move || runner.run_action(&Cmd::new("git").arg("push"))).join();
        let (path, mut stream) = recv.try_recv().unwrap();
        assert_eq!(result.is_err(), panic);
        assert!(!matches!(result, Ok(Ok(_))));
        assert!(logs.live().latest(7).is_none());
        assert!(!path.exists());
        assert_eq!(stream.read(&mut [0]).unwrap(), 0);
    }
}

#[test]
fn a_background_grandchild_does_not_delay_trace_shutdown() {
    if run_in_trace_process() {
        return;
    }
    let repo = repository();
    let dir = repo.path();
    hook(
        dir,
        "hooks/pre-commit",
        r#"
echo "$GIT_TRACE2_EVENT" >.git/target
sleep 30 >/dev/null 2>&1 &
echo $! >.git/sleeper
exit 1"#,
    );
    let start = Instant::now();
    let result = runner(&GitLogs::default()).run_action(&git(dir, &["commit", "--allow-empty", "-m", "test"]));
    let elapsed = start.elapsed();
    let pid = fs::read_to_string(dir.join(".git/sleeper")).unwrap().trim().parse::<u32>().unwrap();
    let killed = Command::new("/bin/kill").args(["-TERM", &pid.to_string()]).status().unwrap();
    assert!(killed.success(), "the test should stop the still-running grandchild");
    assert!(elapsed < Duration::from_secs(5), "waited {elapsed:?} for a descendant");
    assert_eq!(result.unwrap().code, 1);
    assert!(!socket(dir).exists());
}
