use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures")
}
fn bin() -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_ade"));
    // Goldens use the same fallback regardless of installed Herdr or Mermaid tools.
    cmd.env_remove("HC_TERMINAL_ID")
        .env_remove("ADE_STORE")
        .env("PATH", "");
    cmd
}
fn success(output: Output) -> Vec<u8> {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    output.stdout
}
fn get(cmd: &mut Command) -> Value {
    serde_json::from_slice(&success(cmd.output().unwrap())).unwrap()
}
fn reports(dir: &Path) -> Vec<PathBuf> {
    let mut fixtures = fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "md"))
        .collect::<Vec<_>>();
    fixtures.sort();
    fixtures
}

fn golden_reports() -> impl Iterator<Item = PathBuf> {
    reports(&fixtures())
        .into_iter()
        .chain(reports(&fixtures().join("face")))
}

#[test]
fn v2_replay_corpus_passes_the_gate() {
    let reports = reports(&fixtures());
    assert_eq!(reports.len(), 10);
    for path in reports {
        let result = success(bin().arg("check").arg(&path).output().unwrap());
        assert!(String::from_utf8_lossy(&result).contains(": 0 errors"));
    }
}

#[test]
fn gate_exercises_diagnostic_fixtures_and_prints_one_line_with_a_generic_fix() {
    let cases = reports(&fixtures().join("errors"));
    assert_eq!(cases.len(), 24);
    for path in cases {
        let name = path
            .file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .trim_end_matches(".ade.md");
        let result = bin().arg("check").arg(&path).output().unwrap();
        let warning = matches!(name, "ask-long" | "state-word");
        assert_eq!(
            result.status.code(),
            Some(i32::from(!warning)),
            "{}",
            path.display()
        );
        let level = if warning { "warn" } else { "error" };
        let stderr = String::from_utf8(result.stderr).unwrap();
        for line in stderr.lines() {
            assert!(line.contains(" | fix: "), "{line}");
        }
        if name == "node-unknown" {
            let diagnostic = stderr
                .lines()
                .find(|l| l.contains(": node-unknown:"))
                .unwrap();
            assert!(diagnostic.contains("@C"), "{diagnostic}");
            assert!(diagnostic.contains(r#"path: "A", "B""#), "{diagnostic}");
        }
        assert!(
            stderr.contains(&format!(": {level}: {name}: ")),
            "{}: {stderr}",
            path.display()
        );
    }
    for path in reports(&fixtures().join("legacy")) {
        let result = bin().arg("check").arg(&path).output().unwrap();
        assert_eq!(result.status.code(), Some(1));
        assert!(String::from_utf8_lossy(&result.stderr).contains("error: kind-unknown:"));
    }
}

#[test]
fn gate_rejects_updates_before_touching_the_store() {
    let dir = tempfile::tempdir().unwrap();
    let store = dir.path().join("store");
    let result = bin()
        .arg("publish")
        .arg(fixtures().join("errors/block-unclosed.ade.md"))
        .arg("--store")
        .arg(&store)
        .output()
        .unwrap();
    assert_eq!(result.status.code(), Some(1));
    assert!(!store.exists());
}

fn replace_ids(v: &mut Value, ids: &HashMap<String, String>) {
    match v {
        Value::String(s) => {
            if let Some(id) = ids.get(s) {
                *s = id.clone();
            }
        }
        Value::Array(vs) => {
            for v in vs {
                replace_ids(v, ids);
            }
        }
        Value::Object(obj) => {
            for v in obj.values_mut() {
                replace_ids(v, ids);
            }
        }
        _ => {}
    }
}
fn normalize(view: &mut Value) {
    let ids: HashMap<_, _> = view["sections"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|s| s["blocks"].as_array().unwrap())
        .enumerate()
        .map(|(i, b)| (b["id"].as_str().unwrap().to_owned(), format!("b{}", i + 1)))
        .collect();
    replace_ids(view, &ids);
    view["published_ms"] = json!(1796712345000u64);
    view["author"]["cwd"] = json!("/fixture");
    let id = view["id"].clone();
    for card in view["decisions"].as_array_mut().unwrap() {
        let block = card["report"]["block"].as_str().unwrap();
        card["key"] = json!(format!("ade:{}:{block}", id.as_str().unwrap()));
        card["report"]["id"] = id.clone();
        card["created_ms"] = json!(1796712345000u64);
        card["updated_ms"] = json!(1796712345000u64);
        card["source"]["project_root"] = json!("/fixture");
    }
}

fn publish_id(file: &Path, store: &Path, model: &str) -> String {
    let out = success(
        bin()
            .arg("publish")
            .arg(file)
            .arg("--store")
            .arg(store)
            .args(["--model", model])
            .output()
            .unwrap(),
    );
    String::from_utf8(out).unwrap().trim().to_owned()
}

fn publish_view(file: &Path, store: &Path) -> Value {
    let id = publish_id(file, store, "qa");
    get(bin().args(["view", &id, "--json", "--store"]).arg(store))
}

const HEAD: &str = "# Contract probe\n> A typed block shows the output.\nstatus: info\nask: none\nrisk: none\ngaps: none\n\n## Typed output\n";

fn state_blocks(view: &Value) -> impl Iterator<Item = &Value> {
    view["sections"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|section| section["blocks"].as_array().unwrap())
        .filter(|block| block["kind"] == "states")
}

#[test]
fn states_band_group_counts_partition_the_rows_in_every_fixture() {
    let temp = tempfile::tempdir().unwrap();
    for path in &reports(&fixtures()) {
        let view = publish_view(path, temp.path());
        for block in state_blocks(&view) {
            let rows = block["rows"].as_array().unwrap();
            let groups = block["band"]["groups"].as_array().unwrap();
            let total: usize = groups
                .iter()
                .map(|g| g["count"].as_u64().unwrap() as usize)
                .sum();
            assert_eq!(total, rows.len(), "{}", path.display());
            for (i, group) in groups.iter().enumerate() {
                assert_eq!(
                    group["count"],
                    rows.iter().filter(|row| row["group"] == i).count(),
                    "{}: {}",
                    path.display(),
                    group["label"]
                );
            }
        }
    }
}

#[test]
fn states_band_orders_worst_first_and_keeps_unknown_checks_separate() {
    let temp = tempfile::tempdir().unwrap();
    let view = publish_view(&fixtures().join("B-ade2.ade.md"), temp.path());
    let block = state_blocks(&view).next().unwrap();
    let summary: Vec<_> = block["band"]["groups"]
        .as_array()
        .unwrap()
        .iter()
        .map(|g| (&g["label"], &g["count"], g.get("unknown")))
        .collect();
    assert_eq!(
        summary,
        [
            (&json!("일부 미확인"), &json!(3), Some(&json!(4))),
            (&json!("전부 확인됨"), &json!(3), Some(&Value::Null)),
        ]
    );
}

#[test]
fn derived_counts_use_rows_for_every_group_and_checks_for_remaining_work() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("counts.ade.md");
    let source = fs::read_to_string(fixtures().join("B-ade2.ade.md")).unwrap();
    let original_verdict = source.lines().nth(1).unwrap();
    for (claim, warns) in [
        ("남은 확인 3건 남았다.", true),
        ("남은 확인 4건 남았다.", false),
        ("일부 미확인 4개가 있다.", true),
        ("일부 미확인 3개가 있다.", false),
        ("전부 확인됨 4개가 있다.", true),
    ] {
        fs::write(
            &path,
            source.replacen(original_verdict, &format!("> {claim}"), 1),
        )
        .unwrap();
        let output = bin().arg("check").arg(&path).output().unwrap();
        assert!(output.status.success());
        let diagnostics = String::from_utf8(output.stderr).unwrap();
        assert_eq!(
            diagnostics.contains("warn: derived-number:"),
            warns,
            "{claim}\n{diagnostics}"
        );
    }
}

#[test]
fn skill_report_state_columns_are_content_based_and_transitions_use_final_state() {
    let temp = tempfile::tempdir().unwrap();
    let original = publish_view(&fixtures().join("skill-original/s18.ade.md"), temp.path());
    let old_table = &original["sections"][0]["blocks"][1];
    assert_eq!(old_table["state_cols"], json!([false, true, true, false]));
    assert_eq!(old_table["rows"][0]["cells"][3]["tone"], Value::Null);
    assert!(!old_table["band"]["note"].as_str().unwrap().contains("증명"));

    let migrated = publish_view(&fixtures().join("skill-s18.ade.md"), temp.path());
    let new_table = &migrated["sections"][0]["blocks"][1];
    assert_eq!(new_table["state_cols"], json!([false, true, false]));
    assert_eq!(new_table["band"]["groups"][0]["label"], "전부 확인됨");
    for index in [0, 2] {
        assert_eq!(new_table["rows"][index]["group"], 0);
        assert_eq!(
            new_table["rows"][index]["cells"][1],
            json!({"t":"실패 → 됨","tone":"gd"})
        );
    }

    let file = temp.path().join("matrix.ade.md");
    let states = [("됨", "gd", 2), ("?", "wn", 1), ("실패", "hi", 0)];
    let mut markdown = format!(
        "{HEAD}::states\n| Name | Result | 증명 | 금지 | 미확인 |\n|---|---|---|---|---|\n"
    );
    for (from, _, _) in states {
        for (to, _, _) in states {
            markdown.push_str(&format!(
                "| {from} to {to} | {from}->{to} | {} | | |\n",
                if to == "됨" {
                    "됨"
                } else {
                    "실패 이후 확인했다"
                }
            ));
        }
    }
    markdown.push_str("| Still pending | + | 상세 확인 | | 외부 측정 |\n::\n");
    fs::write(&file, markdown).unwrap();
    let v = publish_view(&file, temp.path());
    let b = &v["sections"][0]["blocks"][0];
    assert_eq!(b["state_cols"], json!([false, true, false, false, true]));
    for (i, (from, _, _)) in states.iter().enumerate() {
        for (j, (to, tone, group)) in states.iter().enumerate() {
            let r = &b["rows"][i * states.len() + j];
            assert_eq!(r["group"], *group);
            assert_eq!(
                r["cells"][1],
                json!({"t":format!("{from} → {to}"), "tone":tone})
            );
        }
    }
    assert_eq!(b["rows"][9]["group"], 1);
    assert_eq!(b["rows"][9]["cells"][4]["tone"], "wn");
}

#[test]
fn states_band_projects_plain_item_names_and_normalized_column_titles() {
    let temp = tempfile::tempdir().unwrap();
    let b = publish_view(&fixtures().join("B-ade2.ade.md"), temp.path());
    let block = state_blocks(&b).next().unwrap();
    let items = || {
        block["band"]["groups"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|group| group["items"].as_array().unwrap())
    };
    assert!(items().any(|item| item["name"] == json!({"t":"image()"})));
    assert!(items().any(|item| {
        item["name"]["t"] == "문서 300블록"
            && item["what"] == json!([{"t":"`on_selection_change` (drag)","md":true}])
    }));

    let s18 = publish_view(&fixtures().join("skill-s18.ade.md"), temp.path());
    let states = &s18["sections"][0]["blocks"][1];
    assert_eq!(states["head"][1]["t"], "r1 → r2");
    assert_eq!(states["band"]["note"], "r1 → r2: 4건 확인 완료");

    let source = temp.path().join("literal.ade.md");
    fs::write(
        &source,
        format!("{HEAD}::states\n| 항목 | `a -> b` |\n|---|---|\n| name | 됨 |\n::\n"),
    )
    .unwrap();
    let v = publish_view(&source, temp.path());
    assert_eq!(
        v["sections"][0]["blocks"][0]["band"]["note"],
        "a -> b: 1건 확인 완료"
    );
}

#[test]
fn derived_counts_compare_displayed_arrows_and_keep_literal_code_distinct() {
    let temp = tempfile::tempdir().unwrap();
    let file = temp.path().join("arrows.ade.md");
    for (column, claim, warns) in [
        ("r1 -> r2", "r1 → r2는 7개 모두 됨.", true),
        ("r1 -> r2", "r1 -> r2는 7개 모두 됨.", true),
        ("r1 -> r2", "r1 → r2는 1개 모두 됨.", false),
        ("`a -> b`", "`a -> b`는 7개 모두 됨.", true),
        ("`a -> b`", "a → b는 7개 모두 됨.", false),
        ("a -> b", "`a -> b`는 7개 모두 됨.", false),
    ] {
        let header = HEAD.replace("A typed block shows the output.", claim);
        fs::write(
            &file,
            format!("{header}::states\n| 항목 | {column} |\n|---|---|\n| name | 됨 |\n::\n"),
        )
        .unwrap();
        let output = bin().arg("check").arg(&file).output().unwrap();
        assert!(output.status.success());
        let diagnostic = String::from_utf8(output.stderr).unwrap();
        assert_eq!(
            diagnostic.contains("warn: derived-number:"),
            warns,
            "{column}: {claim}\n{diagnostic}"
        );
    }
}

#[test]
fn stats_series_keeps_inline_code_content_but_not_markdown_delimiters() {
    let temp = tempfile::tempdir().unwrap();
    let file = temp.path().join("series.ade.md");
    fs::write(
        &file,
        format!("{HEAD}::stats axis=\"before, after\"\nBuild | build `old` -> !`a -> b`\n::\n"),
    )
    .unwrap();
    let v = publish_view(&file, temp.path());
    assert_eq!(
        v["sections"][0]["blocks"][0]["rows"][0]["series"],
        json!([{"v":"build old"}, {"v":"a -> b","m":"!"}])
    );
}

#[test]
fn dup_number_skips_one_digit_integer_counts_but_not_measurements_or_larger_counts() {
    let temp = tempfile::tempdir().unwrap();
    let file = temp.path().join("numbers.ade.md");
    fs::write(&file, format!("{HEAD}First observations: 2개, 3건, 4행, 5명, 6회, 12개, 2ms.\n\nIndependent observations: 2개, 3건, 4행, 5명, 6회, 12개, 2ms.\n")).unwrap();
    let result = bin().arg("check").arg(&file).output().unwrap();
    assert!(result.status.success());
    let stderr = String::from_utf8(result.stderr).unwrap();
    let repeats = stderr
        .lines()
        .filter(|l| l.contains(": dup-number:"))
        .collect::<Vec<_>>();
    assert_eq!(repeats.len(), 2, "{stderr}");
    assert!(repeats[0].contains(r#""12개""#), "{stderr}");
    assert!(repeats[1].contains(r#""2ms""#), "{stderr}");
}

#[test]
fn trace_cell_anomalies_raise_the_rank_without_turning_the_row_into_a_bottleneck() {
    let temp = tempfile::tempdir().unwrap();
    let file = temp.path().join("trace.ade.md");
    let store = temp.path().join("store");
    let cases = [
        (
            "14:00 | Duration rose | 90ms -> !800ms",
            [2, 1],
            false,
            "datum",
            json!([[7, 12, "!"]]),
        ),
        (
            "14:00 | Duration !rose | 800ms",
            [2, 1],
            false,
            "text",
            json!([[9, 13, "!"]]),
        ),
        (
            "! 14:00 | Duration rose | 800ms",
            [2, 1],
            true,
            "text",
            Value::Null,
        ),
        (
            "14:00 | Duration `!rose` | 800ms",
            [1, 2],
            false,
            "text",
            Value::Null,
        ),
    ];
    for (trace, ranks, bad, marked_cell, marks) in cases {
        let src = format!(
            "# Duration comparison exposes a spike\n> Compare observed duration with unchanged job count.\nstatus: info\nask: none\nrisk: none\ngaps: none\n\n## Job count stayed level\n::stats\nJobs | 12\n::\n\n## A trace records the outcome\n::trace\n{trace}\n::\n"
        );
        fs::write(&file, src).unwrap();
        let id = publish_id(&file, &store, "qa");
        let view = get(bin().args(["view", &id, "--json", "--store"]).arg(&store));
        let sections = view["overview"]["sections"].as_array().unwrap();
        let row = &view["sections"][1]["blocks"][0]["rows"][0];
        assert_eq!(row["bad"], bad, "{trace}");
        assert_eq!(row[marked_cell]["marks"], marks, "{trace}");
        assert_eq!(
            sections
                .iter()
                .map(|s| s["rank"].as_u64().unwrap())
                .collect::<Vec<_>>(),
            ranks,
            "{trace}"
        );
    }
}

#[test]
fn published_view_matches_schema_one_goldens_and_materializes_images() {
    let temp = tempfile::tempdir().unwrap();
    let store = temp.path().join("store");
    let cache = temp.path().join("cache");
    let goldens = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden");
    let mut names = HashSet::new();
    for path in golden_reports() {
        let name = path
            .file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .trim_end_matches(".ade.md");
        let id = publish_id(&path, &store, "qa");
        // The existing corpus stands for stores published before history existed.
        fs::remove_dir_all(store.join("a").join(&id).join("log")).unwrap();
        let mut view = get(bin()
            .arg("view")
            .arg(&id)
            .arg("--store")
            .arg(&store)
            .arg("--cache")
            .arg(&cache)
            .arg("--json"));
        assert_eq!(view["schema"], 1);
        assert_eq!(view["id"], id);
        view["id"] = json!(name);
        assert_eq!(view["pins"], json!([]));
        if name == "all-kinds-v2" {
            let blocks: HashMap<_, _> = view["sections"]
                .as_array()
                .unwrap()
                .iter()
                .flat_map(|s| s["blocks"].as_array().unwrap())
                .filter(|b| b["kind"] != "prose")
                .map(|b| (b["kind"].as_str().unwrap(), b))
                .collect();
            assert_eq!(blocks.len(), 8);
            let img = blocks["image"]["src"].as_str().unwrap();
            assert!(cache.join(img).is_file());
            assert_eq!(blocks["image"]["w"], 1280);
            assert_eq!(blocks["figure"]["note"], "pelers not found");
            assert!(
                blocks["figure"]["code"]
                    .as_str()
                    .unwrap()
                    .contains("요청 접수")
            );
            assert_eq!(blocks["compare"]["cols"][0]["head"]["t"], "대기 시간");
            assert_eq!(blocks["compare"]["rows"][0]["pick"], true);
            let bar = blocks["compare"]["rows"][0]["cells"][0]["bar"]
                .as_f64()
                .unwrap();
            assert!((bar - 0.4).abs() < 1e-12);
            assert_eq!(blocks["trace"]["total"], "12분");
            assert_eq!(blocks["states"]["band"]["groups"][1]["label"], "일부 변경");
            let top = view["overview"]["sections"]
                .as_array()
                .unwrap()
                .iter()
                .find(|s| s["rank"] == 1)
                .unwrap();
            assert_eq!(top["show"][0]["block"], blocks["decision"]["id"]);
            let raster = image::open(cache.join(img)).unwrap().to_rgb8();
            assert_eq!(raster.dimensions(), (1280, 800));
            assert_eq!(raster.get_pixel(200, 200).0, [0x36, 0xA1, 0x8B]);
            let assets = store.join("a").join(&id).join("assets");
            assert_eq!(
                fs::read_dir(&assets).unwrap().count(),
                1,
                "publish must not create a second cover image"
            );
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                assert_eq!(
                    fs::metadata(cache.join(img)).unwrap().ino(),
                    fs::metadata(assets.join(img)).unwrap().ino()
                );
            }
        }
        normalize(&mut view);
        let golden = goldens.join(format!("{name}.view.json"));
        if std::env::var_os("ADE_UPDATE_GOLDENS").is_some() {
            fs::create_dir_all(&goldens).unwrap();
            fs::write(
                &golden,
                format!("{}\n", serde_json::to_string_pretty(&view).unwrap()),
            )
            .unwrap();
        }
        let expected: Value = serde_json::from_slice(
            &fs::read(&golden).unwrap_or_else(|e| panic!("{}: {e}", golden.display())),
        )
        .unwrap();
        assert_eq!(view, expected, "{}", golden.display());
        names.insert(name.to_owned());
    }
    assert_eq!(names.len(), 11);
}

#[test]
fn list_faces_strip_inline_markup_without_reinterpreting_literals() {
    let temp = tempfile::tempdir().unwrap();
    let store = temp.path().join("store");
    let mut ids = HashMap::new();
    for (label, title, ask, body) in [
        (
            "stats",
            "2026. Release notes",
            "Use ![chart](chart.png)",
            "::stats\n2026. Release notes | 12ms | See **bold** _italic_ ~~old~~ and [details](/api/v1).\n[ci]: /api/v1 | 13ms | Use ![latency &amp; errors](chart.png)\n::",
        ),
        (
            "prose",
            "[ci]: /api/v1",
            "Read [the plan](/plan) · `a->b`",
            "**Release** notes with ![charts](chart.png). Other details follow.",
        ),
    ] {
        let file = temp.path().join(format!("{label}.ade.md"));
        fs::write(&file, format!("# {title}\n> Latency fell to !30ms.\nstatus: needs-decision\nask: {ask}\nrisk: none\ngaps: none\n\n## Results\n{body}\n")).unwrap();
        ids.insert(label, publish_id(&file, &store, "qa"));
    }
    let list = || get(bin().arg("list").arg("--store").arg(&store).arg("--json"));
    let rows = list();
    let by_id = |id: &str| {
        rows["ended"]["rows"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["id"] == ids[id])
            .unwrap()
    };
    let stats = &by_id("stats")["face"];
    assert_eq!(stats["title"], "2026. Release notes");
    assert_eq!(stats["verdict"], "Latency fell to 30ms.");
    assert_eq!(stats["ask"], "Use chart");
    assert_eq!(
        stats["block"]["rows"][0]["label"]["t"],
        "2026. Release notes"
    );
    assert_eq!(
        stats["block"]["rows"][0]["note"]["t"],
        "See bold italic old and details."
    );
    assert_eq!(stats["block"]["rows"][1]["label"]["t"], "[ci]: /api/v1");
    assert_eq!(
        stats["block"]["rows"][1]["note"]["t"],
        "Use latency & errors"
    );
    let prose = &by_id("prose")["face"];
    assert_eq!(prose["title"], "[ci]: /api/v1");
    assert_eq!(prose["ask"], "Read the plan · a->b");
    assert_eq!(prose["lead"], "Release notes with charts.");
    for id in ids.values() {
        fs::remove_file(store.join("a").join(id).join("v/1/face.json")).unwrap();
    }
    assert_eq!(list(), rows);
}

fn assert_face_limits(block: &Value) {
    fn assert_plain_text(v: &Value) {
        if let Some(obj) = v.as_object() {
            if obj.contains_key("t") {
                assert!(obj["t"].is_string());
                for k in ["md", "marks", "tag"] {
                    assert!(!obj.contains_key(k), "{obj:?}");
                }
            }
            obj.values().for_each(assert_plain_text);
        } else if let Some(a) = v.as_array() {
            a.iter().for_each(assert_plain_text);
        }
    }
    match block["kind"].as_str() {
        Some("stats") => assert!(block["rows"].as_array().unwrap().len() <= 2),
        Some("trace") => {
            assert!(block["rows"].as_array().unwrap().len() <= 2);
            assert_eq!(block["phases"], json!([]));
        }
        Some("compare") => {
            assert!(block["cols"].as_array().unwrap().len() <= 3);
            let rows = block["rows"].as_array().unwrap();
            assert!(rows.len() <= 1);
            for row in rows {
                assert!(row["cells"].as_array().unwrap().len() <= 3);
            }
        }
        Some("decision") => {
            assert!(block["opts"].as_array().unwrap().len() <= 3);
            assert!(block["defer"].is_null());
        }
        Some("states") => {
            for k in ["rows", "head", "state_cols"] {
                assert_eq!(block[k], json!([]));
            }
            for group in block["band"]["groups"].as_array().unwrap() {
                assert_eq!(group["items"], json!([]));
            }
        }
        None if block.is_null() => {}
        _ => panic!("not an overview block: {block}"),
    }
    assert_plain_text(block);
}

#[derive(Deserialize, Serialize)]
struct FaceGoldenLock {
    // The persisted face's private version, not the public `face` schema.
    projection: u64,
    sha256: String,
}

type FaceGoldens = BTreeMap<String, Vec<u8>>;

fn face_goldens_hash(files: &FaceGoldens) -> String {
    let mut hash = Sha256::new();
    for (name, bytes) in files {
        hash.update(name.as_bytes());
        hash.update(b"\0");
        hash.update((bytes.len() as u64).to_be_bytes());
        hash.update(bytes);
    }
    hash.finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn check_face_goldens(dir: &Path, projection: u64, generated: FaceGoldens) {
    let path = dir.join("face-goldens.lock");
    let locked: FaceGoldenLock = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    let disk: FaceGoldens = fs::read_dir(dir)
        .unwrap()
        .filter_map(|entry| {
            let entry = entry.unwrap();
            let name = entry.file_name().into_string().unwrap();
            name.ends_with(".face.json")
                .then(|| (name, fs::read(entry.path()).unwrap()))
        })
        .collect();
    let sha256 = face_goldens_hash(&generated);
    assert!(
        projection >= locked.projection,
        "private face projection cannot go backwards"
    );
    if projection == locked.projection {
        // This guard precedes every write, including regeneration. Editing the
        // checked-in goldens cannot hide an unchanged cache interpretation.
        assert_eq!(
            face_goldens_hash(&disk),
            locked.sha256,
            "face goldens changed on disk without increasing the private face projection ({projection})"
        );
        assert_eq!(
            sha256, locked.sha256,
            "generated face goldens changed without increasing the private face projection ({projection})"
        );
    } else if std::env::var_os("ADE_UPDATE_GOLDENS").is_some() {
        assert!(
            disk.keys().all(|name| generated.contains_key(name)),
            "remove obsolete face goldens before regenerating"
        );
        for (name, bytes) in generated {
            fs::write(dir.join(name), bytes).unwrap();
        }
        let next = FaceGoldenLock { projection, sha256 };
        fs::write(
            path,
            format!("{}\n", serde_json::to_string_pretty(&next).unwrap()),
        )
        .unwrap();
    } else {
        panic!(
            "face projection increased from {} to {projection}; rerun with ADE_UPDATE_GOLDENS=1",
            locked.projection
        );
    }
}

#[test]
fn published_face_goldens_match_cached_missing_and_outdated_list_rows() {
    let temp = tempfile::tempdir().unwrap();
    let store = temp.path().join("store");
    let golden_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden");
    let mut faces = HashMap::new();
    let mut paths = Vec::new();
    let mut goldens = FaceGoldens::new();
    let mut projection = None;
    for path in golden_reports() {
        let name = path
            .file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .trim_end_matches(".ade.md");
        let id = publish_id(&path, &store, "qa");
        let face_path = store.join("a").join(&id).join("v/1/face.json");
        let mut face: Value = serde_json::from_slice(&fs::read(&face_path).unwrap()).unwrap();
        let version = face
            .as_object_mut()
            .unwrap()
            .remove("projection")
            .unwrap()
            .as_u64()
            .unwrap();
        assert_eq!(version, *projection.get_or_insert(version));
        assert_eq!(face["face"], 2);
        assert_face_limits(&face["block"]);
        let mut snapshot = face.clone();
        let view = get(bin()
            .arg("view")
            .arg(&id)
            .arg("--store")
            .arg(&store)
            .arg("--json"));
        let first = view["overview"]["sections"]
            .as_array()
            .unwrap()
            .iter()
            .find_map(|s| s["show"].as_array().unwrap().first());
        if let Some(first) = first {
            assert_eq!(face["block"]["id"], first["block"]);
            assert_eq!(face["as"], first["as"]);
            assert!(face["lead"].is_null());
            let block_pos = view["sections"]
                .as_array()
                .unwrap()
                .iter()
                .flat_map(|s| s["blocks"].as_array().unwrap())
                .position(|b| b["id"] == first["block"])
                .unwrap();
            snapshot["block"]["id"] = json!(format!("b{}", block_pos + 1));
        } else {
            assert!(face["block"].is_null() && face["as"].is_null());
            assert!(face["lead"].is_string());
        }
        let mut bytes = serde_json::to_vec_pretty(&snapshot).unwrap();
        bytes.push(b'\n');
        assert!(goldens.insert(format!("{name}.face.json"), bytes).is_none());
        faces.insert(id.clone(), face);
        paths.push((face_path, id));
    }
    assert_eq!(faces.len(), 11);
    check_face_goldens(&golden_dir, projection.unwrap(), goldens);
    let list = || get(bin().arg("list").arg("--store").arg(&store).arg("--json"));
    let first = list();
    for row in first["ended"]["rows"].as_array().unwrap() {
        assert_eq!(row["face"], faces[row["id"].as_str().unwrap()]);
        assert!(!row.as_object().unwrap().contains_key("cover"));
    }
    let index = fs::read_to_string(store.join("index.tsv")).unwrap();
    for line in index.lines().skip(1) {
        let row: Value = serde_json::from_str(line.splitn(3, '\t').nth(2).unwrap()).unwrap();
        assert!(!row.as_object().unwrap().contains_key("face"));
    }
    for (path, _) in &paths {
        fs::remove_file(path).unwrap();
    }
    assert_eq!(list(), first, "missing faces rebuild identically");
    assert!(
        paths.iter().all(|(p, _)| !p.exists()),
        "list must not write faces"
    );
    let (path, id) = &paths[0];
    let mut old = faces[id].clone();
    old["projection"] = json!(1);
    old["face"] = json!(1);
    old["title"] = json!("Obsolete cache");
    let bytes = serde_json::to_vec(&old).unwrap();
    fs::write(path, &bytes).unwrap();
    assert_eq!(list(), first, "outdated faces rebuild identically");
    assert_eq!(
        fs::read(path).unwrap(),
        bytes,
        "list must not rewrite outdated faces"
    );
}
