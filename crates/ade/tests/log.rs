use serde_json::{Value, json};
use std::{
    collections::HashMap,
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
};

const ADE: &str = env!("CARGO_BIN_EXE_ade");
const HEAD: &str = "# The owner's routes\n> Two routes were measured.\nstatus: info\nask: none\nrisk: none\ngaps: none\n\n";
const HEADING: &str = "One route meets the budget";
const OTHER_HEADING: &str = "The retry met the budget";
const FIRST: &str = "The first route took !24ms.";
const SECOND: &str = "The second route took !12ms.";

struct Store {
    tmp: tempfile::TempDir,
    root: PathBuf,
    draft: PathBuf,
    id: String,
}

impl Store {
    fn init() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("store owner's copy");
        let draft = tmp.path().join("owner's report.ade.md");
        fs::write(
            &draft,
            format!("{HEAD}## {HEADING}\n{FIRST}\n\n## {OTHER_HEADING}\n{SECOND}\n"),
        )
        .unwrap();
        Self {
            tmp,
            root,
            draft,
            id: String::new(),
        }
    }
    fn new() -> Self {
        let mut s = Self::init();
        s.id = stdout(&s.publish()).trim().into();
        s
    }
    fn cmd(&self) -> Command {
        let mut c = Command::new(ADE);
        c.env_remove("HC_TERMINAL_ID")
            .env("PATH", "")
            .arg("--store")
            .arg(&self.root);
        c
    }
    fn run(&self, args: &[&str]) -> Output {
        self.cmd().args(args).output().unwrap()
    }
    fn publish(&self) -> Output {
        self.cmd().arg("publish").arg(&self.draft).output().unwrap()
    }
    fn view(&self) -> Value {
        parse(&self.run(&["view", &self.id, "--json"]))
    }
    fn listed(&self) -> Value {
        parse(&self.run(&["list", "--json"]))["ended"]["rows"][0].clone()
    }
    fn dir(&self) -> PathBuf {
        self.root.join("a").join(&self.id)
    }
    fn logs(&self) -> PathBuf {
        self.dir().join("log")
    }
    fn files(&self) -> usize {
        fs::read_dir(self.logs())
            .map(|files| files.count())
            .unwrap_or_default()
    }
    fn record(&self, id: &str) -> Value {
        let (artifact, suffix) = id.split_once('.').unwrap();
        assert_eq!(artifact, self.id);
        assert_eq!(suffix.len(), 32);
        assert!(suffix.bytes().all(|c| c.is_ascii_hexdigit()));
        serde_json::from_slice(&fs::read(self.logs().join(format!("{suffix}.json"))).unwrap())
            .unwrap()
    }
    fn choice(&self, what: &str, extra: &[&str]) -> Output {
        let mut args = vec![
            "log",
            "choice",
            &self.id,
            "--what",
            what,
            "--pick",
            "one",
            "--over",
            "three: too much load",
            "--over",
            "zero: no second attempt",
            "--why",
            "helps a transient error",
        ];
        args.extend(extra);
        self.run(&args)
    }
    fn qa(&self, answer: &str) -> Output {
        let mut child = self
            .cmd()
            .args([
                "log",
                "qa",
                &self.id,
                "--question",
                "Why was the latency measured?",
                "--answer",
                "-",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(answer.as_bytes())
            .unwrap();
        child.wait_with_output().unwrap()
    }
    fn edit(&self, old: &str, new: &str) {
        let body = fs::read_to_string(&self.draft).unwrap();
        assert!(body.contains(old));
        fs::write(&self.draft, body.replace(old, new)).unwrap();
    }
    fn comment(&self, id: &str, args: &[&str]) -> Output {
        let mut command = vec!["comment", "add", &self.id, "--entry", id];
        command.extend(args);
        self.run(&command)
    }
    fn show(&self, id: &str) -> String {
        stdout(&self.run(&["comment", "show", id, "--for-agent"]))
    }
}

fn stderr(output: &Output) -> String {
    String::from_utf8(output.stderr.clone()).unwrap()
}
fn stdout(output: &Output) -> String {
    assert!(output.status.success(), "{}", stderr(output));
    String::from_utf8(output.stdout.clone()).unwrap()
}
fn id(output: &Output) -> String {
    let text = stdout(output);
    assert_eq!(text.lines().count(), 1, "{text}");
    text.trim().into()
}
fn parse(output: &Output) -> Value {
    serde_json::from_str(&stdout(output)).unwrap()
}
fn reject(output: &Output) -> String {
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert!(output.stdout.is_empty());
    stderr(output)
}
fn no_output(output: &Output) {
    assert!(stdout(output).is_empty());
    assert!(output.stderr.is_empty(), "{}", stderr(output));
}
fn find<'a>(view: &'a Value, kind: &str, version: u64) -> &'a Value {
    view["history"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["kind"] == kind && r["version"] == version)
        .unwrap()
}
fn block(view: &Value, section: usize) -> &str {
    view["sections"][section]["blocks"][0]["id"]
        .as_str()
        .unwrap()
}
fn quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

