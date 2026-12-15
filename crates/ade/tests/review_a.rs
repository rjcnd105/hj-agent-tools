use serde_json::{Value, json};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    time::{Duration, SystemTime},
};

const HEAD: &str = "# Review fixture\n> The report records a result.\nstatus: partial\nask: none\nrisk: none\ngaps: none\n\n";

#[cfg(unix)]
#[test]
fn f6_republish_keeps_the_model_only_for_the_same_terminal_identity() {
    use std::os::unix::fs::PermissionsExt;

    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("model.ade.md");
    let hc = temp.path().join("hc");
    fs::write(&hc, "#!/bin/sh\nprintf '%s\\n' \"$ADE_TEST_HC_JSON\"\n").unwrap();
    fs::set_permissions(&hc, fs::Permissions::from_mode(0o755)).unwrap();
    let store = temp.path().join("store");
    let scenarios = [
        (Some("lab/t77"), 12, None, Some("m1"), Some("m1")),
        (Some("lab/t77"), 12, None, None, Some("m1")),
        (Some("lab/t77"), 12, Some("launch"), None, Some("m1")),
        (Some("lab/t77"), 12, None, Some("m2"), Some("m2")),
        (Some("lab/t77"), 13, None, None, None),
        (Some("lab/t77"), 13, None, Some("m3"), Some("m3")),
        (Some("lab/t78"), 13, Some("different-launch"), None, None),
        (Some("lab/t78"), 13, None, Some("m4"), Some("m4")),
        (Some("other/t78"), 13, None, None, None),
        (None, 0, None, Some("m5"), Some("m5")),
        (None, 0, None, None, None),
    ];
    let mut id = String::new();
    for (index, (address, created_ms, launched_model, flag, expected)) in
        scenarios.into_iter().enumerate()
    {
        fs::write(&source, format!("{HEAD}Result revision {}.\n", index + 1)).unwrap();
        let mut publish = Command::new(env!("CARGO_BIN_EXE_ade"));
        publish
            .arg("--store")
            .arg(&store)
            .arg("publish")
            .arg(&source)
            .env_remove("HC_TERMINAL_ID")
            .env("PATH", temp.path());
        if let Some(address) = address {
            let argv =
                launched_model.map_or_else(|| vec!["pi"], |model| vec!["pi", "--model", model]);
            publish.env("HC_TERMINAL_ID", address).env(
                "ADE_TEST_HC_JSON",
                json!({"address":address,"created_ms":created_ms,"argv":argv}).to_string(),
            );
        }
        if let Some(flag) = flag {
            publish.args(["--model", flag]);
        }
        let published = publish.output().unwrap();
        let version_id = pass(&published).trim();
        if id.is_empty() {
            id = version_id.into();
        } else {
            assert_eq!(version_id, id);
        }
        let view = Command::new(env!("CARGO_BIN_EXE_ade"))
            .arg("--store")
            .arg(&store)
            .args(["view", &id, "--json"])
            .output()
            .unwrap();
        let view = value(&view);
        assert_eq!(view["version"], index + 1);
        eprintln!(
            "publish --model={flag:?} → view version={} author={}",
            view["version"], view["author"]
        );
        assert_eq!(
            view["author"]["model"],
            json!(expected),
            "v{} ({address:?}@{created_ms})",
            index + 1
        );
    }
}

struct Case {
    _tmp: tempfile::TempDir,
    store: PathBuf,
    draft: PathBuf,
    id: String,
}

