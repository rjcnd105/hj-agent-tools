use serde_json::{Value, json};
use std::{
    fs,
    io::Write,
    path::PathBuf,
    process::{Child, Command, Output, Stdio},
    time::{Duration, SystemTime},
};

const REPORT: &str = "# Pin contract\n> Pins track a quote.\nstatus: info\nask: none\nrisk: none\ngaps: none\n\n## The first finding has the quote\n\n😀 Here is the quoted part.\n\nAn independent paragraph stays put.\n\n## The second finding is a table\n\n::stats\nMeasured | 42ms\n::\n";

struct Case {
    _tmp: tempfile::TempDir,
    source: PathBuf,
    store: PathBuf,
    id: String,
}

fn ok(out: Output) -> String {
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

fn fail(out: Output, message: &str) {
    assert!(
        !out.status.success(),
        "unexpected success: {:?}",
        out.stdout
    );
    let error = String::from_utf8_lossy(&out.stderr);
    assert!(error.contains(message), "{error}");
}

impl Case {
    fn new() -> Self {
        Self::with_id(None)
    }

    fn with_id(id: Option<&str>) -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let mut case = Self {
            source: tmp.path().join("report.ade.md"),
            store: tmp.path().join("store"),
            _tmp: tmp,
            id: String::new(),
        };
        fs::write(&case.source, REPORT).unwrap();
        case.id = ok(case.cmd(&["publish"]).arg(&case.source).output().unwrap())
            .trim()
            .into();
        if let Some(id) = id {
            // A store from the old CLI can still contain an explicitly named ID.
            let dir = case.store.join("a").join(id);
            fs::rename(case.store.join("a").join(&case.id), &dir).unwrap();
            let path = dir.join("meta.json");
            let mut meta: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
            meta["id"] = json!(id);
            fs::write(path, serde_json::to_vec(&meta).unwrap()).unwrap();
            fs::remove_file(case.store.join("index.tsv")).unwrap();
            case.id = id.into();
        }
        case
    }

    fn cmd(&self, args: &[&str]) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_ade"));
        cmd.env_remove("HC_TERMINAL_ID")
            .arg("--store")
            .arg(&self.store)
            .args(args);
        cmd
    }

    fn run(&self, args: &[&str]) -> String {
        ok(self.cmd(args).output().unwrap())
    }

    fn publish(&self, source: &str) -> String {
        fs::write(&self.source, source).unwrap();
        ok(self.cmd(&["publish"]).arg(&self.source).output().unwrap())
            .trim()
            .to_owned()
    }

    fn view(&self) -> Value {
        serde_json::from_str(&self.run(&["view", "--json", "--", &self.id])).unwrap()
    }

    fn block_ids(&self) -> Vec<String> {
        self.view()["sections"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|s| s["blocks"].as_array().unwrap())
            .map(|b| b["id"].as_str().unwrap().to_owned())
            .collect()
    }

    fn pin(&self, block: &str) -> String {
        self.run(&[
            "comment",
            "add",
            &self.id,
            "--kind",
            "pin",
            "--block",
            block,
            "--quote",
            "quoted part",
            "--start",
            "15",
            "--end",
            "26",
            "--body",
            "What does this mean?",
        ])
        .trim()
        .to_owned()
    }

    fn open_pins(&self) -> usize {
        let list: Value = serde_json::from_str(&self.run(&["list", "--json"])).unwrap();
        let count = list["ended"]["rows"][0]["open_pins"].as_u64().unwrap() as usize;
        assert_eq!(
            count,
            self.view()["pins"]
                .as_array()
                .unwrap()
                .iter()
                .chain(self.view()["feedback"].as_array().unwrap().iter())
                .filter(|p| p["resolved"] == false)
                .count()
        );
        count
    }

    fn patch(&self, block: &str, text: &str) -> Output {
        let version = self.view()["version"].to_string();
        let mut child = self
            .cmd(&[
                "patch",
                "--block",
                block,
                "--version",
                &version,
                "--",
                &self.id,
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
            .write_all(text.as_bytes())
            .unwrap();
        child.wait_with_output().unwrap()
    }
}

#[test]
fn quoted_pin_follows_its_block_and_an_outdated_pin_stays_open() {
    let c = Case::new();
    let block = c.block_ids().remove(0);
    let pin = c.pin(&block);
    let edited = REPORT.replace(
        "An independent paragraph stays put.",
        "Elsewhere has the quoted part too.",
    );
    assert_eq!(c.publish(&edited), c.id);
    let view = c.view();
    assert_eq!(view["pins"][0]["id"], pin);
    assert_eq!(
        view["pins"][0]["location"],
        json!({"block":block,"quote":"quoted part","range":{"start":15,"end":26}})
    );
    let edited = edited.replace(
        "😀 Here is the quoted part.",
        "The old paragraph is different now.",
    );
    assert_eq!(c.publish(&edited), c.id);
    let view = c.view();
    assert_eq!(view["pins"][0]["outdated"], true);
    assert_eq!(view["pins"][0]["location"], Value::Null);
    assert_eq!(c.open_pins(), 1);
    assert!(
        c.run(&["comments", &c.id, "--open"])
            .contains("Outdated block:")
    );
    fs::remove_file(c.store.join("index.tsv")).unwrap();
    assert_eq!(c.open_pins(), 1);
}

#[test]
fn claims_are_exclusive_and_pin_counts_survive_rebuilds_and_state_changes() {
    let c = Case::new();
    let blocks = c.block_ids();
    let pin = c.pin(&blocks[0]);
    let prompt = c.run(&[
        "comment",
        "add",
        &c.id,
        "--block",
        &blocks[2],
        "--row",
        "0",
        "--version",
        "1",
        "--prompt",
        "근거",
    ]);
    let prompt = prompt.trim();
    let feedback = c.run(&[
        "comment",
        "add",
        &c.id,
        "--kind",
        "feedback",
        "--body",
        "Whole-report feedback",
    ]);
    assert_eq!(c.open_pins(), 3);
    assert_eq!(c.view()["feedback"][0]["id"], feedback.trim());
    assert_eq!(
        c.view()["pins"][1]["location"],
        json!({"block":blocks[2],"row":0,"quote":"Measured | 42ms | "})
    );
    let reply = c.run(&["comment", "reply", &pin, "--body", "A specific follow-up"]);
    assert_eq!(c.view()["pins"][0]["replies"][0]["id"], reply.trim());
    let mut claims: Vec<Child> = (0..2)
        .map(|_| {
            c.cmd(&["deliver", "claim", &pin])
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap()
        })
        .collect();
    let mut outcomes = claims
        .drain(..)
        .map(|child| child.wait_with_output().unwrap())
        .collect::<Vec<_>>();
    outcomes.sort_by_key(|out| out.status.success());
    assert!(outcomes.pop().unwrap().status.success());
    fail(outcomes.remove(0), "already claimed");

    let resolved = c.run(&["comment", "resolve", &pin]);
    assert_ne!(resolved.trim(), pin);
    assert_eq!(c.open_pins(), 2);
    assert!(
        !c.run(&["comments", &c.id, "--open"])
            .contains("What does this mean?")
    );
    c.run(&["comment", "reopen", &pin]);
    assert_eq!(c.open_pins(), 3);
    c.run(&["comment", "delete", &pin]);
    assert_eq!(c.open_pins(), 2);
    fs::remove_file(c.store.join("index.tsv")).unwrap();
    assert_eq!(c.open_pins(), 2);
    c.publish(REPORT);
    assert_eq!(c.open_pins(), 2);
    c.run(&["comment", "delete", prompt]);
    assert_eq!(c.open_pins(), 1);
    c.run(&["comment", "resolve", feedback.trim()]);
    assert_eq!(c.open_pins(), 0);
}

#[test]
fn released_and_expired_claims_can_be_taken_over_but_receipts_cannot() {
    let c = Case::new();
    let id = c.pin(&c.block_ids()[0]);
    let claim_path = c.store.join(".local/claims").join(&id);
    let age_claim = || {
        fs::File::options()
            .write(true)
            .open(&claim_path)
            .unwrap()
            .set_modified(SystemTime::now() - Duration::from_secs(61))
            .unwrap();
    };
    let run = |command| c.run(&["deliver", command, &id]).trim().to_owned();
    let reject = |args: &[&str], reason| fail(c.cmd(args).output().unwrap(), reason);

    let first = run("claim");
    reject(&["deliver", "claim", &id], "already claimed");
    c.run(&["deliver", "release", &id, "--token", &first]);
    let foreign = run("claim");
    assert!(!first.is_empty() && first != foreign);
    reject(&["deliver", "claim", &id], "already claimed");
    age_claim();
    let successor = run("claim");
    assert_ne!(successor, foreign);
    for command in ["release", "sent"] {
        reject(
            &["deliver", command, &id, "--token", &foreign],
            "claim token",
        );
    }
    reject(&["deliver", "delivered", &id], "not sent");
    c.run(&["deliver", "sent", &id, "--token", &successor]);
    for state in ["sent", "delivered"] {
        if state == "delivered" {
            c.run(&["deliver", state, &id, "--token", &successor]);
        }
        age_claim();
        reject(&["deliver", "claim", &id], "already sent");
        reject(
            &["deliver", "release", &id, "--token", &successor],
            "already sent",
        );
    }
}

fn snapshot_store(root: &std::path::Path) -> std::collections::BTreeMap<PathBuf, Option<Vec<u8>>> {
    fn walk(
        path: &std::path::Path,
        files: &mut std::collections::BTreeMap<PathBuf, Option<Vec<u8>>>,
    ) {
        for entry in fs::read_dir(path).unwrap() {
            let entry = entry.unwrap();
            let path = entry.path();
            if entry.file_type().unwrap().is_dir() {
                files.insert(path.clone(), None);
                walk(&path, files);
            } else {
                files.insert(path.clone(), Some(fs::read(path).unwrap()));
            }
        }
    }
    let mut files = std::collections::BTreeMap::new();
    walk(root, &mut files);
    files
}

fn delivery_status(c: &Case, id: &str) -> Value {
    let before = snapshot_store(&c.store);
    let out = c.run(&["deliver", "status", id, "--json"]);
    assert_eq!(
        snapshot_store(&c.store),
        before,
        "status wrote to the store"
    );
    serde_json::from_str(&out).unwrap()
}

#[test]
fn a18_status_tracks_claim_refresh_release_takeover_and_receipts() {
    let c = Case::new();
    let id = c.pin(&c.block_ids()[0]);
    let status = || delivery_status(&c, &id);
    let claim = |route| {
        c.run(&["deliver", "claim", &id, "--route", route])
            .trim()
            .to_owned()
    };
    let update = |action, token: &str| c.run(&["deliver", action, &id, "--token", token]);
    let expire = || {
        fs::File::options()
            .write(true)
            .open(c.store.join(".local/claims").join(&id))
            .unwrap()
            .set_modified(SystemTime::now() - Duration::from_secs(61))
            .unwrap()
    };
    let unclaimed = json!({"state":"unclaimed", "token":null, "claimed_ms":null, "age_ms":null, "route":null, "comment":{"exists":true,"resolved":false,"outdated":false}});
    assert_eq!(status(), unclaimed);

    let token = claim("hc-send");
    let claimed = status();
    assert_eq!(claimed["state"], "claimed");
    assert_eq!(claimed["token"], token);
    assert_eq!(claimed["route"], "hc-send");
    assert!(claimed["claimed_ms"].as_u64().unwrap() > 0);
    expire();
    assert!(status()["age_ms"].as_u64().unwrap() >= 61_000);
    update("refresh", &token);
    let refreshed = status();
    assert_eq!(refreshed["state"], "claimed");
    assert_eq!(refreshed["token"], token);
    assert_eq!(refreshed["route"], "hc-send");
    assert!(refreshed["age_ms"].as_u64().unwrap() < 60_000);
    update("release", &token);
    assert_eq!(status(), unclaimed);

    let old = claim("hc-send");
    expire();
    let takeover = claim("notice-file");
    assert_ne!(old, takeover);
    let current = status();
    assert_eq!(current["token"], takeover);
    assert_eq!(current["route"], "notice-file");
    for state in ["sent", "delivered"] {
        update(state, &takeover);
        let receipt = status();
        assert_eq!(receipt["state"], state);
        assert_eq!(receipt["token"], takeover);
        assert_eq!(receipt["route"], "notice-file");
        assert_eq!(receipt["claimed_ms"], current["claimed_ms"]);
        assert!(receipt["age_ms"].as_u64().unwrap() >= current["age_ms"].as_u64().unwrap());
    }
}

#[test]
fn a18_status_reads_previous_claim_formats_without_migrating() {
    let c = Case::new();
    let id = c.pin(&c.block_ids()[0]);
    let path = c.store.join(".local/claims").join(&id);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    for (bytes, token) in [
        (
            b"{\"state\":\"claimed\",\"token\":\"old-token\"}".as_slice(),
            json!("old-token"),
        ),
        (b"".as_slice(), Value::Null),
    ] {
        fs::write(&path, bytes).unwrap();
        let read = delivery_status(&c, &id);
        assert_eq!(read["state"], "claimed");
        assert_eq!(read["route"], Value::Null);
        assert_eq!(read["token"], token);
        assert!(read["claimed_ms"].as_u64().unwrap() > 0);
        assert!(read["age_ms"].is_u64());
        assert_eq!(fs::read(&path).unwrap(), bytes);
    }
}

#[test]
fn a18_status_reports_thread_liveness_for_pins_and_replies() {
    let c = Case::new();
    let block = &c.block_ids()[0];
    let pin = c.pin(block);
    let reply = c.run(&["comment", "reply", &pin, "--body", "Follow-up."]);
    let reply = reply.trim();
    c.run(&["comment", "resolve", &pin]);
    ok(c.patch(block, "The quoted words were removed."));
    for id in [pin.as_str(), reply] {
        assert_eq!(
            delivery_status(&c, id)["comment"],
            json!({"exists":true,"resolved":true,"outdated":true})
        );
    }
    let deletion = c.run(&["comment", "delete", &pin]);
    for id in [pin.as_str(), reply] {
        assert_eq!(
            delivery_status(&c, id)["comment"],
            json!({"exists":false,"resolved":false,"outdated":false})
        );
    }
    for id in [deletion.trim(), &format!("{}.{}", c.id, "0".repeat(32))] {
        let before = snapshot_store(&c.store);
        let out = c
            .cmd(&["deliver", "status", id, "--json"])
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(1));
        assert!(out.stdout.is_empty());
        fail(out, "unknown comment");
        assert_eq!(snapshot_store(&c.store), before);
    }
}