// 1. Authored logs only append; the selected report and the index do not change.
#[test]
fn choice_is_projected_without_touching_publication_or_unseen() {
    let s = Store::new();
    stdout(&s.run(&["seen", &s.id, "--version", "1"]));
    let index = s.root.join("index.tsv");
    let meta = s.dir().join("meta.json");
    let seen = s.root.join(".local/seen").join(&s.id);
    let bytes = [&index, &meta, &seen].map(|p| fs::read(p).unwrap());
    let listed = s.listed();
    assert_eq!(listed["unseen"], false);
    let entry = id(&s.choice("retry budget", &[]));
    let record = s.record(&entry);
    assert_eq!(record["kind"], "choice");
    assert_eq!(record["id"], entry);
    assert!(record["by"].is_object());
    let v = s.view();
    assert_eq!(v["schema"], 1);
    let choice = find(&v, "choice", 1);
    for key in [
        "created_ms",
        "id",
        "kind",
        "version",
        "what",
        "pick",
        "why",
        "over",
        "block",
    ] {
        assert_eq!(record[key], choice[key], "{key}");
    }
    assert_eq!(choice["what"], "retry budget");
    assert_eq!(choice["pick"], "one");
    assert_eq!(choice["why"], "helps a transient error");
    assert_eq!(
        choice["over"],
        json!([{"name": "three", "why_not": "too much load"}, {"name": "zero", "why_not": "no second attempt"}])
    );
    assert!(choice["by"].is_null());
    assert!(choice["block"].is_null());
    assert_eq!(
        parse(&s.run(&["log", "list", &s.id, "--json"])),
        v["history"]
    );
    assert!(
        stdout(&s.run(&["log", "list", &s.id]))
            .contains(&format!("{entry} · choice · v1 · retry budget → one"))
    );
    assert_eq!(s.listed(), listed);
    assert_eq!([&index, &meta, &seen].map(|p| fs::read(p).unwrap()), bytes);
    assert_eq!(fs::read_dir(s.dir().join("v")).unwrap().count(), 1);
}

// 2. Validation never commits a record or creates an artifact/log directory.
#[test]
fn rejects_invalid_choice_fields_without_writes() {
    let s = Store::new();
    let before = s.files();
    for (artifact, what, pick, why, over) in [
        (s.id.as_str(), "what", "one", "why", None),
        (
            s.id.as_str(),
            "what",
            "one",
            "why",
            Some("missing separator"),
        ),
        (s.id.as_str(), "what", "one", "why", Some("one: duplicate")),
        (s.id.as_str(), " ", "one", "why", Some("two: reason")),
        (s.id.as_str(), "what", "", "why", Some("two: reason")),
        (s.id.as_str(), "what", "one", " ", Some("two: reason")),
        (s.id.as_str(), "what", "one", "why", Some(": reason")),
        (s.id.as_str(), "what", "one", "why", Some("two: ")),
        ("not-published", "what", "one", "why", Some("two: reason")),
    ] {
        let mut args = vec![
            "log", "choice", artifact, "--what", what, "--pick", pick, "--why", why,
        ];
        if let Some(over) = over {
            args.extend(["--over", over]);
        }
        assert!(reject(&s.run(&args)).contains("fix:"));
        assert_eq!(s.files(), before);
        assert!(!s.root.join("a/not-published").exists());
    }
    fs::remove_dir_all(s.logs()).unwrap();
    assert!(
        reject(&s.run(&[
            "log", "choice", &s.id, "--what", "x", "--pick", "y", "--why", "z"
        ]))
        .contains("fix:")
    );
    assert!(!s.logs().exists());
}

// 3. Location resolution is exact and scoped to the latest revision's nodes.
#[test]
fn resolves_exact_heading_to_first_block_and_rejects_ambiguity() {
    let s = Store::new();
    let v = s.view();
    let first = block(&v, 0);
    let located = id(&s.choice("use a heading", &["--under", HEADING]));
    assert_eq!(s.record(&located)["block"], first);
    let explicit = id(&s.choice("use a block", &["--block", first]));
    assert_eq!(s.record(&explicit)["block"], first);
    let err = reject(&s.choice("missing", &["--under", "One route"]));
    assert!(
        err.contains(HEADING) && err.contains(OTHER_HEADING),
        "{err}"
    );
    assert!(reject(&s.choice("missing block", &["--block", "b-never"])).contains("unknown block"));
    s.edit(OTHER_HEADING, HEADING);
    stdout(&s.publish());
    let before = s.files();
    let err = reject(&s.choice("ambiguous", &["--under", HEADING]));
    assert_eq!(err.matches(HEADING).count(), 3, "{err}");
    assert_eq!(s.files(), before);
}