impl Case {
    fn new(body: &str) -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let mut case = Self {
            store: tmp.path().join("store with 'quote'"),
            draft: tmp.path().join("two 'findings'.ade.md"),
            id: String::new(),
            _tmp: tmp,
        };
        case.id = pass(&case.publish(body)).trim().into();
        case
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_ade"));
        cmd.env_remove("HC_TERMINAL_ID")
            .args(["--store", self.store.to_str().unwrap()])
            .args(args);
        cmd
    }

    fn trace(&self, args: &[&str], output: &Output) {
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        eprintln!(
            "ade --store {:?} {args:?} => {}\nstdout: {}\nstderr: {}",
            self.store,
            output.status,
            stdout.trim_end(),
            stderr.trim_end()
        );
    }

    fn run(&self, args: &[&str]) -> Output {
        let output = self.command(args).output().unwrap();
        self.trace(args, &output);
        output
    }

    fn publish(&self, body: &str) -> Output {
        fs::write(&self.draft, format!("{HEAD}{body}\n")).unwrap();
        self.run(&["publish", self.draft.to_str().unwrap()])
    }

    fn file(&self, relative: &str) -> PathBuf {
        self.store.join("a").join(&self.id).join(relative)
    }

    fn view(&self) -> Value {
        value(&self.run(&["view", &self.id, "--json"]))
    }

    fn block(&self, section: usize, block: usize) -> String {
        self.view()["sections"][section]["blocks"][block]["id"]
            .as_str()
            .unwrap()
            .into()
    }

    fn row(&self) -> Value {
        value(&self.run(&["list", "--json"]))["ended"]["rows"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["id"] == self.id)
            .unwrap()
            .clone()
    }

    fn pin(&self, block: &str, anchor: &[&str]) -> Output {
        let mut args = vec![
            "comment",
            "add",
            &self.id,
            "--block",
            block,
            "--body",
            "Clarify this.",
        ];
        args.extend_from_slice(anchor);
        self.run(&args)
    }

    fn patch(&self, block: &str, version: Option<&str>, replacement: &str) -> Output {
        let mut args = vec!["patch", &self.id, "--block", block];
        if let Some(version) = version {
            args.extend_from_slice(&["--version", version]);
        }
        args.push("-");
        let mut child = self
            .command(&args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(replacement.as_bytes())
            .unwrap();
        let output = child.wait_with_output().unwrap();
        eprintln!("stdin: {replacement:?}");
        self.trace(&args, &output);
        output
    }
}

fn pass(output: &Output) -> &str {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    std::str::from_utf8(&output.stdout).unwrap()
}

fn fail(output: &Output, reason: &str) {
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        !output.status.success(),
        "unexpected success: {:?}",
        output.stdout
    );
    assert!(stderr.contains(reason), "expected {reason:?}: {stderr}");
}

fn value(output: &Output) -> Value {
    serde_json::from_str(pass(output)).unwrap()
}

fn json_file(path: &Path) -> Value {
    serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
}

#[cfg(unix)]
#[test]
fn a01_marker_and_asset_cache_do_not_follow_symlinks() {
    use std::os::unix::fs::symlink;
    let mut failures = Vec::new();
    for exists in [true, false] {
        let c = Case::new("First.");
        let target = c._tmp.path().join("untouched");
        if exists {
            fs::write(&target, "keep me").unwrap();
        }
        symlink(&target, c.store.join(".index-dirty")).unwrap();
        c.publish("Second.");
        let expected = exists.then(|| "keep me".to_owned());
        if fs::read_to_string(&target).ok() != expected {
            failures.push(("marker", exists));
        }

        let svg = c._tmp.path().join("picture.svg");
        fs::write(
            &svg,
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="12" height="12"/>"#,
        )
        .unwrap();
        pass(&c.publish("![Picture](picture.svg)"));
        let asset = fs::read_dir(c.file("assets"))
            .unwrap()
            .next()
            .unwrap()
            .unwrap();
        let cache = c._tmp.path().join("cache");
        fs::create_dir(&cache).unwrap();
        let dest = cache.join(asset.file_name());
        symlink(&target, &dest).unwrap();
        pass(&c.run(&["view", &c.id, "--cache", cache.to_str().unwrap(), "--json"]));
        if fs::symlink_metadata(&dest).unwrap().is_symlink()
            || fs::read(dest).unwrap() != fs::read(asset.path()).unwrap()
        {
            failures.push(("cache", exists));
        }
    }
    assert!(
        failures.is_empty(),
        "symlink was followed or accepted: {failures:?}"
    );
}

#[test]
fn a02_index_rejects_every_truncated_row_prefix_without_changing_ids() {
    let c = Case::new("First.");
    let apart = c._tmp.path().join("another.ade.md");
    fs::write(&apart, format!("{HEAD}Independent.\n")).unwrap();
    pass(&c.run(&["publish", apart.to_str().unwrap()]));
    let path = c.store.join("index.tsv");
    let index = fs::read_to_string(&path).unwrap();
    let lines = index.lines().collect::<Vec<_>>();
    let mut observed = Vec::new();
    for count in 1..lines.len() {
        eprintln!("truncate index.tsv to {count} complete lines");
        fs::write(&path, format!("{}\n", lines[..count].join("\n"))).unwrap();
        observed.push(value(&c.run(&["list", "--json"]))["ended"]["total"].clone());
        assert!(c.view()["version"].is_number());
    }
    let out = c.publish("First artifact updated.");
    assert_eq!(
        (observed, pass(&out).trim()),
        (vec![json!(2); lines.len() - 1], c.id.as_str())
    );
}

