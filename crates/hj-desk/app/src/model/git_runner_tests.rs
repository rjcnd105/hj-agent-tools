use super::*;

const ROOT: &str = "/private/checkout path/shop";

struct FakeWt(GitLogs);

impl Runner for FakeWt {
    fn run(&self, cmd: &Cmd) -> Result<Output> {
        if cmd.args == ["--version"] {
            return Ok(Output { code: 0, stdout: "wt 1.0".into(), stderr: String::new() });
        }
        Ok(Output { code: 0, stdout: format!("file://{ROOT}\ncheckout,{ROOT}"), stderr: format!("running hook in {ROOT}\nAuthorization: Bearer zz-token") })
    }

    fn run_streaming(&self, cmd: &Cmd, emit: &(dyn Fn(GitStream, &[u8]) + Sync)) -> Result<Output> {
        let output = self.run(cmd)?;
        emit(GitStream::Stderr, output.stderr.as_bytes());
        for byte in output.stdout.as_bytes().chunks(1) {
            emit(GitStream::Stdout, byte);
            let live = self.0.snapshot("Work", false).pop().unwrap();
            assert!(live.lines.iter().all(|line| !line.text.contains("/p")), "{live:?}");
        }
        let live = self.0.snapshot("Work", false).pop().unwrap();
        assert_eq!(live.run.status, GitStatus::Running);
        assert_eq!(live.run.action, Some(7));
        assert_eq!(live.lines[0].text, "running hook in [redacted]");
        assert_eq!(live.lines[1].text, "Authorization: [redacted]");
        assert_eq!(live.lines[2].text, "file://[redacted]");
        assert_eq!(live.lines[3].text, "checkout,[redacted]");
        Ok(output)
    }
}

#[test]
fn wt_actions_stream_sanitized_output_but_probes_are_not_logged() {
    let config: Config = serde_json::from_value(serde_json::json!({
        "desks": [{"name": "Work", "repos": ["shop"]}],
        "repos": [{"id": "shop", "path": ROOT}],
    }))
    .unwrap();
    let logs = GitLogs::default();
    let runner = GitRunner::new(Arc::new(FakeWt(logs.clone())), &config, logs.clone()).for_action("Work".into(), 7);

    let probe = Cmd::new("wt").arg("--version").cwd(ROOT);
    assert_eq!(runner.run(&probe).unwrap().stdout, "wt 1.0");
    assert!(logs.snapshot("Work", true).is_empty());

    for verb in ["switch", "remove"] {
        let cmd = Cmd::new("wt").args(["-C", ROOT, verb, "feature"]).env("TOKEN", "zz-env");
        let result = runner.run_action(&cmd).unwrap();
        assert_eq!(result.stdout, format!("file://{ROOT}\ncheckout,{ROOT}"));
        assert!(result.stderr.contains("zz-token"), "only the log should be masked");
        let entry = logs.snapshot("Work", false).pop().expect("wt action missing from Git logs");
        assert_eq!(entry.run.command, format!("wt {verb} feature"));
        assert_eq!(entry.run.repo, "shop");
        assert_eq!(entry.run.cwd, ".");
        assert_eq!(entry.run.status, GitStatus::Exit(0));
        assert_eq!(entry.lines[2].text, "file://[redacted]");
        assert_eq!(entry.lines[3].text, "checkout,[redacted]");
        let copy = format!("{entry:?}");
        assert!(!copy.contains("/private") && !copy.contains("zz-"), "{copy}");
    }
}