#[test]
fn a18_status_never_creates_a_lock_or_repairs_a_legacy_block_map() {
    let c = Case::new();
    let pin = c.pin(&c.block_ids()[0]);
    let blocks = c.store.join("a").join(&c.id).join("v/1/blocks.json");
    let mut map: Value = serde_json::from_slice(&fs::read(&blocks).unwrap()).unwrap();
    map["blocks"][0]["id"] = json!("legacy-id");
    fs::write(&blocks, serde_json::to_vec(&map).unwrap()).unwrap();
    fs::remove_file(c.store.join(".lock")).unwrap();
    assert_eq!(
        delivery_status(&c, &pin)["comment"],
        json!({"exists":true,"resolved":false,"outdated":true})
    );
}

#[test]
fn scoped_patch_is_byte_local_and_preserves_ids_and_pin_target() {
    let c = Case::new();
    let ids = c.block_ids();
    let pin = c.pin(&ids[0]);
    assert!(c.run(&["outline", &c.id]).contains(&ids[0]));
    assert_eq!(c.run(&["read", &c.id]), REPORT);
    assert_eq!(
        c.run(&["read", &c.id, "--block", &ids[0]]),
        "😀 Here is the quoted part.\n"
    );
    let msg = c.run(&["comment", "show", &pin, "--for-agent"]);
    for needle in [
        &ids[0],
        "quoted part",
        "What does this mean?",
        "Change only this block.",
    ] {
        assert!(msg.contains(needle), "{msg}");
    }
    assert!(c.run(&["comments", &c.id, "--open"]).contains(msg.trim()));
    assert_eq!(
        ok(c.patch(&ids[0], "😀 Clarified: the quoted part is a sample.\n")).trim(),
        c.id
    );
    let source = c.run(&["read", &c.id]);
    assert_eq!(
        source,
        REPORT.replace(
            "😀 Here is the quoted part.",
            "😀 Clarified: the quoted part is a sample."
        )
    );
    assert_eq!(c.block_ids(), ids);
    assert_eq!(c.view()["pins"][0]["location"]["block"], ids[0]);

    fail(
        c.patch(&ids[0], "One paragraph.\n\nA second paragraph."),
        "exactly one block",
    );
    fail(
        c.patch(&ids[0], "## A new finding\n\nOne paragraph."),
        "exactly one block",
    );
    fail(c.patch(&ids[0], "::unknown\n- no\n::"), "kind-unknown");
    assert_eq!(c.view()["version"], 2);
    assert_eq!(c.run(&["read", &c.id]), source);
}