#[test]
fn a03_committed_records_return_ids_and_rebuild_skips_unreadable_meta() {
    let c = Case::new("First.");
    let block = c.block(0, 0);
    let idx = c.store.join("index.tsv");
    fs::rename(&idx, c.store.join("index.good")).unwrap();
    fs::create_dir(&idx).unwrap();
    eprintln!("force index replacement to fail: {idx:?} is a directory");
    let pin = c.pin(&block, &[]);
    let publish = c.publish("Second.");
    let shown = c.view();
    assert_eq!(shown["pins"].as_array().unwrap().len(), 1);
    assert_eq!(shown["version"], 2);
    assert!(c.store.join(".index-dirty").is_file());

    let corrupt = c.store.join("a/broken/meta.json");
    fs::create_dir(corrupt.parent().unwrap()).unwrap();
    fs::write(&corrupt, b"{").unwrap();
    let list = c.run(&["list", "--json"]);
    let count = c.run(&["count", "--unseen"]);
    let healthy = c.publish("Third.");
    assert_eq!(pass(&pin).trim(), shown["pins"][0]["id"]);
    assert_eq!(pass(&publish).trim(), c.id);
    assert_eq!(value(&list)["ended"]["total"], 1);
    assert!(String::from_utf8_lossy(&list.stderr).contains("broken/meta.json"));
    assert_eq!(pass(&count).trim(), "1");
    assert_eq!(pass(&healthy).trim(), c.id);
}

#[test]
fn a04_identical_blocks_use_heading_then_unambiguous_ordinal() {
    fn sections(names: &[&str]) -> String {
        names
            .iter()
            .map(|name| format!("## {name}\n\nSame content.\n\n"))
            .collect()
    }
    let mut outcomes = Vec::new();
    for (old, new, expected) in [
        (vec!["A", "B"], vec!["Renamed B"], vec![None]),
        (vec!["B", "A"], vec!["Renamed B"], vec![None]),
        (vec!["A", "B"], vec!["B", "A"], vec![Some(1), Some(0)]),
        (vec!["A", "B"], vec!["Y", "Z"], vec![Some(0), Some(1)]),
        (vec!["A", "B"], vec!["Z", "B"], vec![Some(0), Some(1)]),
        (vec!["A"], vec!["Y", "Z"], vec![None, None]),
    ] {
        let c = Case::new(&sections(&old));
        let ids: Vec<_> = (0..old.len()).map(|s| c.block(s, 0)).collect();
        for id in &ids {
            pass(&c.pin(id, &[]));
        }
        pass(&c.publish(&sections(&new)));
        let matched: Vec<_> = (0..new.len())
            .map(|s| ids.iter().position(|id| *id == c.block(s, 0)))
            .collect();
        if matched != expected {
            outcomes.push((old, new, matched, expected));
        }
    }
    assert!(
        outcomes.is_empty(),
        "wrong block inherited an id: {outcomes:?}"
    );
}

#[test]
fn a05_quote_never_moves_to_another_block() {
    let c = Case::new("First FIXME.\n\nSecond FIXME.");
    let a = c.block(0, 0);
    let pin = c.pin(&a, &["--quote", "FIXME", "--start", "6", "--end", "11"]);
    let pin = pass(&pin).trim();
    // First exercise the no-longer-matching ID case without relying on A10.
    pass(&c.publish("First is fixed.\n\nSecond FIXME."));
    let show = c.run(&["comment", "show", pin, "--for-agent"]);
    let seen = c.view();
    assert!(pass(&show).contains("Outdated block:"));
    assert!(seen["pins"][0]["location"].is_null());
    assert!(!pass(&show).contains("Patch:"));

    // Also exercise the preserved ID case in the actual patch reproduction.
    let c = Case::new("First FIXME.\n\nSecond FIXME.");
    let a = c.block(0, 0);
    pass(&c.pin(&a, &["--quote", "FIXME", "--start", "6", "--end", "11"]));
    pass(&c.patch(&a, Some("1"), "First is fixed."));
    let view = c.view();
    assert_eq!(view["sections"][0]["blocks"][0]["id"], a);
    assert_eq!(view["pins"][0]["outdated"], true);
}

