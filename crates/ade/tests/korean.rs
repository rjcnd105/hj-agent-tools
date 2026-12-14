use std::{
    path::Path,
    process::{Command, Output},
};

fn ade() -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_ade"));
    command.env_remove("HC_TERMINAL_ID").env("PATH", "");
    command
}

fn fixture(name: &str) -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/korean")
        .join(format!("{name}.ade.md"))
}

fn checked(path: &Path) -> Output {
    let out = ade().arg("check").arg(path).output().unwrap();
    assert!(
        out.status.success() && String::from_utf8_lossy(&out.stdout).contains(": 0 errors"),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    out
}

fn diagnostics(out: &Output) -> Vec<(usize, &str, &str, &str)> {
    std::str::from_utf8(&out.stderr)
        .unwrap()
        .lines()
        .filter_map(|line| {
            let (at, warning) = line.split_once(": warn: ")?;
            let (code, rest) = warning.split_once(": ")?;
            if !code.starts_with("ko-") {
                return None;
            }
            let n = at.rsplit_once(':')?.1.parse().unwrap();
            let (message, fix) = rest.split_once(" | fix: ").unwrap();
            Some((n, code, message, fix))
        })
        .collect()
}

#[test]
fn punctuation_warns_on_each_mark_at_its_source_line() {
    let out = checked(&fixture("ko-punct"));
    let ds = diagnostics(&out);
    assert_eq!(
        ds.iter().map(|d| d.0).collect::<Vec<_>>(),
        [1, 3, 5, 6, 8, 10, 12, 14, 15]
    );
    for (_, code, _, fix) in ds {
        assert_eq!(code, "ko-punct");
        assert_eq!(fix, "use a comma, a period or parentheses");
    }
}

#[test]
fn direct_forms_warn_per_occurrence_and_count_repeatable_phrases_separately() {
    let out = checked(&fixture("ko-style"));
    let ds = diagnostics(&out);
    let expected = [
        (1, "에 대해", "규제를 논의한다"),
        (2, "을 통해", "분석해"),
        (4, "에 있어", "에서"),
        (7, "가지고 있", "경쟁력이 있다"),
        (9, "되어진", "된다"),
        (10, "되어지", "된다"),
        (10, "를 통해", "조사해"),
        (13, "에 의해", "AI가 만든"),
        (14, "할 수 있", "실행한다"),
        (14, "것이다", "늦어졌다"),
        (15, "할 수 있", "실행한다"),
        (18, "에 대해", "규제를 논의한다"),
        (18, "에 대해", "규제를 논의한다"),
    ];
    assert_eq!(ds.len(), expected.len(), "{ds:?}");
    for ((ln, code, message, fix), (line, phrase, direct)) in ds.into_iter().zip(expected) {
        assert_eq!((ln, code), (line, "ko-style"));
        assert!(
            message.contains(phrase) && fix.contains(direct),
            "{message} | fix: {fix}"
        );
    }
}

#[test]
fn rough_words_suggest_written_verbs() {
    let out = checked(&fixture("ko-rough"));
    let ds = diagnostics(&out);
    assert_eq!(ds.iter().map(|d| d.0).collect::<Vec<_>>(), [1, 2, 8, 10]);
    for (_, code, _, fix) in ds {
        assert_eq!(code, "ko-rough");
        assert_eq!(fix, "저장하다, 교체하다 등 문서체 동사");
    }
}

#[test]
fn source_code_sources_and_legacy_state_separator_are_exempt() {
    let out = checked(&fixture("exclusions"));
    assert!(
        diagnostics(&out).is_empty(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn quoted_fence_survives_ade_prose_block_boundaries() {
    let out = checked(&fixture("quoted-code"));
    let hits: Vec<_> = diagnostics(&out).into_iter().map(|d| (d.0, d.1)).collect();
    assert_eq!(hits, [(15, "ko-style")]);
}

#[test]
fn reviewer_original_code_and_url_fixtures_have_no_style_warnings() {
    for name in ["review-quoted", "review-url", "review-threshold"] {
        let out = checked(&fixture(name));
        assert!(
            diagnostics(&out).is_empty(),
            "{name}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
}

#[test]
fn ade_fences_never_hide_the_following_prose() {
    let draft = std::fs::read_to_string(fixture("indented-fence")).unwrap();
    let review = std::fs::read_to_string(fixture("review-closing")).unwrap();
    assert_eq!(draft.replace("\n    ~~~\n", "\n~~~\n"), review);
    let temp = tempfile::tempdir().unwrap();
    let store = temp.path().join("store");
    for (name, fence) in [("tilde", "~~~"), ("backtick", "```")] {
        for indent in 0..=4 {
            let path = temp.path().join(format!("{name}-{indent}.ade.md"));
            let source = draft
                .replace("\n    ~~~\n", &format!("\n{}~~~\n", " ".repeat(indent)))
                .replace("~~~", fence);
            std::fs::write(&path, source).unwrap();

            let published = ade()
                .arg("--store")
                .arg(&store)
                .arg("publish")
                .arg(&path)
                .output()
                .unwrap();
            assert!(published.status.success());
            let id = std::str::from_utf8(&published.stdout).unwrap().trim();
            let output = ade()
                .arg("--store")
                .arg(&store)
                .args(["view", id, "--json"])
                .output()
                .unwrap();
            assert!(output.status.success());
            let view: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
            let blocks = view["sections"][0]["blocks"].as_array().unwrap();
            let rendered: Vec<_> = blocks.iter().map(|b| (&b["sub"], &b["ln"])).collect();
            assert_eq!(
                rendered,
                [
                    (&serde_json::json!("p"), &serde_json::json!([9, 9])),
                    (&serde_json::json!("code"), &serde_json::json!([10, 12])),
                    (&serde_json::json!("p"), &serde_json::json!([14, 14])),
                ],
                "{name} with {indent} spaces before the closer"
            );

            let out = checked(&path);
            let hits: Vec<_> = diagnostics(&out).into_iter().map(|d| (d.0, d.1)).collect();
            assert_eq!(
                hits,
                [(14, "ko-style")],
                "{name} with {indent} spaces before the closer"
            );
            assert_eq!(diagnostics(&published), diagnostics(&out));
        }
    }
}

#[test]
fn markdown_link_targets_do_not_warn_or_advance_counts() {
    let out = checked(&fixture("links"));
    let hits: Vec<_> = diagnostics(&out).into_iter().map(|d| (d.0, d.1)).collect();
    assert_eq!(
        hits,
        [
            (13, "ko-style"),
            (15, "ko-rough"),
            (15, "ko-punct"),
            (15, "ko-style"),
            (17, "ko-rough"),
        ]
    );
}

#[test]
fn korean_warnings_do_not_block_publish() {
    let store = tempfile::tempdir().unwrap();
    for name in ["ko-punct", "ko-style", "ko-rough"] {
        let path = fixture(name);
        let check = checked(&path);
        let publish = ade()
            .arg("--store")
            .arg(store.path())
            .arg("publish")
            .arg(path)
            .output()
            .unwrap();
        assert!(
            publish.status.success() && !publish.stdout.is_empty(),
            "{}",
            String::from_utf8_lossy(&publish.stderr)
        );
        let ds = diagnostics(&publish);
        assert!(!ds.is_empty());
        assert_eq!(ds, diagnostics(&check));
        assert!(
            std::str::from_utf8(&publish.stderr)
                .unwrap()
                .lines()
                .filter(|line| !line.starts_with("hint: if you chose between options"))
                .all(|l| l.contains(": warn: ko-") || l.contains(": warn: goal-missing: "))
        );
    }
}

#[test]
fn spec_example_has_no_errors() {
    let spec = include_str!("../../../skills/ade-artifact/SPEC.md");
    let (_, rest) = spec.split_once("## Example\n```\n").unwrap();
    let (example, _) = rest.split_once("\n```").unwrap();
    let temp = tempfile::tempdir().unwrap();
    let file = temp.path().join("spec-example.ade.md");
    std::fs::write(&file, example).unwrap();
    checked(&file);
}
