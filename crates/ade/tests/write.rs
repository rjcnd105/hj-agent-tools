#![cfg(unix)]
//! `ade write` with a stand-in for the writer: `pi` is a script that answers
//! with the next prepared file and keeps what it was asked.
use serde_json::Value;
use std::{
    fs,
    io::Write,
    os::unix::fs::PermissionsExt,
    path::PathBuf,
    process::{Command, Output, Stdio},
};

const GOOD: &str = "# 캐시 키를 바꾼 뒤 빌드가 느려졌다\ngoal: 느려진 빌드를 되돌린다. 배포마다 기다리는 시간이 늘었다.\n> 캐시 키를 되돌리면 빌드가 빨라진다.\nstatus: needs-decision\nask: 캐시 키 되돌리기 승인 (5분)\nrisk: none\ngaps: none\n\n## 캐시가 매번 무효가 됐다\n도구 파일까지 키에 넣어서 매번 다시 빌드한다.\n\n## 출처\n- CI 기록\n";
const FAKE: &str = r#"#!/bin/sh
n=$(($(cat "$LAB/calls" 2>/dev/null || echo 0) + 1))
echo $n > "$LAB/calls"
cat > "$LAB/prompt$n"
printf '%s\n' "$@" > "$LAB/args$n"
echo "${HC_TERMINAL_ID-unset}" > "$LAB/terminal"
[ -f "$LAB/answer$n" ] || { echo "first line" >&2; echo "usage limit reached" >&2; exit 1; }
cat "$LAB/answer$n"
"#;

const LONG: &str = "## Long material only";

struct Lab(tempfile::TempDir);

impl Lab {
    fn new(answers: &[&str]) -> Self {
        let lab = Self(tempfile::tempdir().unwrap());
        fs::write(lab.at("pi"), FAKE).unwrap();
        fs::set_permissions(lab.at("pi"), fs::Permissions::from_mode(0o755)).unwrap();
        for (i, answer) in answers.iter().enumerate() {
            fs::write(lab.at(&format!("answer{}", i + 1)), answer).unwrap();
        }
        fs::write(lab.at("ci.log"), "build 7m07s").unwrap();
        lab
    }
    fn at(&self, name: &str) -> PathBuf {
        self.0.path().join(name)
    }
    fn read(&self, name: &str) -> String {
        fs::read_to_string(self.at(name)).unwrap()
    }
    fn ade(&self, args: &[&str]) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_ade"));
        cmd.env_remove("ADE_WRITER")
            .env("HC_TERMINAL_ID", "")
            .env("LAB", self.0.path())
            .env("PATH", format!("{}:/usr/bin:/bin", self.0.path().display()))
            .arg("--store")
            .arg(self.at("store"))
            .args(args);
        cmd
    }
    /// The two parts of the guide: what every call gets, and the long-material part.
    fn guide(&self) -> (String, String) {
        let guide = stdout(&self.ade(&["write", "--guide"]).output().unwrap());
        let at = guide
            .find(LONG)
            .expect("the guide has a long-material part");
        (guide[..at - 1].to_owned(), guide[at..].to_owned())
    }
    /// The system prompt of call `n`: the last argument.
    fn system(&self, n: usize) -> String {
        let args = self.read(&format!("args{n}"));
        let (_, system) = args.split_once("\n--system-prompt\n").unwrap();
        system.strip_suffix('\n').unwrap().to_owned()
    }
    fn write(&self) -> Output {
        self.ade(&["write", "--to"])
            .arg(self.at("drafts/report.ade.md"))
            .arg(self.at("ci.log"))
            .output()
            .unwrap()
    }
    fn rows(&self) -> Vec<Value> {
        let out = self.ade(&["list", "--json"]).output().unwrap();
        let list: Value = serde_json::from_slice(&out.stdout).unwrap();
        list["ended"]["rows"].as_array().unwrap().clone()
    }
}