#[test]
fn a06_invalid_or_duplicate_block_ids_are_regenerated_and_commands_quote_arguments() {
    let mut failures = Vec::new();
    for problem in ["duplicate", "wrong format", "null", "missing"] {
        let c = Case::new("First.\n\nSecond.");
        let path = c.file("v/1/blocks.json");
        let mut map = json_file(&path);
        match problem {
            "duplicate" => map["blocks"][1]["id"] = map["blocks"][0]["id"].clone(),
            "wrong format" => map["blocks"][1]["id"] = json!("not issued"),
            "null" => map["blocks"][1]["id"] = Value::Null,
            _ => {
                map["blocks"][1].as_object_mut().unwrap().remove("id");
            }
        }
        fs::write(&path, serde_json::to_vec(&map).unwrap()).unwrap();
        let output = c.run(&["view", &c.id, "--json"]);
        if !output.status.success() {
            failures.push(problem);
            continue;
        }
        let view = value(&output);
        let b = c.block(0, 1);
        let saved = json_file(&path);
        if saved == map
            || saved["blocks"][1]["id"] != b
            || view["sections"][0]["blocks"][0]["id"] == b
        {
            failures.push(problem);
        }
    }
    assert!(
        failures.is_empty(),
        "invalid block maps survived: {failures:?}"
    );
    let c = Case::new("First.");
    let b = c.block(0, 0);
    let pin = c.pin(&b, &[]);
    let show = c.run(&["comment", "show", pass(&pin).trim(), "--for-agent"]);
    assert!(pass(&show).contains(&format!("patch --block '{b}' ")));
    assert!(pass(&show).contains(&format!(" -- '{}' '-'", c.id)));
    assert!(pass(&show).contains("'\\''quote'\\'''"));
}

#[test]
fn a07_release_requires_the_current_claim_token() {
    let c = Case::new("First.");
    let added = c.pin(&c.block(0, 0), &[]);
    let id = pass(&added).trim();
    let first = c.run(&["deliver", "claim", id]);
    let path = c.store.join(".local/claims").join(id);
    fs::File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(SystemTime::now() - Duration::from_secs(70))
        .unwrap();
    eprintln!("claim mtime set 70 seconds in the past");
    let second = c.run(&["deliver", "claim", id]);
    assert_ne!(pass(&first), pass(&second));
    let missing = c.run(&["deliver", "release", id]);
    let third = c.run(&["deliver", "claim", id]);
    fail(&missing, "--token");
    fail(&third, "already claimed");
    fail(
        &c.run(&["deliver", "release", id, "--token", pass(&first).trim()]),
        "claim token",
    );
    pass(&c.run(&["deliver", "release", id, "--token", pass(&second).trim()]));
}

#[test]
fn a08_typed_row_quotes_preserve_empty_field_positions() {
    let mut collisions = Vec::new();
    for (old, new, quote) in [
        ("Task | Kim |", "Task | | Kim", "Task | Kim | "),
        ("Task | | Kim", "Task | Kim |", "Task |  | Kim"),
        ("Review | Lee |", "Review | | Lee", "Review | Lee | "),
    ] {
        let c = Case::new(&format!("::todo\n{old}\n::"));
        let b = c.block(0, 0);
        pass(&c.pin(&b, &["--version", "1", "--row", "0"]));
        let first = c.view();
        pass(&c.patch(&b, Some("1"), &format!("::todo\n{new}\n::")));
        let current = c.view();
        if first["pins"][0]["anchor"]["quote"] != quote || current["pins"][0]["outdated"] != true {
            collisions.push((
                old,
                new,
                first["pins"][0].clone(),
                current["pins"][0].clone(),
            ));
        }
    }
    assert!(
        collisions.is_empty(),
        "row fields were collapsed: {collisions:?}"
    );
}

#[test]
fn a08_legacy_row_pin_uses_its_original_revision_and_preserves_column_positions() {
    let c = Case::new("::todo\nTask | Kim |\n::");
    let block = c.block(0, 0);
    let pin = c.pin(&block, &["--version", "1", "--row", "0"]);
    let pin = pass(&pin).trim();
    // Recreate the pre-upgrade record format; the published revision is untouched.
    let suffix = pin.split_once('.').unwrap().1;
    let path = c.file(&format!("comments/{suffix}.json"));
    let mut legacy = json_file(&path);
    legacy.as_object_mut().unwrap().remove("row_key");
    legacy["anchor"]["quote"] = json!("Task | Kim");
    let bytes = serde_json::to_vec(&legacy).unwrap();
    fs::write(&path, &bytes).unwrap();
    let original = c.view();
    assert_eq!(original["version"], 1);
    assert_eq!(original["pins"][0]["anchor"]["quote"], "Task | Kim");
    assert_eq!(original["pins"][0]["location"]["row"], 0);
    assert_eq!(original["pins"][0]["outdated"], false);
    assert!(pass(&c.run(&["comment", "show", pin, "--for-agent"])).contains("Patch:"));

    pass(&c.patch(&block, Some("1"), "::todo\nTask | | Kim\nTask | Kim |\n::"));
    assert_eq!(c.view()["pins"][0]["location"]["row"], 1);
    assert!(pass(&c.run(&["comments", &c.id, "--open"])).contains("row 1"));

    pass(&c.patch(&block, Some("2"), "::todo\nTask | | Kim\n::"));
    assert_eq!(c.view()["pins"][0]["outdated"], true);
    assert!(!pass(&c.run(&["comment", "show", pin, "--for-agent"])).contains("Patch:"));
    assert_eq!(
        fs::read(&path).unwrap(),
        bytes,
        "historical records must stay immutable"
    );
}

