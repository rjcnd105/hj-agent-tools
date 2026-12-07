use serde_json::Value;
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
};

const HEADER: &str = "# Merge review fixture\n> Two authors can edit one report.\nstatus: partial\nask: none\nrisk: none\ngaps: none\n\n";
const H1: &str = "## The first finding\n";
const H2: &str = "## The second finding\n";
const A: &str = "A original with the quoted phrase.";
const B: &str = "B original.";
const C: &str = "C original.";
const FIX: &str = "A reviewed with the quoted phrase.";

fn initial() -> String {
    format!("{HEADER}{H1}{A}\n\n{B}\n\n{H2}{C}\n")
}
fn stdout(out: &Output) -> &str {
    std::str::from_utf8(&out.stdout).unwrap()
}
fn stderr(out: &Output) -> &str {
    std::str::from_utf8(&out.stderr).unwrap()
}
fn good(out: &Output) -> &str {
    assert!(out.status.success(), "{}", stderr(out));
    stdout(out).trim()
}
fn path(p: &Path) -> &str {
    p.to_str().unwrap()
}

struct Case {
    temp: tempfile::TempDir,
    draft: PathBuf,
    store: PathBuf,
    id: String,
}
impl Case {
    fn new() -> Self {
        Self::with(&initial())
    }
    fn with(src: &str) -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(temp.path()).unwrap();
        let mut c = Self {
            temp,
            draft: root.join("author's draft.ade.md"),
            store: root.join("test store"),
            id: String::new(),
        };
        fs::write(&c.draft, src).unwrap();
        c.id = good(&c.publish()).into();
        c
    }
    fn command(&self, args: &[&str]) -> Command {
        let exe = std::env::var_os("ADE_DRAFT_TEST_BIN")
            .unwrap_or_else(|| env!("CARGO_BIN_EXE_ade").into());
        let mut cmd = Command::new(exe);
        cmd.env_remove("HC_TERMINAL_ID")
            .env("PATH", "")
            .arg("--store")
            .arg(&self.store)
            .args(args);
        cmd
    }
    fn run(&self, args: &[&str]) -> Output {
        self.command(args).output().unwrap()
    }
    fn dir(&self) -> PathBuf {
        self.store.join("a").join(&self.id)
    }
    fn json(&self, p: &str) -> Value {
        serde_json::from_slice(&fs::read(self.dir().join(p)).unwrap()).unwrap()
    }
    fn view(&self) -> Value {
        serde_json::from_str(good(&self.run(&["view", &self.id, "--json"]))).unwrap()
    }
    fn latest(&self) -> String {
        let out = self.run(&["read", &self.id]);
        good(&out);
        stdout(&out).into()
    }
    fn base(&self, p: &Path) -> Value {
        self.json("meta.json")["drafts"][path(p)].clone()
    }
    fn version(&self) -> u64 {
        self.json("meta.json")["version"].as_u64().unwrap()
    }
    fn text(&self) -> String {
        fs::read_to_string(&self.draft).unwrap()
    }
    fn edit(&self, src: &str) {
        fs::write(&self.draft, src).unwrap();
    }
    fn publish(&self) -> Output {
        self.run(&["publish", path(&self.draft)])
    }
    fn assert_merged(&self, expected: &str, version: u64) -> Output {
        let out = self.publish();
        assert_eq!(good(&out), self.id);
        assert_eq!(self.latest(), expected);
        assert_eq!(self.text(), expected);
        assert_eq!(self.version(), version);
        assert_eq!(self.base(&self.draft), version);
        assert!(
            stderr(&out).contains("warn: draft-merged:"),
            "{}",
            stderr(&out)
        );
        out
    }
    fn patch(&self, block: &str, replacement: &str) -> Output {
        let mut cmd = self.command(&[
            "patch",
            &self.id,
            "--block",
            block,
            "--version",
            &self.version().to_string(),
            "-",
        ]);
        let mut child = cmd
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
        child.wait_with_output().unwrap()
    }
    fn block(&self, version: u64, n: usize) -> String {
        self.json(&format!("v/{version}/blocks.json"))["blocks"][n]["id"]
            .as_str()
            .unwrap()
            .into()
    }
    fn patch_a(&self) -> String {
        let id = self.block(1, 0);
        good(&self.patch(&id, FIX));
        id
    }
    // Advisor's P2 workflow (exact latest copy, then an unchanged --id publish).
    // Using this registration independently of C1 lets the same tests run on old binaries.
    fn p2(&self) -> PathBuf {
        let p = self.temp.path().join("peer");
        fs::create_dir_all(&p).unwrap();
        let p = fs::canonicalize(p).unwrap().join("peer.ade.md");
        fs::write(&p, self.latest()).unwrap();
        let out = self.run(&["publish", path(&p), "--id", &self.id]);
        assert_eq!(good(&out), self.id);
        assert!(stderr(&out).contains("unchanged"));
        p
    }
    fn publish_peer(&self, p: &Path, text: &str) {
        fs::write(p, text).unwrap();
        assert_eq!(
            good(&self.run(&["publish", path(p), "--id", &self.id])),
            self.id
        );
    }
    fn no_write(&self, p: &Path, id: Option<&str>, needles: &[&str]) -> Output {
        let before = (
            fs::read(p).unwrap(),
            fs::read(self.dir().join("meta.json")).unwrap(),
            fs::read(self.store.join("index.tsv")).unwrap(),
            files(&self.dir()),
            self.latest(),
        );
        let out = match id {
            Some(id) => self.run(&["publish", path(p), "--id", id]),
            None => self.run(&["publish", path(p)]),
        };
        assert_eq!(
            out.status.code(),
            Some(1),
            "stdout={} stderr={}",
            stdout(&out),
            stderr(&out)
        );
        assert!(stdout(&out).is_empty());
        for needle in needles {
            assert!(
                stderr(&out).contains(needle),
                "missing {needle} in {}",
                stderr(&out)
            );
        }
        assert_eq!(
            (
                fs::read(p).unwrap(),
                fs::read(self.dir().join("meta.json")).unwrap(),
                fs::read(self.store.join("index.tsv")).unwrap(),
                files(&self.dir()),
                self.latest()
            ),
            before
        );
        out
    }
}
fn files(root: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    fn walk(p: &Path, vec: &mut Vec<(PathBuf, Vec<u8>)>) {
        for e in fs::read_dir(p).unwrap().map(Result::unwrap) {
            if e.file_type().unwrap().is_dir() {
                walk(&e.path(), vec);
            } else {
                vec.push((e.path(), fs::read(e.path()).unwrap()));
            }
        }
    }
    let mut v = vec![];
    walk(root, &mut v);
    v.sort_unstable();
    v
}