#[test]
fn patch_leaves_a_draft_alone_until_its_author_publishes() {
    let c = Case::new();
    let blocks = c.block_ids();
    let source = c.source.to_str().unwrap();
    let first = "😀 The quoted part now has context.";
    ok(c.patch(&blocks[0], first));
    let latest = c.run(&["read", &c.id]);
    assert_eq!(fs::read_to_string(source).unwrap(), REPORT);
    assert!(latest.contains(first));
    assert_eq!(c.run(&["publish", source]).trim(), c.id);
    assert_eq!(fs::read_to_string(source).unwrap(), latest);
    assert_eq!(c.view()["version"], 2);

    let edited = latest.replace("An independent paragraph stays put.", "Draft-only edit.");
    fs::write(source, &edited).unwrap();
    ok(c.patch(&blocks[0], "😀 Second patch in the store."));
    assert_eq!(fs::read_to_string(source).unwrap(), edited);
    assert_eq!(c.run(&["publish", source]).trim(), c.id);
    let merged = c.run(&["read", &c.id]);
    assert!(merged.contains("Second patch in the store.") && merged.contains("Draft-only edit."));
    assert_eq!(fs::read_to_string(source).unwrap(), merged);
}

#[cfg(unix)]
fn stale_recovery_leaves_existing_files_untouched(id: Option<&str>) {
    fn snapshot(dir: &std::path::Path, files: &mut Vec<(PathBuf, Vec<u8>)>) {
        for entry in fs::read_dir(dir).unwrap() {
            let entry = entry.unwrap();
            if entry.file_type().unwrap().is_dir() {
                snapshot(&entry.path(), files);
            } else {
                let contents = fs::read(entry.path()).unwrap();
                if !matches!(
                    entry.file_name().to_str(),
                    Some("meta.json" | "index.tsv" | ".lock")
                ) {
                    files.push((entry.path(), contents));
                }
            }
        }
    }
    let c = Case::with_id(id);
    ok(c.patch(&c.block_ids()[0], "😀 The quote now has context."));
    let latest = c.run(&["read", "--", &c.id]);
    fs::write(
        &c.source,
        REPORT.replace(
            "An independent paragraph stays put.",
            "Unpublished draft edit.",
        ),
    )
    .unwrap();
    let submitted = c.source.with_file_name("untracked.ade.md");
    fs::write(
        &submitted,
        "# Untracked\n> Untracked text.\nstatus: partial\nask: none\nrisk: none\ngaps: none\n",
    )
    .unwrap();
    let mut files = vec![];
    snapshot(c._tmp.path(), &mut files);
    let stale = c
        .cmd(&["publish", &format!("--id={}", c.id)])
        .arg(&submitted)
        .output()
        .unwrap();
    assert_eq!(stale.status.code(), Some(1));
    let diagnostic = String::from_utf8(stale.stderr).unwrap();
    let (_, fix) = diagnostic
        .lines()
        .find(|line| line.contains("error: stale-draft:"))
        .and_then(|line| line.split_once(" | fix: "))
        .expect("stale-draft recovery command");
    let run_fix = |ade: &str| {
        let output = Command::new("/bin/sh")
            .env("ADE_TEST_BIN", env!("CARGO_BIN_EXE_ade"))
            .env("TMPDIR", c._tmp.path())
            .args(["-c", &format!("{ade}\n{fix}")])
            .output()
            .unwrap();
        for (path, before) in &files {
            assert_eq!(
                fs::read(path).unwrap(),
                *before,
                "fix changed {}",
                path.display()
            );
        }
        output
    };
    let recover = || {
        let path = PathBuf::from(ok(run_fix("ade() { \"$ADE_TEST_BIN\" \"$@\"; }")).trim());
        assert_eq!(fs::read_to_string(&path).unwrap(), latest);
        path
    };
    let first = recover();
    assert_ne!(first, recover(), "each recovery needs a fresh destination");
    assert!(!run_fix("ade() { return 2; }").status.success());
    assert_eq!(fs::read_to_string(first).unwrap(), latest);
    assert_eq!(c.view()["version"], 2);
}

