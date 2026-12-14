//! A report is for someone who did not see the work: it says what the work was
//! for, and it does not lean on names that only the work knows.
use std::{fs, process::Command};

fn ade(root: &std::path::Path, args: &[&str]) -> (String, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_ade"))
        .env_remove("HC_TERMINAL_ID")
        .env("PATH", "")
        .args(["--store", root.join("store").to_str().unwrap()])
        .args(args)
        .current_dir(root)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    (
        String::from_utf8(out.stdout).unwrap(),
        String::from_utf8(out.stderr).unwrap(),
    )
}

fn report(goal: &str, body: &str) -> String {
    format!(
        "# 목록에서 보고서를 바로 알아본다\n{goal}> 카드가 결론까지 보여 준다.\nstatus: info\nask: none\nrisk: none\ngaps: none\n\n## 카드가 보고서의 결론을 그린다\n{body}\n"
    )
}

/// The codes of the two checks, with the label each one names.
fn found(goal: &str, body: &str) -> Vec<String> {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("r.ade.md"), report(goal, body)).unwrap();
    let (_, err) = ade(dir.path(), &["check", "r.ade.md"]);
    err.lines()
        .filter_map(|l| {
            let (_, warning) = l.split_once(": warn: ")?;
            let (code, rest) = warning.split_once(": ")?;
            match code {
                "inner-label" => Some(rest.split('"').nth(1)?.into()),
                "goal-missing" | "goal-long" => Some(code.into()),
                _ => None,
            }
        })
        .collect()
}

const GOAL: &str = "goal: 보고서를 열지 않고 알아보게 한다. 제목만으로는 구별이 안 됐다.\n";

#[test]
fn a_report_says_what_the_work_was_for_or_that_the_material_does_not() {
    assert_eq!(found("", "본문이다."), ["goal-missing"]);
    assert_eq!(found(GOAL, "본문이다."), [""; 0]);
    assert_eq!(found("goal: none\n", "본문이다."), [""; 0]);
    let long = format!("goal: {}\n", "가".repeat(91));
    assert_eq!(found(&long, "본문이다."), ["goal-long"]);
}

#[test]
fn a_label_only_the_work_knows_is_reported_once_wherever_the_reader_meets_it() {
    for (body, labels) in [
        ("S15는 r2에서 끝났다. S15를 닫는다.", &["S15", "r2"][..]),
        ("D3과 #0f31b5를 본다.", &["D3", "#0f31b5"]),
        ("| 안건 | 판정 |\n|---|---|\n| D1 | 유지 |", &["D1"]),
        ("- 첫 구현(r1)은 실패했고 r1을 고쳤다", &["r1"]),
    ] {
        assert_eq!(found(GOAL, body), labels, "{body}");
    }
    assert_eq!(
        found("goal: S15를 끝낸다. 카드가 없었다.\n", "본문이다."),
        ["S15"]
    );
}

#[test]
fn an_explained_label_a_known_name_code_and_the_sources_are_left_alone() {
    for body in [
        "보고서 카드 작업(S15)을 끝냈다.",
        "S15(보고서 카드 작업)를 끝냈다.",
        "S3에 올리고 P1 장애로 묶었다.",
        "`r1` 폴더를 지웠다.",
        "GMN-3402, gpt-6, v2, 1r3, sha256, MX3를 본다.",
        "본문이다.\n\n## 출처\n- S15 r1 기록",
    ] {
        assert_eq!(found(GOAL, body), [""; 0], "{body}");
    }
}

#[test]
fn the_goal_reaches_the_viewer_and_the_outline_and_old_reports_stay_as_they_were() {
    let dir = tempfile::tempdir().unwrap();
    for (name, goal) in [("new", GOAL), ("none", "goal: none\n"), ("old", "")] {
        fs::write(
            dir.path().join(format!("{name}.ade.md")),
            report(goal, "S15 본문이다."),
        )
        .unwrap();
        let (id, _) = ade(dir.path(), &["publish", "--new", &format!("{name}.ade.md")]);
        let id = id.split_whitespace().next().unwrap();
        let view: serde_json::Value =
            serde_json::from_str(&ade(dir.path(), &["view", id, "--json"]).0).unwrap();
        let outline = ade(dir.path(), &["outline", id]).0;
        match name {
            "new" => {
                assert_eq!(
                    view["head"]["goal"]["t"],
                    GOAL.trim().trim_start_matches("goal: ")
                );
                assert!(outline.contains(GOAL), "{outline}");
            }
            _ => assert!(view["head"].get("goal").is_none(), "{name}"),
        }
        // Advice for the author of a new version, not a fault of this one.
        assert_eq!(
            view["warnings"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|w| {
                    matches!(w["code"].as_str().unwrap(), "goal-missing" | "inner-label")
                })
                .count(),
            0,
            "{name}"
        );
    }
}