#[test]
fn a08_literal_pipe_cannot_make_two_different_rows_the_same_target() {
    let before = r"Task | Kim \| Lee | Friday";
    let after = r"Task \| Kim | Lee | Friday";
    let c = Case::new(&format!("::todo\n{before}\n::"));
    let block = c.block(0, 0);
    let pin = c.pin(&block, &["--version", "1", "--row", "0"]);
    let pin = pass(&pin).trim();
    assert_eq!(
        c.view()["pins"][0]["anchor"]["quote"],
        "Task | Kim | Lee | Friday"
    );
    pass(&c.patch(&block, Some("1"), &format!("::todo\n{after}\n::")));
    let view = c.view();
    assert_eq!(view["pins"][0]["outdated"], true);
    assert!(view["pins"][0]["location"].is_null());
    assert!(!pass(&c.run(&["comment", "show", pin, "--for-agent"])).contains("Patch:"));
}

#[test]
fn a09_seen_marks_the_observed_version_and_list_uses_the_same_local_state() {
    let c = Case::new("First.");
    assert_eq!(c.view()["version"], 1);
    pass(&c.publish("Second."));
    let seen = c.run(&["seen", &c.id, "--version", "1"]);
    pass(&seen);
    for (n, stored, unseen) in [(1, 1, true), (2, 2, false), (27, 2, false)] {
        pass(&c.run(&["seen", &c.id, "--version", &n.to_string()]));
        assert_eq!(json_file(&c.store.join(".local/seen").join(&c.id)), stored);
        assert_eq!(c.row()["unseen"], unseen);
        assert_eq!(
            pass(&c.run(&["count", "--unseen"])).trim(),
            if unseen { "1" } else { "0" }
        );
    }
}

#[test]
fn explicit_confirmation_sorts_after_unconfirmed_across_pages_until_republished() {
    let c = Case::new("Oldest.");
    for name in ["B", "C"] {
        let file = c._tmp.path().join(format!("{name}.ade.md"));
        fs::write(&file, format!("{HEAD}{name}.\n")).unwrap();
        pass(&c.run(&["publish", file.to_str().unwrap()]));
    }
    let rows = value(&c.run(&["list", "--json"]));
    let ordered = rows["ended"]["rows"].as_array().unwrap();
    let ids = ordered
        .iter()
        .map(|r| r["id"].as_str().unwrap())
        .collect::<Vec<_>>();
    for id in &ids[..2] {
        pass(&c.run(&["confirm", "--version", "1", "--", id]));
    }
    assert_eq!(pass(&c.run(&["count", "--unseen"])).trim(), "1");
    let mut page = value(&c.run(&["list", "--limit", "1", "--json"]))["ended"].take();
    for (i, id) in [ids[2], ids[0], ids[1]].iter().enumerate() {
        assert_eq!(page["rows"][0]["id"], *id);
        assert_eq!(page["rows"][0]["confirmed"], i > 0);
        assert_eq!(page["rows"][0]["unseen"], i == 0);
        if i < 2 {
            page = value(&c.run(&[
                "list",
                "--limit",
                "1",
                "--json",
                "--after",
                page["next"].as_str().unwrap(),
            ]));
        }
    }
    assert!(page["next"].is_null());
    pass(&c.run(&["confirm", "--version", "1", "--undo", ids[0]]));
    assert_eq!(pass(&c.run(&["count", "--unseen"])).trim(), "2");
    pass(&c.run(&["confirm", "--version", "1", &c.id]));
    pass(&c.publish("Revised."));
    fail(
        &c.run(&["confirm", "--version", "1", &c.id]),
        "version changed",
    );
    assert_eq!(c.row()["confirmed"], false);
    assert_eq!(c.row()["unseen"], true);
}