#[cfg(unix)]
#[test]
fn recovery_for_an_untracked_draft_preserves_the_submitted_file() {
    stale_recovery_leaves_existing_files_untouched(None);
}

#[cfg(unix)]
#[test]
fn recovery_for_a_leading_dash_id_preserves_the_submitted_file() {
    stale_recovery_leaves_existing_files_untouched(Some("-s18"));
}

#[test]
fn compare_row_uses_view_order_then_follows_a_unique_quote_inside_its_block() {
    let c = Case::new();
    let compare = "::compare pick=Second\n| Choice | Time |\n|---|---|\n| First | 1ms |\n| Second | 2ms |\n::";
    c.publish(&REPORT.replace("::stats\nMeasured | 42ms\n::", compare));
    let b = c.block_ids().pop().unwrap();
    let add = c.run(&[
        "comment",
        "add",
        &c.id,
        "--block",
        &b,
        "--row",
        "0",
        "--version",
        "2",
        "--prompt",
        "예시",
    ]);
    assert!(
        c.run(&["comment", "show", add.trim(), "--for-agent"])
            .contains("At: \"Second | 2ms\"")
    );
    assert_eq!(
        c.view()["pins"][0]["anchor"],
        json!({"block":b,"row":0,"quote":"Second | 2ms"})
    );
    ok(c.patch(&b, &compare.replace("pick=Second", "pick=First")));
    assert_eq!(
        c.view()["pins"][0]["location"],
        json!({"block":b,"row":1,"quote":"Second | 2ms"})
    );
    assert_eq!(c.open_pins(), 1);
    ok(c.patch(&b, &compare.replace("| 2ms |", "| 3ms |")));
    assert_eq!(c.view()["pins"][0]["outdated"], true);
    assert_eq!(c.open_pins(), 1);
}

