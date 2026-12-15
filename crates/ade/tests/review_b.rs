use serde_json::{Value, json};
use std::{
    fs,
    io::Write,
    path::PathBuf,
    process::{Command, Output, Stdio},
};

const HEAD: &str = "# Gate review fixture\n> The report records a result.\nstatus: partial\nask: none\nrisk: none\ngaps: none\n\n";

struct Case {
    _tmp: tempfile::TempDir,
    draft: PathBuf,
    store: PathBuf,
}

impl Case {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        Self {
            draft: tmp.path().join("draft.ade.md"),
            store: tmp.path().join("store"),
            _tmp: tmp,
        }
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_ade"));
        command
            .env_remove("HC_TERMINAL_ID")
            .env("PATH", "")
            .arg("--store")
            .arg(&self.store)
            .args(args);
        command
    }

    fn run(&self, args: &[&str]) -> Output {
        self.command(args).output().unwrap()
    }

    fn check(&self, source: &str) -> Output {
        fs::write(&self.draft, source).unwrap();
        self.run(&["check", self.draft.to_str().unwrap()])
    }

    fn publish(&self) -> Output {
        self.run(&["publish", self.draft.to_str().unwrap()])
    }

    fn view(&self, source: &str) -> Value {
        fs::write(&self.draft, source).unwrap();
        let published = self.publish();
        value(&self.run(&["view", pass(&published).trim(), "--json"]))
    }

    fn patch(&self, id: &str, block: &str, text: &str) -> Output {
        self.run_patch(id, block, "1", text)
    }

    fn run_patch(&self, id: &str, block: &str, version: &str, text: &str) -> Output {
        let mut child = self
            .command(&["patch", id, "--version", version, "--block", block, "-"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(text.as_bytes())
            .unwrap();
        child.wait_with_output().unwrap()
    }
}

fn pass(out: &Output) -> &str {
    assert!(out.status.success(), "{}", stderr(out));
    std::str::from_utf8(&out.stdout).unwrap()
}
fn value(out: &Output) -> Value {
    serde_json::from_str(pass(out)).unwrap()
}
fn stderr(out: &Output) -> &str {
    std::str::from_utf8(&out.stderr).unwrap()
}
fn has(out: &Output, diagnostic: &str) -> bool {
    stderr(out).contains(diagnostic)
}

#[test]
fn b01_state_aliases_and_mixed_column_word_warnings() {
    let c = Case::new();
    let body = "::states\n| 사례 | 검사값 |\n|---|---|\n| 1 | 안됨 |\n| 2 | 성공 |\n| 3 | 확인됨 |\n| 4 | 완료 |\n| 5 | 불가 |\n| 6 | 실패함 |\n::";
    let view = c.view(&format!("{HEAD}{body}\n"));
    let matrix = &view["sections"][0]["blocks"][0];
    let tones = matrix["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["cells"][1]["tone"].clone())
        .collect::<Vec<_>>();
    let mut cases = Vec::new();
    for (name, warn) in [
        ("검사값", true),
        ("비고", false),
        ("근거", false),
        ("메모", false),
    ] {
        let report = format!(
            "{HEAD}::states\n| 항목 | {name} |\n|---|---|\n| 됨 | 됨 |\n| 실패 | 성골 |\n| 주석 | |\n::\n"
        );
        let check = c.check(&report);
        pass(&check);
        let warnings = stderr(&check)
            .lines()
            .filter(|l| l.contains("warn: state-word:"))
            .collect::<Vec<_>>();
        cases.push((
            name,
            warn,
            warnings.iter().any(|w| {
                w.contains("성골")
                    && w.contains(name)
                    && ["안됨", "성공", "확인됨", "완료", "불가", "실패함"]
                        .iter()
                        .all(|s| w.contains(s))
            }),
        ));
    }
    assert_eq!(tones, ["hi", "gd", "gd", "gd", "hi", "hi"]);
    assert!(
        cases.iter().all(|(_, expected, got)| expected == got),
        "{cases:?}"
    );
}

#[test]
fn b02_named_state_columns_with_all_empty_cells_stay_unverified() {
    let c = Case::new();
    let source = format!(
        "{HEAD}::states\n| 항목 | 표시 | 확인 | 결과 | 상태 | 메모 |\n|---|---|---|---|---|---|\n| 검증 A | | | | | |\n::\n"
    );
    let view = c.view(&source);
    let block = &view["sections"][0]["blocks"][0];
    assert_eq!(
        block["state_cols"],
        json!([false, true, true, true, true, false])
    );
    for i in 1..5 {
        assert_eq!(
            block["rows"][0]["cells"][i],
            json!({"t":"미확인", "tone":"wn"})
        );
    }
    assert_eq!(block["band"]["groups"][0]["label"], "일부 미확인");
    assert_eq!(block["band"]["groups"][0]["unknown"], 4);
}

#[test]
fn b03_hidden_zero_state_groups_still_fact_check_verdict_counts() {
    let c = Case::new();
    let mut results = Vec::new();
    for (claim, expected) in [
        ("안 된 것 3개.", true),
        ("일부 미확인 3개.", true),
        ("남은 확인 3개.", true),
        ("안 된 것 0개.", false),
    ] {
        let head = HEAD.replace("The report records a result.", claim);
        let source = format!("{head}::states\n| 항목 | 결과 |\n|---|---|\n| Item | 됨 |\n::\n");
        let checked = c.check(&source);
        pass(&checked);
        let view = c.view(&source);
        let groups = view["sections"][0]["blocks"][0]["band"]["groups"]
            .as_array()
            .unwrap();
        assert_eq!(groups.len(), 1, "empty groups stay hidden in the band");
        results.push((claim, expected, has(&checked, "states summary derives 0")));
    }
    assert!(
        results.iter().all(|(_, expected, got)| expected == got),
        "{results:?}"
    );
}

#[test]
fn f6_states_count_explicit_unverified_items_before_falling_back_to_state_cells() {
    let c = Case::new();
    for (rows, remaining) in [
        (
            "| 첫째 | 미확인 | 됨 | 로그인 |\n| 둘째 | 미확인 | 됨 | 결제 |",
            2,
        ),
        (
            "| 첫째 | 미확인 | ? | `a,b`, 키 변경 · 재시도 |\n| 둘째 | 미확인 | ? | |",
            5,
        ),
        (
            "| 첫째 | 미확인 | ? | ? |\n| 둘째 | 미확인 | ? | 미확인 |",
            6,
        ),
    ] {
        let source = |claim| {
            format!(
                "{}::states\n| 항목 | 상태 | 결과 | 미확인 |\n|---|---|---|---|\n{rows}\n::\n",
                HEAD.replace(
                    "The report records a result.",
                    &format!("남은 확인 {claim}개다.")
                )
            )
        };
        let correct = source(remaining);
        let view = c.view(&correct);
        let band = &view["sections"][0]["blocks"][0]["band"]["groups"][0];
        assert_eq!(band["count"], 2);
        assert_eq!(band["unknown"], remaining, "{rows}");
        for (claim, warns) in [(remaining, false), (remaining + 1, true)] {
            let out = c.check(&source(claim));
            pass(&out);
            assert_eq!(has(&out, "warn: derived-number:"), warns, "{rows}");
            if warns {
                assert!(has(&out, &format!("states summary derives {remaining}")));
            }
        }
    }
}

#[test]
fn b04_number_lints_accept_hangul_immediately_after_units() {
    let c = Case::new();
    let mut results = Vec::new();
    for (a, b, expected) in [
        ("12ms였다", "12 ms로", true),
        ("12ms였다", "12msLabel", false),
        ("12건이다", "12건으로", true),
    ] {
        let source = format!("{HEAD}First measurement: {a}.\n\nSecond measurement: {b}.\n");
        let out = c.check(&source);
        pass(&out);
        results.push((a, b, expected, has(&out, "warn: dup-number:")));
    }
    for (claim, expected) in [
        ("안 된 것 3개다.", true),
        ("안 된 것 3항목으로 잡혔다.", true),
        ("안 된 것 1개였다.", false),
        ("안 된 것 3개XYZ.", false),
    ] {
        let head = HEAD.replace("The report records a result.", claim);
        let source = format!("{head}::states\n| 항목 | 결과 |\n|---|---|\n| Item | 안 됨 |\n::\n");
        let out = c.check(&source);
        pass(&out);
        results.push((
            claim,
            "derived-number",
            expected,
            has(&out, "warn: derived-number:"),
        ));
    }
    assert!(
        results.iter().all(|(_, _, expected, got)| expected == got),
        "{results:?}"
    );
}

#[test]
fn b05_only_attached_marks_count_and_bare_state_mark_is_an_error() {
    let c = Case::new();
    let stats = "::stats\nA | ! 480ms\nB | ! 460ms\nC | ! 470ms\n::";
    let check = c.check(&format!("{HEAD}{stats}\n"));
    pass(&check);
    let view = c.view(&format!("{HEAD}{stats}\n"));
    let datum = &view["sections"][0]["blocks"][0]["rows"][0]["series"][0];
    assert_eq!(datum["v"], "! 480ms");
    assert!(datum["m"].is_null());
    let block = |word| format!("{HEAD}::states\n| 항목 | 결과 |\n|---|---|\n| A | {word} |\n::\n");
    let invalid = c.check(&block("!"));
    pass(&c.check(&block("!안 됨")));
    pass(&c.check(&block("!됨")));
    assert_eq!(
        (
            has(&check, "warn: many-marks:"),
            invalid.status.code(),
            has(&invalid, "error: state-mark:")
        ),
        (false, Some(1), true)
    );
    assert!(has(&invalid, "!실패") && has(&invalid, "!통과"));
}

#[test]
fn b06_diagnostics_suggest_the_right_fix_and_patch_lines_are_relative() {
    let c = Case::new();
    let duplicate = c.check(&HEAD.replace("status: partial", "status: partial\nstatus: invalid"));
    let invalid_status = c.check(&HEAD.replace("status: partial", "status: invalid"));
    let malformed = c.check(&format!(
        "{HEAD}::stats title=\"unclosed\nReading | 42ms\n::\n"
    ));
    let unclosed = c.check(&format!("{HEAD}::stats\nMissing row separator\n"));
    let view = c.view(&format!(
        "{HEAD}## The first finding\nFirst paragraph.\n\n::stats\nMeasured | 42ms\n::\n"
    ));
    let patch = c.patch(
        view["id"].as_str().unwrap(),
        view["sections"][0]["blocks"][1]["id"].as_str().unwrap(),
        "::stats\nMissing row separator\n::",
    );
    let duplicate_errors = stderr(&duplicate)
        .lines()
        .filter(|l| l.contains(": error: "))
        .collect::<Vec<_>>();
    let unclosed_errors = stderr(&unclosed)
        .lines()
        .filter(|l| l.contains(": error: "))
        .collect::<Vec<_>>();
    let status_fix = stderr(&invalid_status)
        .lines()
        .find_map(|l| {
            l.split_once(" | fix: ")
                .filter(|(d, _)| d.contains("error: header-status:"))
        })
        .unwrap()
        .1;
    let flags = [
        (
            "duplicate",
            duplicate_errors.len() == 1
                && has(&duplicate, "duplicate status:")
                && has(&duplicate, "remove the second"),
        ),
        (
            "status",
            ["done", "partial", "blocked", "needs-decision", "info"]
                .into_iter()
                .all(|s| status_fix.contains(s)),
        ),
        ("attr", has(&malformed, "quote the value")),
        (
            "unclosed",
            unclosed_errors.len() == 1 && has(&unclosed, "error: block-unclosed:"),
        ),
        (
            "patch",
            patch.status.code() == Some(1) && has(&patch, "-:2: error: row:"),
        ),
    ];
    assert!(
        flags.iter().all(|(_, ok)| *ok),
        "{flags:?}\nPATCH: {}",
        stderr(&patch)
    );
}

#[test]
fn b07_check_validates_images_and_figures_like_publish_without_assets() {
    let c = Case::new();
    fs::write(
        c._tmp.path().join("valid.svg"),
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="12" height="12"/>"#,
    )
    .unwrap();
    let source = format!(
        "{HEAD}![Missing](missing.svg)\n\n![Valid](valid.svg)\n\n::figure lang=svg alt=Diagram\nnot SVG\n::\n"
    );
    let check = c.check(&source);
    pass(&check);
    assert!(!c.store.exists());
    assert_eq!(
        fs::read_dir(c._tmp.path()).unwrap().count(),
        2,
        "check must not write adjacent assets either"
    );
    let publish = c.publish();
    pass(&publish);
    let warnings = |out: &Output| {
        stderr(out)
            .lines()
            .filter(|line| line.contains("warn: image:") || line.contains("warn: figure-fallback:"))
            .map(str::to_owned)
            .collect::<Vec<_>>()
    };
    assert_eq!(warnings(&check), warnings(&publish));
    assert_eq!(warnings(&check).len(), 2, "{}", stderr(&check));
    assert!(has(
        &check,
        "warn: image: image is not a readable local file"
    ));
}

#[test]
fn b08_plain_report_faces_fall_back_to_visible_content() {
    let mut observed = Vec::new();
    for (body, expected) in [
        (
            "- Ignore the list when there is a table.\n\n| Task | Result |\n|---|---|\n| **Fix A** | `passed` |\n| B | pending |",
            "Fix A · passed",
        ),
        (
            "1. **Review**\n   the result.\n2. Continue later.",
            "Review the result.",
        ),
        (
            "## 부록 기록\n\nFirst sentence there. Another sentence follows.",
            "First sentence there.",
        ),
        (
            "![Only an image](missing.svg)",
            "The report records a result.",
        ),
        ("", "The report records a result."),
    ] {
        let c = Case::new();
        let view = c.view(&format!("{HEAD}{body}\n"));
        let list = value(&c.run(&["list", "--json"]));
        let face = &list["ended"]["rows"][0]["face"];
        assert!(face["block"].is_null());
        observed.push((body, expected, face["lead"].clone()));

        let mut old = face.clone();
        old["lead"] = Value::Null;
        let bytes = serde_json::to_vec(&old).unwrap();
        let cached = c
            .store
            .join("a")
            .join(view["id"].as_str().unwrap())
            .join("v/1/face.json");
        fs::write(&cached, &bytes).unwrap();
        assert_eq!(
            value(&c.run(&["list", "--json"])),
            list,
            "old empty face rebuilds in memory"
        );
        assert_eq!(fs::read(cached).unwrap(), bytes);
    }
    assert!(
        observed.iter().all(|(_, expected, got)| got == expected),
        "{observed:?}"
    );
}

#[test]
fn legacy_state_face_rebuilds_without_changing_public_schema_or_store() {
    for (cell, expected) in [("", "일부 미확인"), ("실패함", "안 된 것")] {
        let c = Case::new();
        let view = c.view(&format!(
            "{HEAD}## One state\n::states\n| 항목 | 결과 |\n|---|---|\n| 검사 A | {cell} |\n::\n"
        ));
        let id = view["id"].as_str().unwrap();
        let path = c.store.join("a").join(id).join("v/1/face.json");
        let mut old: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        old.as_object_mut().unwrap().remove("projection");
        old["block"]["band"]["groups"][0]["label"] = json!("전부 확인됨");
        let bytes = serde_json::to_vec(&old).unwrap();
        fs::write(&path, &bytes).unwrap();
        let list = value(&c.run(&["list", "--json"]));
        let face = &list["ended"]["rows"][0]["face"];
        assert_eq!(face["block"]["band"]["groups"][0]["label"], expected);
        assert_eq!(face["face"], 2);
        assert!(face.get("projection").is_none());
        assert_eq!(fs::read(path).unwrap(), bytes);
        assert_eq!(list["ended"]["rows"][0]["version"], 1);
    }
}

#[test]
fn f6_projection_one_face_recomputes_unknown_on_an_existing_revision() {
    let c = Case::new();
    let head = HEAD.replace("The report records a result.", "남은 확인 2개다.");
    let view = c.view(&format!("{head}## 아직 확인하지 못한 두 항목\n::states\n| 항목 | 상태 | 결과 | 미확인 |\n|---|---|---|---|\n| 첫째 | 미확인 | 됨 | 로그인 |\n| 둘째 | 미확인 | 됨 | 결제 |\n::\n"));
    let id = view["id"].as_str().unwrap();
    let unknown = &view["sections"][0]["blocks"][0]["band"]["groups"][0]["unknown"];
    assert_eq!(unknown, 2);
    let dir = c.store.join("a").join(id);
    let path = dir.join("v/1/face.json");
    let mut old: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    old["projection"] = json!(1);
    old["block"]["band"]["groups"][0]["unknown"] = json!(4);
    let bytes = serde_json::to_vec(&old).unwrap();
    fs::write(&path, &bytes).unwrap();
    let metadata = fs::read(dir.join("meta.json")).unwrap();

    let list = value(&c.run(&["list", "--json"]));
    let row = &list["ended"]["rows"][0];
    assert_eq!(row["version"], 1);
    assert_eq!(row["face"]["face"], 2);
    assert!(row["face"].get("projection").is_none());
    assert_eq!(
        &row["face"]["block"]["band"]["groups"][0]["unknown"],
        unknown
    );
    assert_eq!(fs::read(path).unwrap(), bytes);
    assert_eq!(fs::read(dir.join("meta.json")).unwrap(), metadata);
}

#[test]
fn legacy_state_pin_uses_original_cells_not_the_rendered_placeholder() {
    let c = Case::new();
    let states = "::states\n| 항목 | 결과 |\n|---|---|\n| 검사 A | |\n::";
    let view = c.view(&format!("{HEAD}## One state\n{states}\n"));
    let id = view["id"].as_str().unwrap();
    let block = view["sections"][0]["blocks"][0]["id"].as_str().unwrap();
    let add = c.run(&[
        "comment",
        "add",
        id,
        "--block",
        block,
        "--version",
        "1",
        "--row",
        "0",
        "--body",
        "See the blank",
    ]);
    let pin = pass(&add).trim();
    let suffix = pin.split_once('.').unwrap().1;
    let record = c
        .store
        .join("a")
        .join(id)
        .join("comments")
        .join(format!("{suffix}.json"));
    let mut old: Value = serde_json::from_slice(&fs::read(&record).unwrap()).unwrap();
    old["anchor"]["quote"] = json!("검사 A | ");
    old["row_key"] = json!(["검사 A", ""]);
    let bytes = serde_json::to_vec(&old).unwrap();
    fs::write(&record, &bytes).unwrap();

    let inspect = || value(&c.run(&["view", id, "--json"]))["pins"][0].clone();
    let show = || c.run(&["comment", "show", pin, "--for-agent"]);
    let first = inspect();
    assert_eq!(first["anchor"]["quote"], "검사 A | ");
    assert_eq!(first["location"]["row"], 0);
    assert!(pass(&show()).contains("Patch:"));

    // The explicit word has exactly the same rendering as an empty result.
    // It must not capture a pin whose actual source cells were ["검사 A", ""].
    let moved = states.replace("| 검사 A | |", "| 검사 A | 미확인 |\n| 검사 A | |");
    pass(&c.patch(id, block, &moved));
    assert_eq!(inspect()["location"]["row"], 1);
    let changed = moved.replace("\n| 검사 A | |", "");
    let patch = c.run_patch(id, block, "2", &changed);
    pass(&patch);
    assert_eq!(inspect()["outdated"], true);
    assert!(inspect()["location"].is_null());
    assert!(!pass(&show()).contains("Patch:"));
    assert_eq!(fs::read(record).unwrap(), bytes);
}

#[test]
fn b09_ask_long_uses_the_visible_character_limit() {
    let c = Case::new();
    let mut observed = Vec::new();
    for n in [35, 36, 37, 48] {
        let ask = format!("**{}**", "가".repeat(n));
        let source = format!(
            "{}Plain body.\n",
            HEAD.replace("ask: none", &format!("ask: {ask}"))
        );
        let out = c.check(&source);
        pass(&out);
        let warned = has(&out, "warn: ask-long:");
        if warned {
            assert!(has(&out, "ask: 캐시 키 되돌리기 승인 (5분)"));
        }
        observed.push((n, warned));
    }
    assert_eq!(observed, [(35, false), (36, false), (37, true), (48, true)]);
}

#[test]
fn b10_readme_documents_the_review_contract_and_fixture_count() {
    let readme = include_str!("../README.md");
    let missing: Vec<_> = [
        "Ended 115개",
        "--my-turn",
        "--version",
        "state-word",
        "state-mark",
        "block-unclosed",
        "ask-long",
        "figure-fallback",
    ]
    .into_iter()
    .filter(|term| !readme.contains(term))
    .collect();
    assert!(
        missing.is_empty(),
        "CLI contracts missing from README: {missing:?}"
    );
}