#[test]
fn d01_adjacent_draft_b_and_patch_a_both_survive() {
    let c = Case::new();
    c.edit(&initial().replace(B, "B unpublished."));
    c.patch_a();
    let expected = initial().replace(A, FIX).replace(B, "B unpublished.");
    assert!(stderr(&c.assert_merged(&expected, 3)).contains("merged 1 unit"));
}
#[test]
fn d02_untouched_draft_catches_up_without_a_version() {
    let c = Case::new();
    c.patch_a();
    assert_eq!(c.text(), initial());
    assert!(stderr(&c.assert_merged(&initial().replace(A, FIX), 2)).contains("unchanged"));
    assert!(!c.dir().join("v/3").exists());
}
#[test]
fn d03_different_edits_to_the_same_block_conflict() {
    let c = Case::new();
    c.edit(&initial().replace(A, "A written locally."));
    let a = c.patch_a();
    c.no_write(&c.draft, None, &["error: stale-draft", &a, "base v1", "v2"]);
}
#[test]
fn d04_identical_edits_advance_the_base_without_a_conflict() {
    let c = Case::new();
    c.edit(&initial().replace(A, FIX));
    c.patch_a();
    let out = c.publish();
    assert_eq!(good(&out), c.id);
    assert!(stderr(&out).contains("unchanged"));
    assert_eq!(c.base(&c.draft), 2);
    assert_eq!(c.latest(), c.text());
    assert_eq!(c.version(), 2);
}
#[test]
fn d05_use_latest_block_then_publish_and_reapply_local_edit() {
    let c = Case::new();
    c.edit(&initial().replace(A, "A written locally."));
    let a = c.patch_a();
    c.no_write(&c.draft, None, &["error: stale-draft", &a]);
    c.edit(&initial().replace(A, FIX).replace(B, "B edited too."));
    c.assert_merged(&initial().replace(A, FIX).replace(B, "B edited too."), 3);
    c.edit(&c.text().replace(FIX, "A written locally."));
    assert_eq!(good(&c.publish()), c.id);
    assert!(c.latest().contains("A written locally."));
    assert_eq!(c.base(&c.draft), 4);
}
#[test]
fn d06_insert_before_patched_unit_is_not_an_overlap() {
    let c = Case::new();
    c.edit(&initial().replace(A, &format!("Inserted block.\n\n{A}")));
    c.patch_a();
    c.assert_merged(
        &initial().replace(A, &format!("Inserted block.\n\n{FIX}")),
        3,
    );
}
#[test]
fn d07_delete_c_with_independent_patch() {
    let c = Case::new();
    let local = initial().replace(&format!("{C}\n"), "");
    c.edit(&local);
    c.patch_a();
    c.assert_merged(&local.replace(A, FIX), 3);
}
#[test]
fn d08_delete_patched_a_conflicts() {
    let c = Case::new();
    c.edit(&initial().replace(&format!("{A}\n\n"), ""));
    let a = c.patch_a();
    c.no_write(&c.draft, None, &["error: stale-draft", &a]);
}
#[test]
fn d09_peer_image_survives_while_local_a_changes() {
    let c = Case::new();
    let p = c.p2();
    fs::write(
        p.with_file_name("sample.svg"),
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"10\" height=\"20\"/>",
    )
    .unwrap();
    let latest = format!("{}\n![Image from the peer](sample.svg)\n", initial());
    c.publish_peer(&p, &latest);
    let before = c.json("meta.json")["media"].clone();
    let local_a = "A with a local correction.";
    c.edit(&initial().replace(A, local_a));
    // The unchanged C unit uses the draft's original LF, not the peer's extra blank line.
    let expected = latest.replace(A, local_a).replace("\n\n![", "\n![");
    c.assert_merged(&expected, 3);
    assert_eq!(c.json("meta.json")["media"], before);
    assert_eq!(before["items"].as_object().unwrap().len(), 1);
    let cache = c.temp.path().join("cache");
    let out = c.run(&["view", &c.id, "--cache", path(&cache), "--json"]);
    let view: Value = serde_json::from_str(good(&out)).unwrap();
    let img = &view["sections"][1]["blocks"][1];
    assert!(cache.join(img["src"].as_str().unwrap()).is_file());
}
#[test]
fn r2_interior_insertion_stays_before_a_renamed_heading() {
    const APPROVED: &str = "## Approved changes\n";
    const REJECTED: &str = "## Rejected changes\n";
    const RENAMED: &str = "## Do not ship\n";
    const SHIP: &str = "Ship feature X.";
    let original = format!("{HEADER}{APPROVED}{A}\n\n{REJECTED}{B}\n");
    let inserted = original.replace(REJECTED, &format!("{SHIP}\n\n{REJECTED}"));
    let revised = original
        .replace(A, "A clarified.")
        .replace(REJECTED, RENAMED);
    let expected = revised.replace(RENAMED, &format!("{SHIP}\n\n{RENAMED}"));
    for peer_inserts in [true, false] {
        let c = Case::with(&original);
        let p = c.p2();
        let (peer, local) = if peer_inserts {
            (&inserted, &revised)
        } else {
            (&revised, &inserted)
        };
        c.publish_peer(&p, peer);
        c.edit(local);
        c.assert_merged(&expected, 3);
        let view = c.view();
        assert_eq!(view["sections"][0]["title"]["t"], "Approved changes");
        assert_eq!(view["sections"][0]["blocks"][1]["md"], SHIP);
        assert_eq!(view["sections"][1]["title"]["t"], "Do not ship");
        assert_eq!(view["sections"][1]["blocks"].as_array().unwrap().len(), 1);
    }
    let c = Case::with(&original);
    let p = c.p2();
    c.publish_peer(&p, &inserted);
    c.edit(&original.replace(
        &format!("{A}\n\n{REJECTED}"),
        "A new block with no compatible heading.\n\n",
    ));
    c.no_write(&c.draft, None, &["error: stale-draft"]);
}