#[test]
fn stale_row_selection_cannot_silently_attach_to_another_row() {
    let c = Case::new();
    let compare = "::compare pick=B\n| Choice | Time |\n|---|---|\n| A | 1ms |\n| B | 2ms |\n::";
    c.publish(&REPORT.replace("::stats\nMeasured | 42ms\n::", compare));
    let block = c.block_ids().pop().unwrap();
    let observed = c.view();
    assert_eq!(
        observed["sections"][1]["blocks"][0]["rows"][0]["name"]["t"],
        "B"
    );
    ok(c.patch(&block, &compare.replace("pick=B", "pick=A")));
    let current = c.view();
    assert_eq!(
        current["sections"][1]["blocks"][0]["rows"][0]["name"]["t"],
        "A"
    );
    fail(
        c.cmd(&[
            "comment",
            "add",
            &c.id,
            "--block",
            &block,
            "--row",
            "0",
            "--version",
            &observed["version"].to_string(),
            "--prompt",
            "예시",
        ])
        .output()
        .unwrap(),
        "stale pin: observed version 2, current version 3",
    );
    fail(
        c.cmd(&[
            "comment", "add", &c.id, "--block", &block, "--row", "0", "--prompt", "예시",
        ])
        .output()
        .unwrap(),
        "--version",
    );
    assert_eq!(c.open_pins(), 0);
    c.run(&[
        "comment",
        "add",
        &c.id,
        "--block",
        &block,
        "--row",
        "1",
        "--version",
        &current["version"].to_string(),
        "--prompt",
        "예시",
    ]);
    assert_eq!(
        c.view()["pins"][0]["anchor"],
        json!({"block":block,"row":1,"quote":"B | 2ms"})
    );
}