// 4. D31/D32: keep the full answer, trimming only its specified edges.
#[test]
fn qa_trims_only_text_edges_and_only_warns_above_4000_chars() {
    let s = Store::new();
    let before = s.files();
    assert!(reject(&s.qa("")).contains("fix:"));
    assert!(reject(&s.qa(" \n")).contains("fix:"));
    assert!(
        reject(&s.run(&["log", "qa", &s.id, "--question", " ", "--answer", "a"])).contains("fix:")
    );
    assert_eq!(s.files(), before);
    let prose = "  **Answer**  \r\n\r\nA paragraph.";
    for (answer, expected, warn) in [
        (format!(" \t\r\n\n{prose} \t\r\n\r\n"), Some(prose), false),
        ("답".repeat(601), None, false),
        ("x".repeat(4000), None, false),
        ("답".repeat(4001), None, true),
    ] {
        let result = s.qa(&answer);
        let entry = id(&result);
        let expected = expected.unwrap_or(&answer);
        assert_eq!(stderr(&result).contains("warn: log-long"), warn);
        assert_eq!(s.record(&entry)["a"], expected);
        assert!(
            s.view()["history"]
                .as_array()
                .unwrap()
                .iter()
                .any(|r| r["id"] == entry && r["a"] == expected)
        );
    }
}

// 5. Retrying an identical visible choice or question is idempotent.
#[test]
fn exact_duplicate_reuses_id() {
    let s = Store::new();
    let before = s.files();
    let actions: [&dyn Fn() -> Output; 2] = [&|| s.choice("retry", &[]), &|| s.qa("because")];
    for action in actions {
        let original = id(&action());
        let retry = action();
        assert_eq!(id(&retry), original);
        assert_eq!(stderr(&retry), "unchanged\n");
    }
    assert_eq!(s.files(), before + 2);
    let original = id(&s.choice("anchored", &["--under", HEADING]));
    let retry = s.choice("anchored", &["--under", OTHER_HEADING]);
    assert_eq!(id(&retry), original);
    assert_eq!(stderr(&retry), "unchanged\n");
    assert_eq!(s.record(&original)["block"], block(&s.view(), 0));
    assert_eq!(s.files(), before + 3);
}

#[test]
fn pre_d32_qa_deduplicates_without_rewriting_history() {
    let s = Store::new();
    let question = "  What did the test measure?";
    let answer = "  **Measured latency.**  \r\n\r\nThe route took 24ms.";
    let raw_q = format!(" \t\r\n\n{question}\t\r\n\n");
    let raw_a = format!("\n{answer}\n");
    let run = || s.run(&["log", "qa", &s.id, "--question", &raw_q, "--answer", &raw_a]);
    let original = id(&run());
    let path = s
        .logs()
        .join(format!("{}.json", original.split_once('.').unwrap().1));
    let mut old = s.record(&original);
    // Before D32, the file stored both arguments exactly as received.
    old["q"] = json!(raw_q);
    old["a"] = json!(raw_a);
    let legacy_bytes = serde_json::to_vec_pretty(&old).unwrap();
    fs::write(&path, &legacy_bytes).unwrap();
    let thread = id(&s.comment(&original, &["--prompt", "더 쉽게"]));
    let count = s.files();
    let index = fs::read(s.root.join("index.tsv")).unwrap();
    let listed = s.listed();

    let retry = run();
    assert_eq!(id(&retry), original);
    assert_eq!(stderr(&retry), "unchanged\n");
    let view = s.view();
    let history = view["history"].as_array().unwrap();
    assert_eq!(history.len(), 2); // v1 and the original QA
    let qa = find(&view, "qa", 1);
    assert_eq!(qa["id"], original);
    assert_eq!(qa["q"], raw_q);
    assert_eq!(qa["a"], raw_a);
    assert_eq!(view["feedback"][0]["id"], thread);
    assert_eq!(view["feedback"][0]["entry"], original);
    assert_eq!(fs::read(&path).unwrap(), legacy_bytes);
    assert_eq!(fs::read(s.root.join("index.tsv")).unwrap(), index);
    assert_eq!(s.listed(), listed);
    assert_eq!(s.files(), count);
}

// 6. Advisory limits do not make records disappear, and reset each version.
#[test]
fn many_choices_warn_per_version_and_long_fields_are_saved() {
    let s = Store::new();
    for n in 1..=4 {
        let result = s.choice(&format!("choice {n}"), &[]);
        let entry = id(&result);
        assert_eq!(stderr(&result).contains("warn: log-many"), n == 4);
        assert_eq!(s.record(&entry)["version"], 1);
    }
    s.edit(FIRST, "The first route took !23ms.");
    stdout(&s.publish());
    let long = s.choice(&"결".repeat(61), &[]);
    assert_eq!(s.record(&id(&long))["version"], 2);
    assert!(stderr(&long).contains("warn: log-long"));
    assert!(!stderr(&long).contains("warn: log-many"));
}