fn stdout(out: &Output) -> String {
    assert!(out.status.success(), "{}", stderr(out));
    String::from_utf8(out.stdout.clone()).unwrap()
}
fn stderr(out: &Output) -> String {
    String::from_utf8(out.stderr.clone()).unwrap()
}

#[test]
fn one_call_saves_a_draft_and_publishing_is_the_next_command() {
    let lab = Lab::new(&[GOOD]);
    let mut child = lab
        .ade(&["write", "--to"])
        .arg(lab.at("drafts/report.ade.md"))
        .arg("-")
        .arg(lab.at("ci.log"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all("-- 되돌리면 6분 20초\n".as_bytes())
        .unwrap();
    let printed = stdout(&child.wait_with_output().unwrap());
    let (publish, report) = printed.split_once("\n\n").unwrap();
    assert_eq!(report, GOOD);
    assert_eq!(lab.read("drafts/report.ade.md"), GOOD);
    assert_eq!(lab.read("calls").trim(), "1");
    // Nobody compared it with the material yet, so the owner does not see it.
    assert!(!lab.at("store").exists());

    // The corrected draft is the first version, under the writer's name.
    let corrected = GOOD.replace("(5분)", "(10분)");
    fs::write(lab.at("drafts/report.ade.md"), &corrected).unwrap();
    let bin = PathBuf::from(env!("CARGO_BIN_EXE_ade"));
    let out = Command::new("/bin/sh")
        .args(["-c", publish.strip_prefix("Publish: ").unwrap()])
        .env("PATH", bin.parent().unwrap())
        .env("HC_TERMINAL_ID", "")
        .output()
        .unwrap();
    let rows = lab.rows();
    assert_eq!(rows.len(), 1);
    assert_eq!(stdout(&out).trim(), rows[0]["id"].as_str().unwrap());
    assert_eq!(rows[0]["version"], 1);
    assert_eq!(rows[0]["author"]["model"], "gpt-6.3-astra");
    assert_eq!(rows[0]["ask"], "캐시 키 되돌리기 승인 (10분)");

    // Both sources reach the writer by name, and none of them as an argument.
    let prompt = lab.read("prompt1");
    assert!(prompt.contains("-- 되돌리면 6분 20초"));
    assert!(prompt.contains(&format!(
        "Source file: {}\n\nbuild 7m07s",
        lab.at("ci.log").display()
    )));
    assert!(prompt.contains("Source links (use these as clickable Markdown links in `## 출처`):"));
    assert!(prompt.contains("file:///"));
    assert!(prompt.contains("ci.log"));
    let args = lab.read("args1");
    assert!(!args.contains("7m07s"));
    assert_eq!(lab.system(1), lab.guide().0);
    assert!(args.starts_with("--model\nopenai-codex/gpt-6.3-astra:medium\n"));
    for isolation in [
        "--no-tools",
        "--no-session",
        "--no-extensions",
        "--no-context-files",
    ] {
        assert!(args.lines().any(|a| a == isolation), "{isolation}");
    }
    assert_eq!(lab.read("terminal").trim(), "unset");
}

#[test]
fn diagnostics_go_back_to_the_writer_once() {
    let bad = GOOD.replace("status: needs-decision\n", "");
    let lab = Lab::new(&[&bad, &format!("```markdown\n{GOOD}```")]);
    assert!(stdout(&lab.write()).ends_with(GOOD));
    let prompt = lab.read("prompt2");
    assert!(prompt.contains("build 7m07s") && prompt.contains(&bad) && prompt.contains("error:"));
    assert_eq!(lab.read("drafts/report.ade.md"), GOOD);

    // Still broken: the draft stays for the agent, and the command fails.
    let lab = Lab::new(&[&bad, &bad, GOOD]);
    let out = lab.write();
    assert!(!out.status.success());
    assert!(stderr(&out).contains("fix: edit "));
    assert_eq!(lab.read("calls").trim(), "2");
    assert_eq!(lab.read("drafts/report.ade.md"), bad);
}

#[test]
fn long_material_adds_its_own_part_of_the_guide() {
    let half = || "x".repeat(4096);
    let korean = "가".repeat(2730);
    // (stdin notes, file, long): the sources count together, in bytes, without their names.
    for (notes, file, long) in [
        (None, format!("{korean}x"), false),
        (None, format!("{korean}xx"), true),
        (Some(half()), half(), true),
        (Some(half()), "x".repeat(4095), false),
    ] {
        let lab = Lab::new(&[GOOD]);
        fs::write(lab.at("ci.log"), &file).unwrap();
        let mut cmd = lab.ade(&["write", "--to"]);
        cmd.arg(lab.at("drafts/report.ade.md"))
            .arg(lab.at("ci.log"));
        if let Some(notes) = &notes {
            fs::write(lab.at("notes"), notes).unwrap();
            cmd.arg("-").stdin(fs::File::open(lab.at("notes")).unwrap());
        }
        stdout(&cmd.output().unwrap());
        let (base, extra) = lab.guide();
        let whole = format!("{base}\n{extra}");
        assert_eq!(lab.system(1), if long { whole } else { base });
        assert!(lab.read("prompt1").contains(&file) && !lab.read("args1").contains(&file));
        assert_eq!(lab.read("calls").trim(), "1");
    }
}

#[test]
fn the_fix_call_keeps_the_guide_of_the_first_call() {
    // A big draft with diagnostics does not turn short material into long material.
    let bad = GOOD.replace("status: needs-decision\n", "").replace(
        "다시 빌드한다.\n",
        &format!("다시 빌드한다.\n\n{}\n", "긴 설명이다. ".repeat(600)),
    );
    let lab = Lab::new(&[&bad, GOOD]);
    stdout(&lab.write());
    assert!(lab.read("prompt2").len() > 8192);
    assert_eq!(
        (lab.system(1), lab.system(2)),
        (lab.guide().0, lab.guide().0)
    );

    // A broken decision table comes back whole, and the long part is there both times.
    let table = |row: &str| {
        GOOD.replace(
            "\n## 출처",
            &format!(
                "\n| 안건과 판정 | 유지 | 변경과 후속 작업 |\n|---|---|---|\n{row}\n\n## 출처"
            ),
        )
    };
    let bad = table("| D1 저장, 변경 | `old/a.js`를 `lib/`로 옮긴다 |");
    let fixed = table("| D1 저장, 변경 | | `old/a.js`를 `lib/`로 옮긴다 |");
    let lab = Lab::new(&[&bad, &format!("```markdown\n{fixed}```"), GOOD]);
    fs::write(lab.at("ci.log"), "x".repeat(8192)).unwrap();
    let printed = stdout(&lab.write());
    let prompt = lab.read("prompt2");
    let (_, found) = prompt.split_once("diagnostics").unwrap();
    assert!(found.contains("table"), "{found}");
    assert!(prompt.contains(&bad) && prompt.contains("preserve unaffected facts"));
    assert!(printed.ends_with(&fixed) && !printed.contains(LONG));
    assert_eq!(lab.read("drafts/report.ade.md"), fixed);
    assert_eq!(lab.read("calls").trim(), "2");
    assert_eq!(lab.system(1), lab.system(2));
    assert_eq!(lab.system(2).matches(LONG).count(), 1);
    assert!(!lab.at("store").exists());
}

#[test]
fn a_repeated_number_is_not_worth_a_second_call() {
    let twice = GOOD.replace(
        "다시 빌드한다.\n",
        "다시 빌드한다. 한 번에 12분이 걸린다.\n\n| 단계 | 시간 |\n|---|---|\n| 빌드 | 12분 |\n",
    );
    let lab = Lab::new(&[&twice, GOOD]);
    let out = lab.write();
    assert_eq!(lab.read("calls").trim(), "1");
    assert_eq!(lab.read("drafts/report.ade.md"), twice);
    // The caller still sees it.
    assert!(String::from_utf8_lossy(&out.stderr).contains("dup-number"));

    // With a fault that needs the call anyway, the writer gets both.
    let lab = Lab::new(&[
        &twice.replace("CI 기록", "CI 기록\n\n## 시간\nS15에서 쟀다."),
        GOOD,
    ]);
    lab.write();
    assert_eq!(lab.read("calls").trim(), "2");
    let prompt = lab.read("prompt2");
    assert!(prompt.contains("dup-number") && prompt.contains("inner-label"));
}

#[test]
fn a_failed_or_worse_fix_keeps_a_publishable_first_draft() {
    let warned = GOOD.replace("느려졌다\n", "느려졌다 — 매번\n");
    for (second, material) in [
        (None, 20),
        (Some("# 제목만 있다\n"), 20),
        (None, 9000),
        (Some("# 제목만 있다\n"), 9000),
    ] {
        let mut answers = vec![warned.as_str()];
        answers.extend(second);
        let lab = Lab::new(&answers);
        fs::write(lab.at("ci.log"), "x".repeat(material)).unwrap();
        let out = lab.write();
        assert!(stdout(&out).ends_with(&warned));
        assert!(stderr(&out).contains("ko-punct"));
        assert_eq!(lab.read("drafts/report.ade.md"), warned);
        assert_eq!(fs::read_dir(lab.at("drafts")).unwrap().count(), 1);
    }
}

#[test]
fn a_writer_that_cannot_run_leaves_nothing_behind() {
    let lab = Lab::new(&[]);
    let out = lab.write();
    assert!(!out.status.success());
    let error = stderr(&out);
    assert!(
        error.contains("usage limit reached") && error.contains("ade write --guide"),
        "{error}"
    );
    fs::remove_file(lab.at("pi")).unwrap();
    let error = stderr(&lab.write());
    assert!(
        error.contains("cannot start the writer") && error.contains("ade write --guide"),
        "{error}"
    );
    assert!(!lab.at("drafts").exists() && !lab.at("store").exists());

    // An existing draft is refused before the writer is called.
    let lab = Lab::new(&[GOOD]);
    fs::create_dir(lab.at("drafts")).unwrap();
    fs::write(lab.at("drafts/report.ade.md"), "unpublished edit").unwrap();
    assert!(stderr(&lab.write()).contains("already exists"));
    assert_eq!(lab.read("drafts/report.ade.md"), "unpublished edit");
    assert!(!lab.at("calls").exists());
}

#[test]
fn a_file_saved_under_the_name_during_the_call_is_kept() {
    let lab = Lab::new(&[GOOD]);
    fs::create_dir(lab.at("drafts")).unwrap();
    let saves = FAKE.replace(
        "cat \"$LAB/answer$n\"",
        "echo 'my own note' > \"$LAB/drafts/report.ade.md\"; cat \"$LAB/answer$n\"",
    );
    fs::write(lab.at("pi"), saves).unwrap();
    let out = lab.write();
    assert!(!out.status.success());
    assert_eq!(lab.read("drafts/report.ade.md"), "my own note\n");
    let error = stderr(&out);
    let kept = error.split("the report is in ").nth(1).unwrap();
    let kept = kept.split(".ade.md").next().unwrap().to_owned() + ".ade.md";
    assert_eq!(fs::read_to_string(kept).unwrap(), GOOD);
}

#[test]
fn a_path_that_published_another_report_is_refused() {
    // The file or its whole folder can be gone; the artifact still owns the path.
    for moved in ["drafts/report.ade.md", "drafts"] {
        let lab = Lab::new(&[GOOD]);
        fs::create_dir(lab.at("drafts")).unwrap();
        let path = lab.at("drafts/report.ade.md");
        fs::write(&path, GOOD).unwrap();
        let id = stdout(&lab.ade(&["publish"]).arg(&path).output().unwrap());
        fs::rename(lab.at(moved), lab.at("monday")).unwrap();
        let out = lab.write();
        assert!(!out.status.success());
        let expected = format!("already belongs to artifact {}", id.trim());
        assert!(stderr(&out).contains(&expected), "{}", stderr(&out));
        assert!(!lab.at("calls").exists() && !path.exists());
    }
}

#[test]
fn the_printed_command_never_adds_a_version_to_another_report() {
    let lab = Lab::new(&[GOOD]);
    let path = lab.at("drafts/report.ade.md");
    stdout(&lab.write());
    // Another agent publishes from the same path before this draft is published.
    fs::rename(&path, lab.at("mine")).unwrap();
    fs::write(&path, GOOD.replace("캐시 키", "재고")).unwrap();
    stdout(&lab.ade(&["publish"]).arg(&path).output().unwrap());
    fs::rename(lab.at("mine"), &path).unwrap();
    let new = || lab.ade(&["publish", "--new"]).arg(&path).output().unwrap();
    assert!(stderr(&new()).contains("already belongs to artifact"));
    assert_eq!(lab.rows()[0]["version"], 1);

    // Repeating the command for the same draft is harmless.
    let lab = Lab::new(&[GOOD]);
    let path = lab.at("drafts/report.ade.md");
    stdout(&lab.write());
    let new = || lab.ade(&["publish", "--new"]).arg(&path).output().unwrap();
    assert_eq!(stdout(&new()), stdout(&new()));
    assert_eq!(lab.rows().len(), 1);
}

#[test]
fn the_printed_command_names_the_same_store_from_any_folder() {
    let lab = Lab::new(&[GOOD]);
    let out = Command::new(env!("CARGO_BIN_EXE_ade"))
        .args([
            "--store",
            "new-store",
            "write",
            "--to",
            "r.ade.md",
            "ci.log",
        ])
        .env("LAB", lab.0.path())
        .env("PATH", format!("{}:/usr/bin:/bin", lab.0.path().display()))
        .env_remove("ADE_WRITER")
        .current_dir(lab.0.path())
        .output()
        .unwrap();
    let store = format!("{}'", lab.at("new-store").display());
    assert!(stdout(&out).lines().next().unwrap().contains(&store));
}

#[test]
fn list_without_json_is_one_line_per_report() {
    let lab = Lab::new(&[]);
    let mut ids = Vec::new();
    for n in 1..=3 {
        let draft = lab.at(&format!("{n}.ade.md"));
        let text = GOOD.replace("캐시 키를 바꾼 뒤", &format!("{n}번째 변경 뒤"));
        let text = if n == 3 {
            text.replace("needs-decision", "info")
                .replace("캐시 키 되돌리기 승인 (5분)", "none")
        } else {
            text
        };
        fs::write(&draft, text).unwrap();
        ids.push(
            stdout(&lab.ade(&["publish"]).arg(&draft).output().unwrap())
                .trim()
                .to_owned(),
        );
        std::thread::sleep(std::time::Duration::from_millis(3));
    }
    let first = stdout(&lab.ade(&["list", "--limit", "2"]).output().unwrap());
    let lines: Vec<_> = first.lines().collect();
    assert_eq!(
        lines[0],
        format!("{} | info | 3번째 변경 뒤 빌드가 느려졌다", ids[2])
    );
    assert_eq!(
        lines[1],
        format!(
            "{} | needs-decision | 2번째 변경 뒤 빌드가 느려졌다 | 캐시 키 되돌리기 승인 (5분)",
            ids[1]
        )
    );
    let next = lines[2].strip_prefix("more: --after ").unwrap();
    let rest = stdout(&lab.ade(&["list", "--after", next]).output().unwrap());
    assert!(
        rest.starts_with(&ids[0]) && rest.lines().count() == 1,
        "{rest}"
    );
}