fn r3_section_tail_conflicts(peer_changes_structure: bool, swap: bool) {
    const APPROVED: &str = "## Approved changes\nShip feature A.\n\n";
    const REJECTED: &str = "## Rejected changes\nReject feature B.\n\n";
    const DEFERRED: &str = "## Deferred changes\nPostpone feature C.\n";
    const INSERTION: &str = "Never ship feature X.\n\n";
    let (source, structural, edited) = if swap {
        (
            format!("{HEADER}{APPROVED}{REJECTED}"),
            format!("{HEADER}{REJECTED}{APPROVED}"),
            format!("{HEADER}{APPROVED}{REJECTED}{INSERTION}"),
        )
    } else {
        (
            format!("{HEADER}{APPROVED}{REJECTED}{DEFERRED}"),
            format!("{HEADER}{APPROVED}{DEFERRED}"),
            format!("{HEADER}{APPROVED}{REJECTED}{INSERTION}{DEFERRED}"),
        )
    };
    let c = Case::with(&source);
    let peer = c.draft.with_file_name("peer.ade.md");
    good(&c.run(&["read", &c.id, "--to", path(&peer)]));
    let (first, second) = if peer_changes_structure {
        (&structural, &edited)
    } else {
        (&edited, &structural)
    };
    c.publish_peer(&peer, first);
    c.edit(second);
    if !peer_changes_structure {
        let view = c.view();
        assert_eq!(view["sections"][1]["title"]["t"], "Rejected changes");
        assert_eq!(view["sections"][1]["blocks"][1]["md"], INSERTION.trim());
    }
    c.no_write(&c.draft, None, &["error: stale-draft", "Rejected changes"]);
    assert_eq!(c.latest(), *first);
    assert_eq!(fs::read_to_string(&peer).unwrap(), *first);
}

#[test]
fn r3_tail_insertion_cannot_escape_a_deleted_section() {
    r3_section_tail_conflicts(true, false);
}
#[test]
fn r3_section_deletion_cannot_take_the_peers_tail_insertion() {
    r3_section_tail_conflicts(false, false);
}
#[test]
fn r3_tail_insertion_cannot_escape_a_swapped_section() {
    r3_section_tail_conflicts(true, true);
}
#[test]
fn r3_section_swap_cannot_take_the_peers_tail_insertion() {
    r3_section_tail_conflicts(false, true);
}

#[test]
fn r3_same_structure_merges_distinct_content_edits() {
    let c = Case::new();
    let p = c.p2();
    let inserted = format!("{}\nA new unit both sides kept.\n", initial());
    c.publish_peer(&p, &inserted.replace(B, "B edited by the peer."));
    c.edit(&inserted.replace(A, "A edited in the draft."));
    c.assert_merged(
        &inserted
            .replace(A, "A edited in the draft.")
            .replace(B, "B edited by the peer."),
        3,
    );
}

#[test]
fn r3_peer_patch_follows_a_known_unit_moved_to_another_section() {
    let c = Case::new();
    c.patch_a();
    let moved = format!("{HEADER}{H1}{B}\n\n{H2}{C}\n\n{A}\n");
    c.edit(&moved);
    c.assert_merged(&format!("{HEADER}{H1}{B}\n\n{H2}{C}\n\n{FIX}\n\n"), 3);
    assert_eq!(c.view()["sections"][1]["blocks"][1]["md"], FIX);
}

#[test]
fn r2_new_draft_retains_image_when_file_is_missing() {
    detached_image_case(false);
}

#[test]
fn r2_new_draft_retains_image_despite_same_name_file_and_can_replace_it() {
    detached_image_case(true);
}