#[test]
fn quoted_pin_uses_view_markdown_offsets_for_selection_and_reattachment() {
    let c = Case::new();
    let raw = REPORT.replace("😀 Here is the quoted part.", "📌 90ms -> !30ms today.");
    c.publish(&raw);
    let block = c.block_ids().remove(0);
    assert_eq!(
        c.view()["sections"][0]["blocks"][0]["md"],
        "📌 90ms → 30ms today."
    );
    let add = |start, end| {
        c.cmd(&[
            "comment",
            "add",
            &c.id,
            "--block",
            &block,
            "--quote",
            "30ms",
            "--start",
            start,
            "--end",
            end,
            "--body",
            "What made this faster?",
        ])
        .output()
        .unwrap()
    };
    let pin = ok(add("10", "14"));
    fail(add("12", "16"), "quote does not match");
    let view = c.view();
    assert_eq!(view["pins"][0]["id"], pin.trim());
    assert_eq!(
        view["pins"][0]["location"],
        json!({"block":block,"quote":"30ms","range":{"start":10,"end":14}})
    );
    ok(c.patch(&block, "📌 New: 90ms -> !30ms today."));
    let current = c.block_ids().remove(0);
    assert_eq!(current, block);
    let view = c.view();
    assert_eq!(
        view["sections"][0]["blocks"][0]["md"],
        "📌 New: 90ms → 30ms today."
    );
    assert_eq!(
        view["pins"][0]["location"],
        json!({"block":current,"quote":"30ms","range":{"start":15,"end":19}})
    );
    assert_eq!(c.open_pins(), 1);
}