#[test]
fn permanent_delete_checks_the_version_and_removes_only_the_owned_tree() {
    let c = Case::new("First.");
    pass(&c.publish("Second."));
    pass(&c.run(&["seen", "--version", "2", &c.id]));
    pass(&c.run(&["confirm", "--version", "2", &c.id]));
    let added = c.pin(&c.block(0, 0), &[]);
    let comment = pass(&added).trim();
    pass(&c.run(&["deliver", "claim", comment]));
    let other = c._tmp.path().join("keep.ade.md");
    fs::write(&other, format!("{HEAD}Other.\n")).unwrap();
    let keep = pass(&c.run(&["publish", other.to_str().unwrap()]))
        .trim()
        .to_owned();
    let delete = |version| c.run(&["delete", "--version", version, "--yes", "--", &c.id]);
    fail(&c.run(&["delete", "--version", "2", &c.id]), "--yes");
    fail(&delete("1"), "version changed");
    assert!(c.file("v/1/report.ade.md").is_file());
    assert!(c.file("v/2/report.ade.md").is_file());
    #[cfg(unix)]
    {
        let real = c.store.join("saved");
        fs::rename(c.file(""), &real).unwrap();
        let link = c.store.join("a").join(&c.id);
        std::os::unix::fs::symlink(&real, &link).unwrap();
        fail(&delete("2"), "not a stored report directory");
        fs::remove_file(&link).unwrap();
        fs::rename(&real, &link).unwrap();
        std::os::unix::fs::symlink(&other, c.file("external")).unwrap();
    }
    pass(&delete("2"));
    assert!(!c.file("").exists());
    assert!(!c.store.join(".local/seen").join(&c.id).exists());
    assert!(!c.store.join(".local/claims").join(comment).exists());
    let receipt = value(&c.run(&["deliver", "status", comment, "--json"]));
    assert_eq!(receipt["comment"]["exists"], false);
    assert!(!c.run(&["deliver", "claim", comment]).status.success());
    assert_eq!(
        fs::read_to_string(&c.draft).unwrap(),
        format!("{HEAD}Second.\n")
    );
    assert_eq!(
        fs::read_to_string(other).unwrap(),
        format!("{HEAD}Other.\n")
    );
    for _ in 0..2 {
        let list = value(&c.run(&["list", "--json"]));
        assert_eq!(list["ended"]["total"], 1);
        assert_eq!(list["ended"]["rows"][0]["id"], keep);
        fs::write(c.store.join(".index-dirty"), "").unwrap();
    }
}

#[test]
fn permanent_delete_preflights_local_cleanup_before_removing_the_report() {
    let c = Case::new("Keep this.");
    fs::create_dir_all(c.store.join(".local/inbox.json")).unwrap();
    let out = c.run(&["delete", "--version", "1", "--yes", &c.id]);
    assert!(!out.status.success());
    assert!(c.file("v/1/report.ade.md").is_file());
    assert_eq!(c.row()["id"], c.id);
}

#[test]
fn a10_patch_checks_the_observed_text_only_for_the_target_block() {
    let c = Case::new("One.\n\nTwo.");
    let a = c.block(0, 0);
    let b = c.block(0, 1);
    let first = c.patch(&a, Some("1"), "Accepted edit.");
    pass(&first);
    fail(&c.patch(&a, Some("1"), "Conflicting edit."), "stale patch");
    pass(&c.patch(&b, Some("1"), "Independent edit."));
    fail(&c.patch(&b, Some("99"), "Unknown version edit."), "version");
    assert_eq!(c.view()["version"], 3);
    assert!(pass(&c.run(&["read", &c.id])).contains("Accepted edit.\n\nIndependent edit."));
}

#[test]
fn a11_patch_rejects_a_replacement_of_a_different_kind() {
    let c = Case::new("::stats\nJobs | 12\n::");
    let b = c.block(0, 0);
    let result = c.patch(&b, Some("1"), "Jobs | 13");
    fail(&result, "include the ::stats fence");
    assert_eq!(c.view()["version"], 1);
    pass(&c.patch(&b, Some("1"), "::stats\nJobs | 13\n::"));
}

#[test]
fn a12_delivered_messages_name_the_comment_and_give_copyable_commands() {
    let c = Case::new("First.");
    let b = c.block(0, 0);
    let pin = c.pin(&b, &[]);
    let pin = pass(&pin).trim();
    let feedback = c.run(&["comment", "add", &c.id, "--body", "Describe the results."]);
    let feedback = pass(&feedback).trim();
    let root = fs::canonicalize(&c.store).unwrap();
    let draft = fs::canonicalize(&c.draft).unwrap();
    for (kind, id) in [("pin", pin), ("feedback", feedback)] {
        let output = c.run(&["comment", "show", id, "--for-agent"]);
        let actual = pass(&output);
        let quoted = |p: &Path| p.to_string_lossy().replace('\'', "'\\''");
        let normalized = actual
            .replace(&quoted(&root), "<store>")
            .replace(&draft.to_string_lossy().to_string(), "<draft>")
            .replace(&quoted(&draft), "<draft>")
            .replace(id, "<comment>")
            .replace(&c.id, "<artifact>")
            .replace(&b, "<block>");
        let golden =
            Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("tests/golden/delivery-{kind}.txt"));
        if std::env::var_os("ADE_UPDATE_GOLDENS").is_some() {
            fs::write(&golden, &normalized).unwrap();
        }
        assert!(actual.contains(&format!("Comment: {id}")), "{actual}");
        assert_eq!(normalized, fs::read_to_string(&golden).unwrap());
    }
}