fn detached_image_case(same_name: bool) {
    let c = Case::new();
    let image = |width| {
        format!("<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{width}\" height=\"20\"/>")
    };
    fs::write(c.draft.with_file_name("chart.svg"), image(10)).unwrap();
    let report = format!("{}\n![Chart](chart.svg)\n", initial());
    c.edit(&report);
    good(&c.publish());
    let cache = c.temp.path().join("image cache");
    let image_block = || {
        let v = c.run(&["view", &c.id, "--cache", path(&cache), "--json"]);
        serde_json::from_str::<Value>(good(&v)).unwrap()["sections"][1]["blocks"][1].clone()
    };
    let previous = image_block();
    assert_eq!(previous["w"], 10);
    let dir = c.temp.path().join("review");
    fs::create_dir(&dir).unwrap();
    let p = dir.join("report.ade.md");
    good(&c.run(&["read", &c.id, "--to", path(&p)]));
    if same_name {
        fs::write(dir.join("chart.svg"), image(99)).unwrap();
    }
    for text in ["A clarified here.", "A clarified again."] {
        fs::write(&p, report.replace(A, text)).unwrap();
        let out = c.run(&["publish", path(&p)]);
        assert_eq!(good(&out), c.id);
        assert!(!stderr(&out).contains("warn: image:"));
        let published = image_block();
        assert_eq!(published["src"], previous["src"]);
        assert!(cache.join(published["src"].as_str().unwrap()).is_file());
    }

    // A detached directory cannot replace the inherited image just by having
    // the same filename. An explicit reference change uses the new asset.
    fs::write(dir.join("replacement.svg"), image(30)).unwrap();
    let revised = report.replace("chart.svg", "replacement.svg");
    // A peer update forces a merge. The image keeps its block ID even though
    // the changed reference must load a different asset from this directory.
    good(&c.patch(&c.block(c.version(), 1), "B reviewed by the peer."));
    fs::write(&p, revised.replace(A, "A and chart revised.")).unwrap();
    let out = c.run(&["publish", path(&p)]);
    good(&out);
    assert!(stderr(&out).contains("warn: draft-merged:"));
    let replacement = image_block();
    assert_eq!(replacement["w"], 30);
    assert_ne!(replacement["src"], previous["src"]);
    assert_eq!(replacement["id"], previous["id"]);
    let revised = revised.replace(B, "B reviewed by the peer.");
    // Subsequent edits beside the referenced asset can update its bytes.
    fs::write(dir.join("replacement.svg"), image(40)).unwrap();
    fs::write(&p, revised.replace(A, "A and chart revised again.")).unwrap();
    good(&c.run(&["publish", path(&p)]));
    assert_eq!(image_block()["w"], 40);
    fs::write(&p, report.replace("chart.svg", "absent.svg")).unwrap();
    let out = c.run(&["publish", path(&p)]);
    good(&out);
    assert!(stderr(&out).contains("warn: image:"));
    assert!(image_block()["src"].is_null());
}

#[test]
fn r2_identical_base_blocks_keep_patch_and_removal_distinct() {
    let source = format!("{HEADER}{H1}Task.\n\nTask.\n");
    let c = Case::with(&source);
    let first = c.block(1, 0);
    let second = c.block(1, 1);
    assert_ne!(first, second);
    good(&c.patch(&first, "Edited task."));
    assert_eq!(c.block(2, 0), first);
    assert_eq!(c.block(2, 1), second);
    c.edit(&format!("{HEADER}{H1}Task.\n"));
    c.no_write(
        &c.draft,
        None,
        &[
            "error: stale-draft",
            "ambiguous",
            H1.trim().trim_start_matches("## "),
        ],
    );
}