#[test]
fn agent_delivery_addresses_one_block_and_identifies_an_alternate_assignment() {
    let c = Case::new();
    let b = c.block_ids().remove(0);
    let id = c.run(&[
        "comment",
        "add",
        &c.id,
        "--block",
        &b,
        "--prompt",
        "더 깊게",
    ]);
    let show = c.run(&[
        "comment",
        "show",
        id.trim(),
        "--for-agent",
        "--alternate-recipient",
    ]);
    assert!(show.starts_with("Author: Original agent (ended)\n[Artifact pin]"));
    assert!(show.contains("\nSource:\n😀 Here is the quoted part.\nEnd of source.\n"));
    assert!(!show.contains(" read --block"));
    assert!(show.contains(&format!(
        " patch --block '{b}' --version '1' --reply-to '{}' --reply '<what changed>' -- '{}' '-'",
        id.trim(),
        c.id
    )));
    assert!(show.contains("Change only this block."));
    assert!(!show.contains("An independent paragraph stays put."));
    assert!(
        !c.run(&["comment", "show", id.trim(), "--for-agent"])
            .contains("(ended)")
    );
}

// The delivered command alone finishes a pin: one block changed, one reply saved.
#[test]
fn the_delivered_pin_command_patches_and_replies_in_one_run() {
    let c = Case::new();
    let block = c.block_ids().remove(0);
    let pin = c.pin(&block);
    let show = c.run(&["comment", "show", pin.trim(), "--for-agent"]);
    let command = show
        .lines()
        .find_map(|l| l.strip_prefix("Patch: "))
        .unwrap()
        .replace("<what changed>", "문장을 줄였다");
    let run = |text: &str| {
        Command::new("/bin/sh")
            .env("ADE_TEST_BIN", env!("CARGO_BIN_EXE_ade"))
            .env_remove("HC_TERMINAL_ID")
            .args([
                "-c",
                &format!(
                    "ade() {{ \"$ADE_TEST_BIN\" \"$@\"; }}\nprintf '%s\\n' \"$TEXT\" | {command}"
                ),
            ])
            .env("TEXT", text)
            .output()
            .unwrap()
    };
    // A refused patch leaves no reply behind.
    fail(run("## A heading is not this block"), "");
    assert_eq!(c.view()["pins"][0]["replies"], json!([]));
    ok(run("Here is the shorter quoted part."));
    let view = c.view();
    assert_eq!(view["version"], 2);
    assert_eq!(view["pins"][0]["replies"][0]["body"], "문장을 줄였다");
    assert_eq!(view["pins"][0]["resolved"], false);

    // A reply that cannot be saved stops the patch before it is published.
    let version = view["version"].to_string();
    let other = format!("{}.{}", c.id, "0".repeat(32));
    for (thread, reply) in [(other.as_str(), "x"), (pin.trim(), " ")] {
        let mut cmd = c.cmd(&["patch", &c.id, "--block", &block, "--version", &version]);
        cmd.args(["--reply-to", thread, "--reply", reply])
            .arg(&c.source);
        fail(cmd.output().unwrap(), "");
        assert_eq!(c.view()["version"], 2);
    }
}