#[test]
fn a13_outdated_unresolved_pins_are_listed_and_counted_until_resolved() {
    let c = Case::new("First.\n\nSecond.");
    let pin = c.pin(&c.block(0, 0), &[]);
    let pin = pass(&pin).trim();
    let live = c.pin(&c.block(0, 1), &[]);
    let live = pass(&live).trim();
    let feedback = c.run(&["comment", "add", &c.id, "--body", "Feedback."]);
    let feedback = pass(&feedback).trim();
    pass(&c.publish("Edited.\n\nSecond."));
    let open = c.run(&["comments", &c.id, "--open"]);
    assert!(pass(&open).contains(&format!("{pin} · outdated")));
    assert!(pass(&open).contains(live));
    assert!(pass(&open).contains(feedback));
    assert_eq!(c.row()["open_pins"], 3);
    fs::remove_file(c.store.join("index.tsv")).unwrap();
    assert_eq!(c.row()["open_pins"], 3);
    pass(&c.run(&["comment", "resolve", pin]));
    assert!(!pass(&c.run(&["comments", &c.id, "--open"])).contains(pin));
    assert_eq!(c.row()["open_pins"], 2);
}

#[test]
fn a14_publish_id_must_exist_and_recovery_never_targets_the_draft() {
    let c = Case::new("First.");
    let unknown = c.run(&["publish", c.draft.to_str().unwrap(), "--id", "typo"]);
    pass(&c.publish("Second."));
    let untracked = c._tmp.path().join("untracked.ade.md");
    let untracked_text = format!("{HEAD}Untracked edit.\n");
    fs::write(&untracked, &untracked_text).unwrap();
    let stale = c.run(&["publish", untracked.to_str().unwrap(), "--id", &c.id]);
    fail(&unknown, "unknown artifact");
    assert!(!c.store.join("a/typo").exists());
    fail(&stale, "stale-draft");
    let stderr = std::str::from_utf8(&stale.stderr).unwrap();
    let fix = stderr
        .lines()
        .find_map(|l| {
            l.split_once(" | fix: ")
                .filter(|(msg, _)| msg.contains("stale-draft"))
                .map(|(_, fix)| fix)
        })
        .unwrap();
    assert!(
        fix.contains("--store")
            && fix.contains("read --to")
            && fix.contains(&format!("-- '{}'", c.id)),
        "{fix}"
    );
    let recovery = Command::new("/bin/sh")
        .env("ADE_TEST_BIN", env!("CARGO_BIN_EXE_ade"))
        .env("TMPDIR", c._tmp.path())
        .args([
            "-c",
            &format!("ade() {{ \"$ADE_TEST_BIN\" \"$@\"; }}\n{fix}"),
        ])
        .output()
        .unwrap();
    let recovered = PathBuf::from(pass(&recovery).trim());
    assert_ne!(recovered, c.draft);
    assert_eq!(fs::read_to_string(untracked).unwrap(), untracked_text);
    assert!(fs::read_to_string(recovered).unwrap().contains("Second."));

    // A patch is independent of the published draft path, even if its parent disappeared.
    let active = c._tmp.path().join("active");
    let preserved = c._tmp.path().join("preserved");
    fs::create_dir(&active).unwrap();
    let draft = active.join("draft.ade.md");
    let contents = format!("{HEAD}Third.\n");
    pass(&c.run(&["read", &c.id, "--to", draft.to_str().unwrap()]));
    fs::write(&draft, &contents).unwrap();
    pass(&c.run(&["publish", draft.to_str().unwrap(), "--id", &c.id]));
    let block = c.block(0, 0);
    fs::rename(&active, &preserved).unwrap();
    fs::write(&active, "untouched").unwrap();
    let patch = c.patch(&block, Some("3"), "Patched.");
    pass(&patch);
    assert!(
        !std::str::from_utf8(&patch.stderr)
            .unwrap()
            .contains("draft-sync")
    );
    assert_eq!(
        fs::read_to_string(preserved.join("draft.ade.md")).unwrap(),
        contents
    );
    assert_eq!(fs::read_to_string(active).unwrap(), "untouched");
}

