use super::*;
use std::time::Instant;

#[test]
fn deadline_gives_the_process_group_a_chance_to_clean_up() {
    let dir = tempfile::tempdir().unwrap();
    let cmd = Cmd::new("sh").cwd(dir.path()).args(["-c", "trap 'echo stopped > cleanup; exit 0' TERM; sleep 15 & wait"]);
    let started = Instant::now();
    let error = run_within(&cmd, Duration::from_millis(500)).unwrap_err();
    assert!(error.to_string().contains("did not finish within"));
    assert!(dir.path().join("cleanup").exists(), "the TERM trap was skipped");
    assert!(started.elapsed() < Duration::from_secs(5));
}

#[test]
fn user_actions_outlive_a_read_deadline_and_stop_gracefully() {
    assert_eq!(DEADLINE, Duration::from_secs(300));
    let dir = tempfile::tempdir().unwrap();
    let cmd = Cmd::new("sh").cwd(dir.path()).args(["-c", "trap 'echo stopped > cleanup; exit 0' TERM; echo ready; sleep 15 & wait"]);
    let stop = CancelToken::default();
    let (ready, waiting) = std::sync::mpsc::channel();
    std::thread::scope(|threads| {
        let worker = threads.spawn(|| {
            System.run_cancellable(&cmd, &stop, &|_, _| {
                let _ = ready.send(());
            })
        });
        waiting.recv_timeout(Duration::from_secs(5)).unwrap();
        let read = run_within(&Cmd::new("sleep").arg("15"), Duration::from_millis(200));
        assert!(read.unwrap_err().to_string().contains("did not finish within"));
        assert!(!worker.is_finished(), "the action must wait for Stop");
        stop.cancel();
        assert!(worker.join().unwrap().unwrap_err().is::<Cancelled>());
    });
    assert!(dir.path().join("cleanup").exists());
    assert!(System.run_cancellable(&Cmd::new("false"), &stop, &|_, _| {}).unwrap_err().is::<Cancelled>());
}

#[test]
fn an_uncooperative_descendant_is_killed_only_after_the_grace_period() {
    let grace = Duration::from_millis(150);
    let cmd = Cmd::new("sh").args(["-c", "trap '' TERM; sleep 15 & echo ready; wait"]);
    for cancel in [false, true] {
        let stop = CancelToken::default();
        let limit = if cancel { Limit::Action(&stop) } else { Limit::Deadline(Duration::from_millis(500)) };
        let started = Instant::now();
        let err = run_process(&cmd, limit, grace, None, Some(&|_, _| stop.cancel())).unwrap_err();
        assert_eq!(err.is::<Cancelled>(), cancel);
        assert!(started.elapsed() >= grace + if cancel { Duration::ZERO } else { Duration::from_millis(500) });
        assert!(started.elapsed() < Duration::from_secs(5));
    }
}

#[test]
fn stopping_a_commit_during_pre_commit_releases_the_index_lock() {
    use std::os::unix::fs::PermissionsExt as _;

    let repo = tempfile::tempdir().unwrap();
    let git = |args: &[&str]| {
        Cmd::new("git")
            .cwd(repo.path())
            .clean_env()
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .args(["-c", "user.name=Test", "-c", "user.email=test@example.invalid", "-c", "core.hooksPath=.git/hooks"])
            .args(args.iter().copied())
    };
    let run = |args: &[&str]| System.run(&git(args)).unwrap().ok().unwrap();
    run(&["init", "--quiet", "--template="]);
    let file = repo.path().join("tracked");
    std::fs::write(&file, "base").unwrap();
    run(&["add", "tracked"]);
    run(&["commit", "-qm", "initial"]);
    std::fs::write(&file, "changed").unwrap();
    let hook = repo.path().join(".git/hooks/pre-commit");
    std::fs::create_dir(hook.parent().unwrap()).unwrap();
    std::fs::write(&hook, "#!/bin/sh\necho blocking >&2\nexec sleep 15\n").unwrap();
    std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o700)).unwrap();
    let lock = repo.path().join(".git/index.lock");
    let stop = CancelToken::default();
    let error = System
        .run_cancellable(&git(&["commit", "-am", "try"]), &stop, &|_, chunk| {
            if chunk.starts_with(b"blocking") {
                assert!(lock.exists(), "commit -a must hold the index lock in the hook");
                stop.cancel();
            }
        })
        .unwrap_err();
    assert!(error.is::<Cancelled>());
    assert!(!lock.exists());
    run(&["add", "tracked"]);
    assert_eq!(run(&["log", "-1", "--format=%s"]).trim(), "initial");
}