// Opening the pipe proves the command is already waiting for the new text.
#[cfg(unix)]
#[test]
fn a_pin_deleted_while_the_patch_is_written_stops_the_patch() {
    let c = Case::new();
    let block = c.block_ids().remove(0);
    let pin = c.pin(&block);
    let pipe = c.source.with_file_name("new-text");
    assert!(
        Command::new("mkfifo")
            .arg(&pipe)
            .status()
            .unwrap()
            .success()
    );
    let patch = c
        .cmd(&["patch", &c.id, "--block", &block, "--version", "1"])
        .args(["--reply-to", pin.trim(), "--reply", "고쳤다"])
        .arg(&pipe)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut text = fs::OpenOptions::new().write(true).open(&pipe).unwrap();
    c.run(&["comment", "delete", pin.trim()]);
    std::io::Write::write_all(&mut text, b"Text nobody wants any more.\n").unwrap();
    drop(text);
    fail(patch.wait_with_output().unwrap(), "unknown comment thread");
    assert_eq!(c.view()["version"], 1);
}

#[test]
fn a_pin_on_a_large_block_is_read_by_command() {
    let c = Case::new();
    let long = "가나다라 ".repeat(200);
    c.publish(&REPORT.replace("An independent paragraph stays put.", long.trim()));
    let block = c.block_ids().remove(1);
    let pin = ok(c
        .cmd(&["comment", "add", &c.id, "--block", &block, "--version", "2"])
        .args(["--body", "줄여 주세요."])
        .output()
        .unwrap());
    let show = c.run(&["comment", "show", pin.trim(), "--for-agent"]);
    assert!(show.contains("Block starts: \"가나다라"));
    assert!(show.contains(&format!(" read --block '{block}' -- ")));
    assert!(!show.contains("Source:") && show.len() < 1500, "{show}");
}

#[test]
fn unseen_is_local_and_tracks_the_published_revision() {
    let c = Case::new();
    assert_eq!(c.run(&["count", "--unseen"]).trim(), "1");
    c.run(&["seen", &c.id, "--version", "1"]);
    assert_eq!(c.run(&["count", "--unseen"]).trim(), "0");
    c.pin(&c.block_ids()[0]);
    assert_eq!(c.run(&["count", "--unseen"]).trim(), "0");
    c.publish(&REPORT.replace("stays put", "has a new result"));
    assert_eq!(c.run(&["count", "--unseen"]).trim(), "1");
}