// 7. Publish and patch record the changed ID pairs; history failures are best effort.
#[test]
fn version_records_cover_publish_patch_unchanged_and_io_failure() {
    let mut s = Store::init();
    let out = s.publish();
    s.id = id(&out);
    let hint = stderr(&out);
    assert_eq!(hint.lines().filter(|l| l.starts_with("hint:")).count(), 1);
    assert!(hint.contains(&format!(
        "ade --store {} log choice --help",
        quote(s.root.canonicalize().unwrap().to_str().unwrap())
    )));
    let v1 = s.view();
    let second = block(&v1, 1);
    assert_eq!(find(&v1, "version", 1)["changed_n"], 0);
    assert_eq!(find(&v1, "version", 1)["changed"], json!([]));
    s.edit(FIRST, "The first route took !23ms.");
    let update = s.publish();
    stdout(&update);
    assert!(!stderr(&update).contains("hint:"));
    let v2 = s.view();
    let published = find(&v2, "version", 2);
    assert_eq!(published["via"], "publish");
    assert_eq!(published["changed"], json!([block(&v2, 0)]));
    assert_eq!(block(&v2, 1), second);
    let count = s.files();
    let unchanged = s.publish();
    stdout(&unchanged);
    assert!(stderr(&unchanged).contains("unchanged"));
    assert!(!stderr(&unchanged).contains("hint:"));
    assert_eq!(s.files(), count);

    let replacement = s.tmp.path().join("replace.md");
    fs::write(&replacement, "The second route took !11ms.\n").unwrap();
    stdout(
        &s.cmd()
            .args(["patch", &s.id, "--block", second, "--version", "2"])
            .arg(&replacement)
            .output()
            .unwrap(),
    );
    let v3 = s.view();
    let patched = find(&v3, "version", 3);
    assert_eq!(patched["via"], "patch");
    assert_eq!(patched["changed"], json!([second]));

    fs::rename(s.logs(), s.dir().join("original-log")).unwrap();
    fs::write(s.logs(), "not a directory").unwrap();
    s.edit("The first route took !23ms.", "The first route took !22ms.");
    let out = s.publish();
    assert_eq!(id(&out), s.id);
    assert!(stderr(&out).contains("warn: log-write"));
    assert_eq!(s.view()["version"], 4);
}

// 8. Removed blocks stop linking, without rewriting the recorded change count.
#[test]
fn projection_filters_removed_blocks_but_keeps_historical_counts() {
    let s = Store::new();
    s.edit(SECOND, "The second route took !11ms.");
    stdout(&s.publish());
    let v2 = s.view();
    let removed = block(&v2, 1);
    assert_eq!(find(&v2, "version", 2)["changed"], json!([removed]));
    let choice = id(&s.choice("retry", &["--block", removed]));
    assert_eq!(find(&s.view(), "choice", 2)["block"], removed);
    s.edit(
        &format!("\n## {OTHER_HEADING}\nThe second route took !11ms.\n"),
        "",
    );
    stdout(&s.publish());
    let view = s.view();
    assert_eq!(find(&view, "choice", 2)["id"], choice);
    assert!(find(&view, "choice", 2)["block"].is_null());
    assert_eq!(find(&view, "version", 2)["changed"], json!([]));
    assert_eq!(find(&view, "version", 2)["changed_n"], 1);
    assert_eq!(s.record(&choice)["block"], removed);
}

// 9. Hiding is a tombstone; feedback and publication/reading state survive.
#[test]
fn hide_is_idempotent_and_keeps_referencing_comments() {
    let s = Store::new();
    let choice = id(&s.choice("retry", &[]));
    let thread = id(&s.comment(&choice, &["--body", "feedback"]));
    let before = s.listed();
    let index = fs::read(s.root.join("index.tsv")).unwrap();
    let hide = id(&s.run(&["log", "hide", &choice]));
    assert_eq!(s.record(&hide)["target"], choice);
    let files = s.files();
    let retry = s.run(&["log", "hide", &choice]);
    assert_eq!(id(&retry), hide);
    assert_eq!(stderr(&retry), "unchanged\n");
    reject(&s.run(&["log", "hide", &format!("{}.{:032x}", s.id, 0)]));
    assert_eq!(s.files(), files);
    let v = s.view();
    assert_eq!(v["history"].as_array().unwrap().len(), 1);
    assert_eq!(v["history"][0]["kind"], "version");
    assert_eq!(v["feedback"][0]["entry"], choice);
    assert_eq!(v["feedback"][0]["id"], thread);
    assert!(s.show(&thread).contains("About: choice"));
    assert_eq!(
        v["history"],
        parse(&s.run(&["log", "list", &s.id, "--json"]))
    );
    assert_eq!(s.listed(), before);
    assert_eq!(fs::read(s.root.join("index.tsv")).unwrap(), index);
    assert_ne!(id(&s.choice("retry", &[])), choice);
}