#[test]
fn a15_identical_publication_is_a_noop() {
    let c = Case::new("First.");
    let v1 = c.view();
    let same = c.publish("First.");
    assert_eq!(pass(&same).trim(), c.id);
    assert_eq!(c.view()["version"], v1["version"]);
    assert!(!c.file("v/2").exists());
    assert!(String::from_utf8_lossy(&same.stderr).contains("unchanged"));
    pass(&c.publish("Second."));
    assert_eq!(c.view()["version"], 2);
    let repeated = c.publish("Second.");
    assert!(String::from_utf8_lossy(&repeated.stderr).contains("unchanged"));
    assert_eq!(c.view()["version"], 2);
}

#[test]
fn a16_my_turn_filters_before_paging_and_composes_with_scope_and_query() {
    let c = Case::new("Normal report.");
    let scope = c._tmp.path().join("scope");
    let elsewhere = c._tmp.path().join("elsewhere");
    fs::create_dir(&scope).unwrap();
    fs::create_dir(&elsewhere).unwrap();
    let mut expected = Vec::new();
    for (cwd, title, status, ask, keep) in [
        (&scope, "Deploy is waiting", "needs-decision", "none", true),
        (
            &scope,
            "Deploy needs an owner",
            "partial",
            "Choose an owner",
            true,
        ),
        (&scope, "Deploy has no asks", "done", "none", false),
        (
            &scope,
            "Other work needs a decision",
            "needs-decision",
            "Pick A",
            false,
        ),
        (
            &elsewhere,
            "Deploy elsewhere is waiting",
            "needs-decision",
            "none",
            false,
        ),
    ] {
        let source = cwd.join(format!("{title}.ade.md"));
        let src = HEAD
            .replace("Review fixture", title)
            .replace("status: partial", &format!("status: {status}"))
            .replace("ask: none", &format!("ask: {ask}"));
        fs::write(&source, format!("{src}Result.\n")).unwrap();
        let args = ["publish", source.to_str().unwrap()];
        let output = c.command(&args).current_dir(cwd).output().unwrap();
        c.trace(&args, &output);
        let id = pass(&output).trim();
        if keep {
            expected.push(id.to_owned());
        }
    }
    let scope = fs::canonicalize(scope).unwrap();
    let flags = [
        "list",
        "--scope",
        scope.to_str().unwrap(),
        "--filter",
        "Deploy",
        "--limit",
        "1",
        "--json",
    ];
    let unfiltered = value(&c.run(&flags));
    assert_eq!(unfiltered["ended"]["total"], 3);
    let mut flags = flags.to_vec();
    flags.push("--my-turn");
    let first = value(&c.run(&flags));
    let first = &first["ended"];
    assert_eq!(first["total"], 2);
    flags.extend_from_slice(&["--after", first["next"].as_str().unwrap()]);
    let second = value(&c.run(&flags));
    assert_eq!(second["total"], 2);
    assert!(second["next"].is_null());
    let a = &first["rows"][0];
    let b = &second["rows"][0];
    assert!(
        (a["published_ms"].as_u64(), a["id"].as_str())
            > (b["published_ms"].as_u64(), b["id"].as_str())
    );
    let mut found = [a["id"].as_str().unwrap(), b["id"].as_str().unwrap()];
    found.sort_unstable();
    expected.sort_unstable();
    assert_eq!(found.as_slice(), expected);
}

#[test]
fn a17_only_current_claim_owner_can_refresh_an_unsent_claim() {
    let c = Case::new("First.");
    let pin = c.pin(&c.block(0, 0), &[]);
    let id = pass(&pin).trim();
    let first = c.run(&["deliver", "claim", id]);
    let first = pass(&first).trim();
    let path = c.store.join(".local/claims").join(id);
    let age = || {
        fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(SystemTime::now() - Duration::from_secs(70))
            .unwrap();
    };
    age();
    let second = c.run(&["deliver", "claim", id]);
    let second = pass(&second).trim();
    age();
    let before = fs::metadata(&path).unwrap().modified().unwrap();
    fail(
        &c.run(&["deliver", "refresh", id, "--token", first]),
        "claim token",
    );
    assert_eq!(fs::metadata(&path).unwrap().modified().unwrap(), before);
    let saved = fs::read(&path).unwrap();
    pass(&c.run(&["deliver", "refresh", id, "--token", second]));
    assert!(fs::metadata(&path).unwrap().modified().unwrap() > before);
    assert_eq!(
        json_file(&path),
        serde_json::from_slice::<Value>(&saved).unwrap()
    );
    fail(&c.run(&["deliver", "claim", id]), "already claimed");
    pass(&c.run(&["deliver", "sent", id, "--token", second]));
    fail(
        &c.run(&["deliver", "refresh", id, "--token", second]),
        "already sent",
    );
}