#[test]
fn d10_different_insertions_in_one_gap_conflict() {
    let c = Case::new();
    let p = c.p2();
    c.publish_peer(&p, &initial().replace(B, &format!("Peer block.\n\n{B}")));
    c.edit(&initial().replace(B, &format!("Local block.\n\n{B}")));
    c.no_write(
        &c.draft,
        Some(&c.id),
        &["error: stale-draft", &c.block(2, 1)],
    );
}
#[test]
fn d11_peer_deleted_c_survives_or_conflicts_with_local_c_edit() {
    for edit_c in [false, true] {
        let c = Case::new();
        let p = c.p2();
        let deleted = initial().replace(&format!("{C}\n"), "");
        c.publish_peer(&p, &deleted);
        if edit_c {
            c.edit(&initial().replace(C, "C edited here."));
            c.no_write(&c.draft, Some(&c.id), &["deleted block", "C edited here."]);
        } else {
            c.edit(&initial().replace(A, "A edited here."));
            c.assert_merged(&deleted.replace(A, "A edited here."), 3);
        }
    }
}
#[test]
fn d12_local_reorder_preserves_patch_c_and_does_not_restore_old_a() {
    let reordered = initial().replace(&format!("{A}\n\n{B}"), &format!("{B}\n\n{A}"));
    for a in [false, true] {
        let c = Case::new();
        c.edit(&reordered);
        if a {
            c.patch_a();
            c.assert_merged(&reordered.replace(A, FIX), 3);
        } else {
            good(&c.patch(&c.block(1, 2), "C reviewed."));
            c.assert_merged(&reordered.replace(C, "C reviewed."), 3);
        }
    }
}
#[test]
fn d13_peer_reorder_and_local_c_edit_survive() {
    let c = Case::new();
    let p = c.p2();
    let reordered = initial().replace(&format!("{A}\n\n{B}"), &format!("{B}\n\n{A}"));
    c.publish_peer(&p, &reordered);
    c.edit(&initial().replace(C, "C edited here."));
    c.assert_merged(&reordered.replace(C, "C edited here."), 3);
}
#[test]
fn d14_header_is_a_unit_independent_of_a_block_patch() {
    let c = Case::new();
    let local = initial().replace(
        "status: partial\nask: none",
        "status: needs-decision\nask: Inspect the change · 1 min",
    );
    c.edit(&local);
    c.patch_a();
    c.assert_merged(&local.replace(A, FIX), 3);
}
#[test]
fn d15_header_conflict_and_identical_header_change() {
    for same in [false, true] {
        let c = Case::new();
        let p = c.p2();
        let peer = initial().replace("status: partial", "status: info");
        c.publish_peer(&p, &peer);
        let local = if same {
            peer.replace(C, "C local.")
        } else {
            initial().replace("ask: none", "ask: Review once")
        };
        c.edit(&local);
        if same {
            c.assert_merged(&local, 3);
        } else {
            c.no_write(&c.draft, Some(&c.id), &["header changed", "outline"]);
        }
    }
}
#[test]
fn d16_heading_rename_and_patch_merge_but_two_renames_conflict() {
    let c = Case::new();
    let renamed = initial().replace(H1, "## A new heading on the left\n");
    c.edit(&renamed);
    c.patch_a();
    c.assert_merged(&renamed.replace(A, FIX), 3);
    let c = Case::new();
    let p = c.p2();
    c.publish_peer(
        &p,
        &initial().replace(H1, "## A new heading on the right\n"),
    );
    c.edit(&renamed);
    c.no_write(
        &c.draft,
        Some(&c.id),
        &["heading \"A new heading on the right\""],
    );
}
#[test]
fn d17_moved_drafts_only_infer_base_from_exact_published_text() {
    for (modify, explicit) in [(false, true), (true, true), (true, false)] {
        let c = Case::new();
        c.patch_a();
        if modify {
            c.edit(&initial().replace(B, "B edited before moving."));
        }
        let moved = c.draft.with_file_name("moved.ade.md");
        fs::rename(&c.draft, &moved).unwrap();
        if explicit && modify {
            c.no_write(
                &moved,
                Some(&c.id),
                &[
                    "stale-draft",
                    "cannot identify a published base",
                    "read --to",
                ],
            );
        } else if explicit {
            let out = c.run(&["publish", path(&moved), "--id", &c.id]);
            assert_eq!(good(&out), c.id);
            assert_eq!(fs::read_to_string(&moved).unwrap(), c.latest());
            assert_eq!(c.base(&moved), 2);
        } else {
            assert_ne!(good(&c.run(&["publish", path(&moved)])), c.id);
        }
    }
}
#[test]
fn d18_explicit_id_checks_path_owner_and_base() {
    let c = Case::new();
    let p = c.p2();
    assert_eq!(c.base(&p), 1);
    let unknown = p.with_file_name("unrelated.ade.md");
    fs::write(&unknown, initial().replace(A, FIX)).unwrap();
    c.no_write(&unknown, Some(&c.id), &["stale-draft"]);
    c.no_write(&unknown, Some("missing"), &["unknown artifact"]);
    let other = good(&c.run(&["publish", path(&unknown)])).to_owned();
    c.no_write(
        &unknown,
        Some(&c.id),
        &["draft belongs to artifact", &other],
    );
}
#[test]
fn d19_publishing_store_copy_never_changes_it() {
    let c = Case::new();
    c.patch_a();
    let copy = c.dir().join("v/1/report.ade.md");
    let meta = fs::metadata(&copy).unwrap();
    let old = fs::read(&copy).unwrap();
    let store = files(&c.dir());
    let local = initial().replace(B, "B is still a local edit.");
    c.edit(&local);
    let out = c.run(&["publish", path(&copy)]);
    assert_eq!(good(&out), c.id);
    assert!(stderr(&out).contains("unchanged"));
    assert_eq!(fs::read(&copy).unwrap(), old);
    assert_eq!(
        fs::metadata(&copy).unwrap().modified().unwrap(),
        meta.modified().unwrap()
    );
    assert_eq!(files(&c.dir()), store);
    assert_eq!(c.text(), local);
}
#[cfg(unix)]
#[test]
fn d20_writeback_failure_keeps_store_commit_and_retries_without_an_extra_version() {
    use std::os::unix::fs::PermissionsExt;
    for local in [
        initial().replace(B, "B edited here."),
        initial().replace(A, &format!("An inserted block.\n\n{A}")),
    ] {
        let c = Case::new();
        c.edit(&local);
        c.patch_a();
        fs::set_permissions(&c.draft, fs::Permissions::from_mode(0o444)).unwrap();
        let out = c.publish();
        assert_eq!(good(&out), c.id);
        assert!(
            stderr(&out).contains("warn: draft-sync:"),
            "{}",
            stderr(&out)
        );
        assert_eq!(c.version(), 3);
        assert_eq!(c.latest(), local.replace(A, FIX));
        assert_eq!(c.text(), local);
        assert_eq!(c.base(&c.draft), 1);
        fs::set_permissions(&c.draft, fs::Permissions::from_mode(0o644)).unwrap();
        let retry = c.assert_merged(&local.replace(A, FIX), 3);
        assert!(stderr(&retry).contains("unchanged"));
    }
}
#[cfg(unix)]
#[test]
fn d21_open_handle_and_inode_survive_both_patch_and_publish() {
    use std::os::unix::fs::MetadataExt;
    let c = Case::new();
    let mut handle = fs::OpenOptions::new().append(true).open(&c.draft).unwrap();
    let before = handle.metadata().unwrap().ino();
    c.patch_a();
    assert_eq!(fs::metadata(&c.draft).unwrap().ino(), before);
    assert_eq!(handle.metadata().unwrap().nlink(), 1);
    c.assert_merged(&initial().replace(A, FIX), 2);
    assert_eq!(fs::metadata(&c.draft).unwrap().ino(), before);
    assert_eq!(handle.metadata().unwrap().nlink(), 1);
    writeln!(handle, "\nText written through the old handle.").unwrap();
    handle.sync_all().unwrap();
    drop(handle);
    assert!(c.text().contains("Text written through the old handle."));

    let c = Case::new();
    let sibling = c.draft.with_file_name("hardlinked.ade.md");
    fs::hard_link(&c.draft, &sibling).unwrap();
    c.patch_a();
    c.assert_merged(&initial().replace(A, FIX), 2);
    assert_eq!(
        fs::metadata(&sibling).unwrap().ino(),
        fs::metadata(&c.draft).unwrap().ino()
    );
    assert_eq!(fs::read_to_string(sibling).unwrap(), c.latest());
}
#[cfg(unix)]
#[test]
fn d22_changed_after_snapshot_skips_writeback() {
    use std::{
        os::unix::fs::PermissionsExt,
        time::{Duration, Instant},
    };
    let c = Case::new();
    let tool = c.temp.path().join("tool");
    fs::create_dir(&tool).unwrap();
    let renderer = tool.join("pelers");
    let opened = tool.join("opened");
    let resume = tool.join("resume");
    fs::write(&renderer, "#!/bin/sh\n: > \"$ADE_TEST_OPENED\"\nwhile [ ! -e \"$ADE_TEST_RESUME\" ]; do /bin/sleep .01; done\nexit 1\n").unwrap();
    fs::set_permissions(&renderer, fs::Permissions::from_mode(0o755)).unwrap();
    let local = initial().replace(B, "B local.");
    let with_figure =
        format!("{local}\n::figure lang=mermaid alt=\"Sample\"\ngraph LR; A-->B\n::\n");
    c.edit(&with_figure);
    c.patch_a();
    let mut child = c
        .command(&["publish", path(&c.draft)])
        .env("PATH", &tool)
        .env("ADE_TEST_OPENED", &opened)
        .env("ADE_TEST_RESUME", &resume)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while !opened.exists() {
        if child.try_wait().unwrap().is_some() || Instant::now() >= deadline {
            let _ = child.kill();
            let out = child.wait_with_output().unwrap();
            panic!("renderer was not reached: {}", stderr(&out));
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    let late = with_figure.replace("B local.", "B changed while publishing.");
    c.edit(&late);
    fs::write(resume, "").unwrap();
    let out = child.wait_with_output().unwrap();
    assert_eq!(good(&out), c.id);
    assert!(
        stderr(&out).contains("warn: draft-sync:"),
        "{}",
        stderr(&out)
    );
    assert_eq!(c.text(), late);
    assert_eq!(c.latest(), with_figure.replace(A, FIX));
    assert_eq!(c.base(&c.draft), 1);
}
#[test]
fn d23_disagreeing_structure_or_broken_boundaries_never_write() {
    let source = format!(
        "{}\n## A third finding\nD.\n\n## The fourth finding\nE.\n",
        initial()
    );
    let c = Case::with(&source);
    let p = c.p2();
    c.publish_peer(&p, &format!("{source}\n## A fifth peer finding\nF.\n"));
    c.edit(&source.replace(H2, &format!("## A fifth local finding\nExtra.\n\n{H2}")));
    c.no_write(
        &c.draft,
        Some(&c.id),
        &[
            "stale-draft",
            "different structure",
            "A fifth local finding",
            "A fifth peer finding",
        ],
    );

    let c = Case::new();
    let p = c.p2();
    c.publish_peer(&p, &format!("{}\n## A peer section\nD.\n", initial()));
    c.edit(
        initial()
            .replace(C, "C has no trailing newline.")
            .trim_end(),
    );
    c.no_write(
        &c.draft,
        Some(&c.id),
        &[
            "stale-draft",
            "changed the selected heading or block boundaries",
        ],
    );
}
#[test]
fn d24_crlf_and_lf_edits_keep_boundaries_and_pass_the_gate() {
    let crlf = initial().replace('\n', "\r\n");
    let c = Case::with(&crlf);
    c.edit(&crlf.replace(B, "B changed here."));
    c.patch_a();
    c.assert_merged(&crlf.replace(A, FIX).replace(B, "B changed here."), 3);
    good(&c.run(&["check", path(&c.draft)]));
}
#[test]
fn d25_a_pin_keeps_the_patched_block_across_draft_merge() {
    let c = Case::new();
    let block = c.block(1, 0);
    good(&c.run(&[
        "comment",
        "add",
        &c.id,
        "--block",
        &block,
        "--body",
        "Clarify A.",
    ]));
    c.edit(&initial().replace(B, "B edited locally."));
    c.patch_a();
    c.assert_merged(
        &initial().replace(A, FIX).replace(B, "B edited locally."),
        3,
    );
    assert_eq!(c.block(3, 1), c.block(2, 1));
    let pin = c.view()["pins"][0].clone();
    assert_eq!(pin["location"]["block"], block);
    assert_eq!(pin["outdated"], false);
}
#[test]
fn r4_moved_patched_block_keeps_its_pin_beside_an_identical_block() {
    let c = Case::with(&format!(
        "{HEADER}{H1}Anchor.\n\nNeeds review.\n\n{H2}Done.\n\n"
    ));
    let anchor = c.block(1, 0);
    let moved = c.block(1, 1);
    let sibling = c.block(1, 2);
    good(&c.run(&[
        "comment",
        "add",
        &c.id,
        "--block",
        &moved,
        "--body",
        "Please verify this item.",
    ]));
    good(&c.patch(&moved, "Done."));
    assert_eq!(c.block(2, 1), moved);
    assert_eq!(c.block(2, 2), sibling);
    assert_eq!(c.view()["pins"][0]["outdated"], false);

    c.edit(&format!(
        "{HEADER}{H1}Anchor.\n\n{H2}Done.\n\nNeeds review.\n\n"
    ));
    c.assert_merged(&format!("{HEADER}{H1}Anchor.\n\n{H2}Done.\n\nDone.\n\n"), 3);
    let view = c.view();
    let right = view["sections"][1]["blocks"].as_array().unwrap();
    assert_eq!(right.len(), 2);
    assert_eq!(right[0]["md"], "Done.");
    assert_eq!(right[1]["md"], "Done.");
    assert_eq!(
        [c.block(3, 0), c.block(3, 1), c.block(3, 2)],
        [anchor, sibling.clone(), moved.clone()]
    );
    assert_eq!(right[0]["id"], sibling);
    assert_eq!(right[1]["id"], moved);
    assert_eq!(view["pins"][0]["location"]["block"], moved);
    assert_eq!(view["pins"][0]["outdated"], false);
    assert!(
        good(&c.run(&["comments", &c.id, "--open"]))
            .lines()
            .any(|line| line == view["pins"][0]["id"].as_str().unwrap())
    );
}

#[test]
fn r4_identity_reorder_is_not_unchanged_just_because_source_bytes_match() {
    let source = format!("{HEADER}{H1}Needs review.\n\nDone.\n\n");
    let c = Case::with(&source);
    let first = c.block(1, 0);
    let second = c.block(1, 1);
    good(&c.patch(&first, "Done."));
    let peer_source = c.latest();
    c.edit(&format!("{HEADER}{H1}Done.\n\nNeeds review.\n\n"));
    c.assert_merged(&peer_source, 3);
    assert_eq!([c.block(3, 0), c.block(3, 1)], [second, first]);
}

#[test]
fn generated_publishes_keep_latest_ids_and_unmodified_pins() {
    use std::collections::{HashMap, HashSet};

    type Sections = Vec<(String, Vec<(usize, String)>)>;
    fn report(sections: &Sections) -> String {
        let mut text = HEADER.to_owned();
        for (heading, blocks) in sections {
            text.push_str(&format!("## {heading}\n"));
            for (_, body) in blocks {
                text.push_str(&format!("{body}\n\n"));
            }
        }
        text
    }
    fn view_blocks(view: &Value) -> impl Iterator<Item = &Value> {
        view["sections"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|s| s["blocks"].as_array().unwrap())
    }

    // Unlike the planner property, these cases publish into an actual store
    // and read both pin projections. Moves and edits have independent IDs in
    // the oracle even when two bodies end up identical.
    for seed in 0..48 {
        let mut next = 0;
        let base: Sections = (0..2 + (seed / 5) % 3)
            .map(|section| {
                let blocks = (0..1 + (seed + 2 * section) % 3)
                    .map(|ordinal| {
                        let id = next;
                        next += 1;
                        let text = if ordinal > 0 && (section + seed) % 2 == 0 {
                            "An identical extra paragraph.".into()
                        } else {
                            format!("Original paragraph {id}.")
                        };
                        (id, text)
                    })
                    .collect();
                (format!("Results for section {section}"), blocks)
            })
            .collect();
        let c = Case::with(&report(&base));
        let mut draft = base.clone();
        let peer_patch = if seed % 6 == 0 {
            base[1].1[0].1.clone()
        } else {
            format!("Patched paragraph for seed {seed}.")
        };
        match seed % 6 {
            0 => {
                let moved = draft[0].1.remove(0);
                draft[1].1.push(moved);
            }
            1 => draft[1].1[0].1 = "A local edit keeps this block's identity.".into(),
            2 => {
                let last = draft.len() - 1;
                draft.swap(0, last);
            }
            3 => draft[1]
                .1
                .insert(0, (next, "New paragraph in the draft.".into())),
            4 => {
                draft[1].1.remove(0);
            }
            5 => draft.last_mut().unwrap().0 = format!("New title for seed {seed}"),
            _ => unreachable!(),
        }
        let first = c.block(1, 0);
        good(&c.patch(&first, &peer_patch));
        let latest = c.view();
        let mut saved = HashMap::new();
        for ((identity, _), block) in base
            .iter()
            .flat_map(|(_, blocks)| blocks)
            .zip(view_blocks(&latest))
        {
            let id = block["id"].as_str().unwrap();
            let pin = c.run(&[
                "comment",
                "add",
                &c.id,
                "--block",
                id,
                "--body",
                "Keep this generated pin.",
            ]);
            saved.insert(
                *identity,
                (id, block["md"].as_str().unwrap(), good(&pin).to_owned()),
            );
        }
        c.edit(&report(&draft));
        for (_, blocks) in &mut draft {
            if let Some((_, body)) = blocks.iter_mut().find(|(identity, _)| *identity == 0) {
                body.clone_from(&peer_patch);
            }
        }
        let published = c.publish();
        assert!(
            published.status.success(),
            "seed {seed}: {}",
            stderr(&published)
        );
        let view = c.view();
        let comments = c.run(&["comments", &c.id, "--open"]);
        let listing = good(&comments);
        let sections = view["sections"].as_array().unwrap();
        assert_eq!(sections.len(), draft.len(), "seed {seed}");
        let mut seen = HashSet::new();
        for ((heading, expected), actual) in draft.iter().zip(sections) {
            assert_eq!(actual["title"]["t"], heading.as_str(), "seed {seed}");
            let blocks = actual["blocks"].as_array().unwrap();
            assert_eq!(blocks.len(), expected.len(), "seed {seed}");
            for ((identity, text), block) in expected.iter().zip(blocks) {
                let id = block["id"].as_str().unwrap();
                assert_eq!(block["md"], text.as_str(), "seed {seed}");
                assert!(seen.insert(id), "seed {seed}: duplicate ID {id}");
                if let Some((previous, previous_body, thread)) = saved.get(identity) {
                    assert_eq!(
                        id, *previous,
                        "seed {seed}: changed block ID for unit {identity}"
                    );
                    if *previous_body == text.as_str() {
                        let pin = view["pins"]
                            .as_array()
                            .unwrap()
                            .iter()
                            .find(|p| p["id"] == thread.as_str())
                            .unwrap();
                        assert_eq!(pin["location"]["block"], id, "seed {seed}");
                        assert_eq!(pin["outdated"], false, "seed {seed}");
                        assert!(
                            listing.lines().any(|line| line == thread.as_str()),
                            "seed {seed}: missing live pin {thread} in {listing}"
                        );
                    }
                } else {
                    assert!(
                        saved.values().all(|(previous, _, _)| *previous != id),
                        "seed {seed}: new unit reused {id}"
                    );
                }
            }
        }
    }
}

#[test]
fn d26_legacy_meta_accepts_only_exact_bases() {
    let c = Case::new();
    let mut meta = c.json("meta.json");
    meta.as_object_mut().unwrap().remove("drafts");
    fs::write(
        c.dir().join("meta.json"),
        serde_json::to_vec(&meta).unwrap(),
    )
    .unwrap();
    fs::remove_file(c.store.join("index.tsv")).unwrap();
    c.edit(&initial().replace(B, "B edited before recording a base."));
    c.no_write_after_rebuild(&["stale-draft", "cannot identify a published base"]);
    c.edit(&initial());
    let out = c.publish();
    assert_eq!(good(&out), c.id);
    assert!(stderr(&out).contains("unchanged"));
    assert_eq!(c.base(&c.draft), 1);
}
impl Case {
    fn no_write_after_rebuild(&self, needles: &[&str]) {
        let before = (files(&self.dir()), self.text());
        let out = self.publish();
        assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
        for n in needles {
            assert!(stderr(&out).contains(n));
        }
        assert!(!self.store.join("index.tsv").exists());
        assert_eq!((files(&self.dir()), self.text()), before);
    }
}
#[test]
fn c1_read_to_creates_and_tracks_a_new_draft_and_never_clobbers() {
    let c = Case::new();
    c.patch_a();
    let p = c.draft.with_file_name("read copy.ade.md");
    assert_eq!(good(&c.run(&["read", &c.id, "--to", path(&p)])), path(&p));
    assert_eq!(c.base(&p), 2);
    assert_eq!(fs::read_to_string(&p).unwrap(), c.latest());
    fs::write(&p, "unpublished text").unwrap();
    let meta = c.json("meta.json");
    assert_eq!(
        c.run(&["read", &c.id, "--to", path(&p)]).status.code(),
        Some(1)
    );
    assert_eq!(fs::read_to_string(&p).unwrap(), "unpublished text");
    assert_eq!(c.json("meta.json"), meta);
    assert_eq!(
        c.run(&["read", &c.id, "--to", path(&p), "--block", &c.block(2, 0)])
            .status
            .code(),
        Some(2)
    );
}
#[test]
fn c2_any_registered_path_resolves_without_id_even_after_another_draft_publishes() {
    let c = Case::new();
    let p = c.p2();
    let latest = initial().replace(C, "C from the peer.");
    c.publish_peer(&p, &latest);
    let index = fs::read_to_string(c.store.join("index.tsv")).unwrap();
    let metadata: Value = serde_json::from_str(
        index
            .lines()
            .nth(1)
            .unwrap()
            .splitn(3, '\t')
            .nth(2)
            .unwrap(),
    )
    .unwrap();
    assert!(
        metadata["draft_paths"]
            .as_array()
            .unwrap()
            .contains(&Value::String(c.draft.to_string_lossy().into()))
    );
    c.edit(&initial().replace(B, "B from the original draft."));
    c.assert_merged(&latest.replace(B, "B from the original draft."), 3);
    fs::remove_file(c.store.join("index.tsv")).unwrap();
    fs::write(
        &p,
        latest.replace("C from the peer.", "C from the peer, revised."),
    )
    .unwrap();
    assert_eq!(good(&c.run(&["publish", path(&p)])), c.id);
    assert!(c.latest().contains("B from the original draft."));
    assert!(c.latest().contains("C from the peer, revised."));
}