// 10. Only the matching presets are available; entry replies remain feedback.
#[test]
fn comment_entry_presets_validate_artifact_kind_and_switch_index() {
    let s = Store::new();
    let choice = id(&s.choice("retry", &[]));
    let qa = id(&s.qa("because"));
    let why = id(&s.comment(&choice, &["--prompt", "왜"]));
    let simpler = id(&s.comment(&qa, &["--prompt", "더 쉽게"]));
    let switch = id(&s.comment(&choice, &["--switch", "0"]));
    for (entry, args) in [
        (choice.as_str(), ["--prompt", "더 쉽게"]),
        (&qa, ["--prompt", "왜"]),
        (&qa, ["--switch", "0"]),
        (&choice, ["--switch", "5"]),
        ("other.00000000000000000000000000000000", ["--prompt", "왜"]),
    ] {
        reject(&s.comment(entry, &args));
    }
    let v = s.view();
    assert!(
        !s.comment(&choice, &["--block", block(&v, 0), "--body", "x"])
            .status
            .success()
    );
    assert_eq!(v["pins"], json!([]));
    let feedback = v["feedback"].as_array().unwrap();
    assert_eq!(feedback.len(), 3);
    for (n, (id, entry, intent, body)) in [
        (
            &why,
            &choice,
            "ask",
            "이 선택을 왜 했는지 더 풀어서 설명해 주세요.",
        ),
        (
            &simpler,
            &qa,
            "ask",
            "이 답이 이해되지 않습니다. 더 쉽게 설명해 주세요.",
        ),
        (
            &switch,
            &choice,
            "switch",
            "선택을 바꿔 주세요: retry → three",
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let f = &feedback[n];
        assert_eq!(
            (&f["id"], &f["entry"], &f["intent"], &f["body"]),
            (&json!(id), &json!(entry), &json!(intent), &json!(body))
        );
    }
}

// 11. Three delivered texts share the existing quoting rules.
#[test]
fn agent_delivery_distinguishes_questions_changes_and_feedback_and_quotes_commands() {
    let s = Store::new();
    let what = "owner's '$(echo x)'";
    let pick = "-first 'route'";
    let other = "second 'route'";
    let choice = id(&s.run(&[
        "log",
        "choice",
        &s.id,
        "--what",
        what,
        "--pick",
        pick,
        "--over",
        &format!("{other}: costs more"),
        "--why",
        "lower cost",
    ]));
    let ask = id(&s.comment(&choice, &["--prompt", "왜"]));
    let switch = id(&s.comment(&choice, &["--switch", "0"]));
    let feedback = id(&s.comment(&choice, &["--body", "Owner's question"]));
    let ask_message = s.show(&ask);
    assert!(ask_message.starts_with("[Artifact question]"));
    let about = format!("About: choice {choice} · {what:?} → picked {pick:?} over {other:?}");
    assert!(ask_message.contains(&format!("Comment: {ask}\n{about}\n")));
    for prefix in ["Draft:", "Publish:", "Patch:", "Log:"] {
        assert!(!ask_message.lines().any(|l| l.starts_with(prefix)));
    }
    let invocation = format!(
        "ade --store {}",
        quote(s.root.canonicalize().unwrap().to_str().unwrap())
    );
    assert!(ask_message.contains(&format!(
        "Reply: {invocation} comment reply --resolve --body '<your answer>' -- {}",
        quote(&ask)
    )));
    let change = s.show(&switch);
    assert!(change.starts_with("[Artifact change]"));
    assert!(change.contains(&format!("{about}\n선택을 바꿔 주세요: {what} → {other}")));
    assert!(change.contains(&format!(
        "Publish: {invocation} publish --id={} -- {}",
        quote(&s.id),
        quote(s.draft.canonicalize().unwrap().to_str().unwrap())
    )));
    let log = format!(
        "Log: {invocation} log choice {} --what {} --pick {} --over {} --why '<reason>'",
        quote(&s.id),
        quote(what),
        quote(other),
        quote(&format!("{pick}: <why it lost>"))
    );
    assert!(change.lines().any(|line| line == log));
    assert!(!change.contains("--resolve"));
    let normal = s.show(&feedback);
    assert!(normal.starts_with("[Artifact feedback]"));
    assert!(normal.contains(&format!("{about}\nOwner's question")));
    assert!(normal.contains("answer in the reply and change nothing"));
    assert!(s.view()["feedback"][2].get("intent").is_none());
    let qa = id(&s.qa("because"));
    let question = id(&s.comment(&qa, &["--prompt", "더 쉽게"]));
    assert!(s.show(&question).contains(&format!(
        "About: qa {qa} · \"Why was the latency measured?\""
    )));
}

// 12. Reply and resolve use legacy-readable records; a second reply does not re-resolve.
#[test]
fn reply_resolve_changes_state_once_and_keeps_the_600_character_answer_limit() {
    let s = Store::new();
    let choice = id(&s.choice("retry", &[]));
    let thread = id(&s.comment(&choice, &["--prompt", "왜"]));
    assert_eq!(s.listed()["open_pins"], 1);
    let reply = |body: &str| s.run(&["comment", "reply", &thread, "--resolve", "--body", body]);
    assert!(reject(&reply(&"답".repeat(601))).contains("600 characters"));
    let first = id(&reply(&"답".repeat(600)));
    let v = s.view();
    assert_eq!(s.listed()["open_pins"], 0);
    assert_eq!(v["feedback"][0]["resolved"], true);
    assert_eq!(v["feedback"][0]["replies"].as_array().unwrap().len(), 1);
    assert_eq!(v["feedback"][0]["replies"][0]["id"], first);
    let second = id(&reply("one more fact"));
    let v = s.view();
    assert_eq!(v["feedback"][0]["replies"][1]["id"], second);
    let records = s.dir().join("comments");
    let mut records: Vec<Value> = fs::read_dir(records)
        .unwrap()
        .map(|file| serde_json::from_slice(&fs::read(file.unwrap().path()).unwrap()).unwrap())
        .collect();
    records.sort_by_key(|r| r["seq"].as_u64().unwrap());
    assert_eq!(
        records
            .iter()
            .map(|r| r["action"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["add", "reply", "resolve", "reply"]
    );
    assert!(records.iter().all(|r| r.get("resolve").is_none()));
    assert_eq!(records[2]["thread"], thread);
    assert_eq!(s.listed()["open_pins"], 0);
}

#[test]
fn mixed_comment_history_replays_an_r1_reply_followed_by_an_old_resolve() {
    let s = Store::new();
    let entry = id(&s.choice("retry", &[]));
    let thread = id(&s.comment(&entry, &["--prompt", "왜"]));
    let records = s.dir().join("comments");
    let legacy_reply = || {
        let reply = id(&s.run(&["comment", "reply", &thread, "--body", "An answer from r1"]));
        let path = records.join(format!("{}.json", reply.split_once('.').unwrap().1));
        let mut r1: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        r1["resolve"] = json!(true);
        fs::write(&path, serde_json::to_vec(&r1).unwrap()).unwrap();
        (reply, path, r1)
    };
    let (reply, reply_path, r1) = legacy_reply();
    assert_eq!(s.view()["feedback"][0]["resolved"], true);

    // The older CLI sees the reply but not its new flag, so it adds a normal resolve.
    let suffix = "00000000000000000000000000000001";
    let resolve = json!({
        "id": format!("{}.{suffix}", s.id), "seq": 3, "created_ms": r1["created_ms"],
        "action": "resolve", "thread": thread,
    });
    fs::write(
        records.join(format!("{suffix}.json")),
        serde_json::to_vec(&resolve).unwrap(),
    )
    .unwrap();
    let view = s.view();
    assert_eq!(view["feedback"][0]["resolved"], true);
    assert_eq!(view["feedback"][0]["replies"][0]["id"], reply);
    assert_eq!(
        fs::read(&reply_path).unwrap(),
        serde_json::to_vec(&r1).unwrap()
    );
    assert!(reject(&s.run(&["comment", "resolve", &thread])).contains("already resolved"));

    stdout(&s.run(&["comment", "reopen", &thread]));
    legacy_reply();
    assert_eq!(s.view()["feedback"][0]["resolved"], true);
    stdout(&s.run(&["comment", "reopen", &thread]));
    let events: HashMap<_, _> = fs::read_dir(&records)
        .unwrap()
        .map(|file| {
            let r: Value =
                serde_json::from_slice(&fs::read(file.unwrap().path()).unwrap()).unwrap();
            (
                r["seq"].as_u64().unwrap(),
                r["action"].as_str().unwrap().to_owned(),
            )
        })
        .collect();
    assert_eq!(events[&6], "resolve");
    assert_eq!(events[&7], "reopen");
    assert_eq!(s.view()["feedback"][0]["resolved"], false);
}

// 13. The hook stays silent without a matching author, and never calls hc on a miss.
#[cfg(unix)]
#[test]
fn remind_checks_index_before_hc_and_matches_the_creation_time() {
    use std::os::unix::fs::PermissionsExt;
    let mut s = Store::init();
    let probe = s.tmp.path().join("hc-called");
    let hc = s.tmp.path().join("hc");
    fs::write(&hc, "#!/bin/sh\n[ \"$1 $2 $3\" = \"get --json $HC_TERMINAL_ID\" ] || exit 50\nprintf 'called\\n' >> \"$PROBE\"\nprintf '{\"address\":\"%s\",\"created_ms\":%s,\"name\":\"Writer\"}\\n' \"$HC_TERMINAL_ID\" \"$BORN\"\n").unwrap();
    fs::set_permissions(&hc, fs::Permissions::from_mode(0o755)).unwrap();
    let env = |addr: Option<&str>, born: &str, s: &Store| {
        let mut cmd = s.cmd();
        if let Some(addr) = addr {
            cmd.env("HC_TERMINAL_ID", addr);
        }
        cmd.env("PATH", s.tmp.path())
            .env("PROBE", &probe)
            .env("BORN", born);
        cmd
    };
    let remind = |addr, born, opts: &[&str], s: &Store| {
        env(addr, born, s)
            .args(["log", "remind"])
            .args(opts)
            .output()
            .unwrap()
    };
    no_output(&remind(Some("t9"), "42", &[], &s));
    assert!(!s.root.exists());
    let publish = |path: &Path, s: &Store| {
        env(Some("t9"), "42", s)
            .arg("publish")
            .arg(path)
            .output()
            .unwrap()
    };
    s.id = id(&publish(&s.draft, &s));
    let newest = s.tmp.path().join("newest.ade.md");
    fs::write(
        &newest,
        format!(
            "{}## {OTHER_HEADING}\n{SECOND}\n",
            HEAD.replace("The owner's routes", "The follow-up")
        ),
    )
    .unwrap();
    let latest = id(&publish(&newest, &s));
    // Make the latest report's sort key strictly larger even on a coarse clock.
    fs::write(
        &newest,
        fs::read_to_string(&newest)
            .unwrap()
            .replace("!12ms", "!11ms"),
    )
    .unwrap();
    stdout(&publish(&newest, &s));
    fs::remove_file(&probe).unwrap();
    no_output(&remind(None, "42", &[], &s));
    no_output(&remind(Some("t8"), "42", &["--hook", "claude"], &s));
    assert!(!probe.exists());
    no_output(&remind(Some("t9"), "999", &[], &s));
    assert_eq!(fs::read_to_string(&probe).unwrap(), "called\n");
    let note = stdout(&remind(Some("t9"), "42", &[], &s));
    assert!(note.starts_with(&format!("[ade] Only if the owner is asking a question about {latest} \"The follow-up\" or {} \"The owner's routes\": first run ", s.id)), "{note}");
    assert_eq!(note.lines().count(), 1);
    assert!(note.contains(&format!(
        "ade --store {} log qa",
        quote(s.root.canonicalize().unwrap().to_str().unwrap())
    )));
    assert!(!note.contains("600"));
    let hooked = parse(&remind(Some("t9"), "42", &["--hook", "claude"], &s));
    assert_eq!(
        hooked["hookSpecificOutput"]["hookEventName"],
        "UserPromptSubmit"
    );
    let context = hooked["hookSpecificOutput"]["additionalContext"]
        .as_str()
        .unwrap();
    assert_eq!(context, note);

    // Run the sample from the actual hook, substituting only the placeholders.
    let question = "  What's the result?";
    let raw_question = format!("\t\r\n\n{question} \t\r\n\n");
    let file = s.tmp.path().join("owner's answer.md");
    let command = context
        .split_once(": first run ")
        .unwrap()
        .1
        .split_once(" with your whole chat answer on stdin.")
        .unwrap()
        .0
        .replace("<id>", &quote(&s.id))
        .replace("'<as asked>'", &quote(&raw_question))
        + " < "
        + &quote(file.to_str().unwrap());
    let markdown = "  **결론:** 지연이 줄었다.  \r\n\r\n- 두 번째 문단은 `$HOME`을 그대로 보여 준다.\n\n```sh\necho '일치'\nEOF\n```";
    let before = s.files();
    let mut first = None;
    for answer in [
        markdown.to_owned(),
        format!("{markdown}\n"),
        format!(" \t\r\n\n{markdown} \t\r\n\n\n"),
    ] {
        fs::write(&file, &answer).unwrap();
        let stored = Command::new("/bin/bash")
            .env_remove("HC_TERMINAL_ID")
            .env("PATH", Path::new(ADE).parent().unwrap())
            .args(["-c", &command])
            .output()
            .unwrap();
        let entry = id(&stored);
        if let Some(first) = &first {
            assert_eq!(&entry, first);
            assert_eq!(stderr(&stored), "unchanged\n");
        } else {
            assert!(stored.stderr.is_empty(), "{}", stderr(&stored));
            first = Some(entry.clone());
        }
        let view = s.view();
        let qa = view["history"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["id"] == entry)
            .unwrap();
        assert_eq!(qa["q"], question);
        assert_eq!(qa["a"], markdown);
    }
    assert_eq!(s.files(), before + 1);

    let same = id(&env(Some("t9"), "42", &s)
        .args([
            "log",
            "qa",
            &s.id,
            "--question",
            "same author",
            "--answer",
            "yes",
        ])
        .output()
        .unwrap());
    let other = id(&env(Some("t8"), "12", &s)
        .args([
            "log",
            "qa",
            &s.id,
            "--question",
            "other author",
            "--answer",
            "yes",
        ])
        .output()
        .unwrap());
    let v = s.view();
    let by = |id: &str| {
        v["history"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["id"] == id)
            .unwrap()["by"]
            .clone()
    };
    assert!(by(&same).is_null());
    assert_eq!(by(&other), "Writer");
}

// 14. Broken records are skipped independently; good records stay sorted.
#[test]
fn corrupt_record_does_not_break_view_or_list() {
    let s = Store::new();
    id(&s.choice("retry", &[]));
    id(&s.qa("Because we need evidence."));
    fs::write(s.logs().join("00000000000000000000000000000000.json"), "{").unwrap();
    let out = s.run(&["view", &s.id, "--json"]);
    let v = parse(&out);
    assert!(stderr(&out).contains("warn: log-read"));
    let h = v["history"].as_array().unwrap();
    assert_eq!(h.len(), 3);
    assert!(
        h.windows(2)
            .all(|r| (r[0]["created_ms"].as_u64(), r[0]["id"].as_str())
                < (r[1]["created_ms"].as_u64(), r[1]["id"].as_str()))
    );
    assert_eq!(
        parse(&s.run(&["log", "list", &s.id, "--json"])),
        v["history"]
    );
}

fn replace_ids(v: &mut Value, ids: &HashMap<String, String>) {
    match v {
        Value::String(s) => {
            if let Some(id) = ids.get(s) {
                s.clone_from(id);
            }
        }
        Value::Array(values) => {
            for v in values {
                replace_ids(v, ids);
            }
        }
        Value::Object(fields) => {
            for v in fields.values_mut() {
                replace_ids(v, ids);
            }
        }
        _ => (),
    }
}

// 15. An old store has no history; the real fixture's golden is shared with the mod.
#[test]
fn old_store_and_history_fixture_match_schema_one() {
    let s = Store::new();
    fs::remove_dir_all(s.logs()).unwrap();
    assert_eq!(s.view()["history"], json!([]));
    assert_eq!(parse(&s.run(&["log", "list", &s.id, "--json"])), json!([]));

    let tests = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests");
    let mut v = parse(
        &Command::new("sh")
            .arg(tests.join("fixture-store.sh"))
            .arg(s.tmp.path().join("fixture-store"))
            .arg("--history-only")
            .env("ADE_BIN", ADE)
            .output()
            .unwrap(),
    );
    assert_eq!(v["schema"], 1);
    assert_eq!(v["version"], 2);
    assert_eq!(v["pins"], json!([]));
    let mut ids = HashMap::from([(
        v["id"].as_str().unwrap().to_owned(),
        "history-fixture".to_owned(),
    )]);
    let blocks = v["sections"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|s| s["blocks"].as_array().unwrap());
    for (i, block) in blocks.enumerate() {
        ids.insert(
            block["id"].as_str().unwrap().to_owned(),
            format!("b-{:032x}", i + 1),
        );
    }
    let history = v["history"].as_array_mut().unwrap();
    assert_eq!(history.len(), 5);
    const MS: u64 = 1796712345000;
    for entry in &mut *history {
        let n = match (
            entry["kind"].as_str().unwrap(),
            entry["version"].as_u64().unwrap(),
            entry["what"].as_str(),
        ) {
            ("version", 1, _) => 1,
            ("choice", 1, Some("재시도 횟수")) => 2,
            ("choice", 1, Some("멱등 키 위치")) => 3,
            ("qa", 1, _) => 4,
            ("version", 2, _) => 8,
            _ => panic!("unexpected fixture entry: {entry}"),
        };
        ids.insert(
            entry["id"].as_str().unwrap().to_owned(),
            format!("history-fixture.{n:032x}"),
        );
        entry["created_ms"] = json!(MS + n);
    }
    history.sort_by_key(|r| r["created_ms"].as_u64().unwrap());
    assert_eq!(v["feedback"].as_array().unwrap().len(), 1);
    let thread = &mut v["feedback"][0];
    assert_eq!(thread["intent"], "ask");
    assert_eq!(thread["resolved"], true);
    ids.insert(
        thread["id"].as_str().unwrap().to_owned(),
        format!("history-fixture.{:032x}", 6),
    );
    thread["created_ms"] = json!(MS + 6);
    assert_eq!(thread["replies"].as_array().unwrap().len(), 1);
    let reply = &mut thread["replies"][0];
    ids.insert(
        reply["id"].as_str().unwrap().to_owned(),
        format!("history-fixture.{:032x}", 7),
    );
    reply["created_ms"] = json!(MS + 7);
    replace_ids(&mut v, &ids);
    assert_eq!(v["feedback"][0]["entry"], v["history"][1]["id"]);
    v["published_ms"] = json!(MS + 8);
    v["author"]["cwd"] = json!("/fixture");
    let golden = tests.join("golden/history.view.json");
    if std::env::var_os("ADE_UPDATE_GOLDENS").is_some() {
        fs::write(
            &golden,
            format!("{}\n", serde_json::to_string_pretty(&v).unwrap()),
        )
        .unwrap();
    }
    let expected: Value = serde_json::from_slice(&fs::read(golden).unwrap()).unwrap();
    assert_eq!(v, expected);
}
