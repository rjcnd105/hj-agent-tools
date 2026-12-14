use super::*;

const HEAD: &str = "# 편집 예시는 블록 주소를 유지한다\n> 수정해도 남는 블록에 주소가 남는다.\nstatus: info\nask: none\nrisk: none\ngaps: none\n\n";
const A: &str = "## 첫 번째로 본 결과\n::stats\nLatency | !20ms\n::\n\n";
const B: &str = "## 뒤에서 본 결과\nKeep this text.\n\n";

#[test]
fn republish_preserves_unchanged_blocks_across_edit_move_duplicate_and_crlf() {
    let cases = [
        (
            format!("{A}{}", B.replace("Keep", "Edit")),
            vec![("첫 번째로 본 결과", "첫 번째로 본 결과")],
        ),
        (
            format!("{B}{A}"),
            vec![
                ("첫 번째로 본 결과", "첫 번째로 본 결과"),
                ("뒤에서 본 결과", "뒤에서 본 결과"),
            ],
        ),
        (
            format!(
                "{}{A}{B}",
                A.replace("첫 번째로 본 결과", "복제한 예시 문단")
            ),
            vec![
                ("첫 번째로 본 결과", "첫 번째로 본 결과"),
                ("뒤에서 본 결과", "뒤에서 본 결과"),
            ],
        ),
        (
            format!(
                "{}{}",
                A.replace("첫 번째로 본 결과", "이름을 바꾼 결과"),
                B
            )
            .replace('\n', "\r\n"),
            vec![
                ("첫 번째로 본 결과", "이름을 바꾼 결과"),
                ("뒤에서 본 결과", "뒤에서 본 결과"),
            ],
        ),
    ];
    for (new_body, carried) in cases {
        let t = tempfile::tempdir().unwrap();
        let root = t.path().join("store");
        let f = t.path().join("input.ade.md");
        let first = format!("{HEAD}{A}{B}");
        fs::write(&f, &first).unwrap();
        let Publish::Written(row, _) =
            publish(&root, &f, None, Author::default(), None, false).unwrap()
        else {
            panic!("first publication must write a version");
        };
        let dir = artifact(&root, &row.id).unwrap();
        let (doc, _) = read_revision(&dir.join("v/1"), None).unwrap();
        let old = doc
            .blocks()
            .map(|b| (b.heading.clone().unwrap(), b.id.clone()))
            .collect::<HashMap<_, _>>();
        let new = format!("{HEAD}{new_body}");
        fs::write(&f, &new).unwrap();
        let Publish::Written(re, _) =
            publish(&root, &f, None, Author::default(), None, false).unwrap()
        else {
            panic!("changed source must write a version");
        };
        assert_eq!(re.id, row.id);
        assert_eq!(re.version, 2);
        let (doc, _) = read_revision(&dir.join("v/2"), None).unwrap();
        let map = doc
            .blocks()
            .map(|b| (b.heading.as_deref().unwrap(), b.id.as_str()))
            .collect::<HashMap<_, _>>();
        for (key, new_key) in carried {
            assert_eq!(old[key], map[new_key]);
        }
        assert_eq!(
            map.values().collect::<HashSet<_>>().len(),
            doc.blocks().count()
        );
        if new_body.contains("Edit this text") {
            assert_ne!(old["뒤에서 본 결과"], map["뒤에서 본 결과"]);
        }
        assert_eq!(
            fs::read_to_string(dir.join("v/1").join(REPORT)).unwrap(),
            first
        );
        assert_eq!(
            fs::read_to_string(dir.join("v/2").join(REPORT)).unwrap(),
            new
        );
        let recovered = serde_json::to_value(view(&root, &re.id, None).unwrap()).unwrap();
        assert_eq!(recovered["version"], 2);
        let saved: BlockMap = read_json(&dir.join("v/2/blocks.json")).unwrap();
        for (b, entry) in doc.blocks().zip(saved.blocks) {
            assert_eq!(b.id, entry.id);
            let u: Vec<_> = new.encode_utf16().collect();
            assert_eq!(
                String::from_utf16(&u[entry.range.start..entry.range.end]).unwrap(),
                b.source
            );
        }
    }
}

#[test]
fn revisions_published_before_state_mark_validation_are_still_readable() {
    let t = tempfile::tempdir().unwrap();
    let root = t.path().join("store");
    let path = t.path().join("old.ade.md");
    let source = format!("{HEAD}::states\n| Test | 결과 |\n|---|---|\n| A | ! |\n::\n");
    fs::write(&path, &source).unwrap();
    // The old CLI accepted this input; bypass the current write gate to model its store.
    let row = seed_legacy(&root, &path, &source);
    let revision = artifact(&root, &row.id).unwrap().join("v/1");
    let (loaded, diagnostics) = read_revision(&revision, Some(&digest(source.as_bytes()))).unwrap();
    let crate::model::BlockData::States { table, .. } = &loaded.blocks().next().unwrap().data
    else {
        panic!("expected states block")
    };
    assert_eq!(
        table.rows[0].cells[1].state,
        Some(crate::model::State::Failed)
    );
    assert!(
        diagnostics
            .iter()
            .any(|d| d.code == "state-mark" && d.level == report::Level::Warn)
    );
    assert_eq!(fs::read_to_string(revision.join(REPORT)).unwrap(), source);
}

#[test]
fn previously_valid_verdict_with_a_spaced_mark_still_loads() {
    let t = tempfile::tempdir().unwrap();
    let root = t.path().join("store");
    let path = t.path().join("old.ade.md");
    let body = format!("! {}", "가".repeat(139));
    let source = format!(
        "{}{B}",
        HEAD.replace("수정해도 남는 블록에 주소가 남는다.", &body)
    );
    fs::write(&path, &source).unwrap();
    let (_, diagnostics) = report::parse(&source);
    assert!(
        diagnostics
            .iter()
            .any(|d| d.code == "verdict-long" && d.level == report::Level::Error)
    );
    let row = seed_legacy(&root, &path, &source);
    let revision = artifact(&root, &row.id).unwrap().join("v/1");
    let (_, diagnostics) = read_revision(&revision, Some(&digest(source.as_bytes()))).unwrap();
    assert!(
        diagnostics
            .iter()
            .any(|d| d.code == "verdict-long" && d.level == report::Level::Warn)
    );
    assert_eq!(fs::read_to_string(revision.join(REPORT)).unwrap(), source);

    // A verdict that failed even the old limit is not grandfathered.
    let too_long = source.replace(&body, &format!("! {}", "가".repeat(141)));
    fs::write(revision.join(REPORT), &too_long).unwrap();
    let err = read_revision(&revision, None).err().unwrap();
    assert!(err.to_string().contains("stored report failed the gate"));
}

fn seed_legacy(root: &Path, path: &Path, source: &str) -> Row {
    let _lock = lock(root, true).unwrap();
    let mut doc = report::parse(source).0;
    carry_forward(&mut doc, BlockMap { blocks: vec![] }).unwrap();
    let (meta, _) = publish_revision(
        root,
        &mut vec![],
        Publication {
            id: unique_id().unwrap(),
            source,
            doc: &doc,
            source_path: path.to_owned(),
            media_base: path,
            author: Author::default(),
            prev: None,
            patched_block: None,
            matched_draft: None,
            inherited_images: None,
        },
    )
    .unwrap();
    meta.row
}

fn row(i: usize) -> IndexEntry {
    let id = format!("case-{i:04}");
    let name = (i % 2 == 0).then(|| "Runner\nA\tB".into());
    let live = i % 5 == 0;
    IndexEntry {
        source_path: PathBuf::from(format!("/tmp/{id}.ade.md")),
        draft_paths: vec![],
        row: Row {
            id,
            title: format!("Case {i}"),
            published_ms: (i / 4) as u64,
            version: 1,
            open_pins: 0,
            author: Author {
                address: Some("t7".into()),
                created_ms: Some(if live { 10 } else { 11 }),
                machine: (i % 3 == 0).then(|| "remote".into()),
                name,
                app: Some("pi".into()),
                model: Some("fixture".into()),
                cwd: Some(PathBuf::from(if i < 75 {
                    "/repo/pkg"
                } else {
                    "/repo-other"
                })),
            },
            status: "partial".into(),
            verdict: "A\tB\nC".into(),
            ask: Some("D\nE\tF".into()),
            extra: (),
        },
    }
}

#[test]
fn index_decoder_accepts_existing_flat_rows_and_checks_the_key() {
    let t = tempfile::tempdir().unwrap();
    let root = t.path();
    let metadata = r#"{"source_path":"/reports/title.ade.md","author":{"cwd":"/répo","name":"Runner\tA"},"id":"existing","version":2,"published_ms":12,"open_pins":1,"title":"Old title","status":"info","verdict":"A\nB"}"#;
    let index = root.join(INDEX);
    fs::write(
        &index,
        format!("{INDEX_HEADER}\t1\nexisting\t12\t{metadata}\n"),
    )
    .unwrap();
    let rows = read_index(root).unwrap();
    let e = &rows[0];
    assert_eq!(e.source_path, Path::new("/reports/title.ade.md"));
    assert_eq!(e.row.verdict, "A\nB");
    assert_eq!(e.row.author.name.as_deref(), Some("Runner\tA"));
    assert_eq!(e.row.author.cwd.as_deref(), Some(Path::new("/répo")));
    assert!(e.row.ask.is_none());
    fs::write(
        &index,
        format!("{INDEX_HEADER}\t1\nexisting\t13\t{metadata}\n"),
    )
    .unwrap();
    assert!(read_index(root).is_err());
}

#[test]
fn paging_fills_pages_excludes_live_then_stops_at_exact_total() {
    let t = tempfile::tempdir().unwrap();
    let root = t.path();
    let mut rows: Vec<_> = (0..203).map(row).collect();
    sort_index(&mut rows);
    write_index(root, &rows).unwrap();
    let bytes = fs::read_to_string(root.join(INDEX)).unwrap();
    assert_eq!(bytes.lines().count(), 204);
    assert!(bytes.lines().skip(1).all(|l| l.split('\t').count() == 3));
    let live = "t7@10,remote/t7@10";
    let first = list(root, live, None, None, false, 24, None).unwrap();
    let List::Initial(initial) = first else {
        panic!("wrong initial envelope");
    };
    assert_eq!(initial.live.len(), 41);
    assert_eq!(initial.ended.rows.len(), 24);
    assert_eq!(initial.ended.total, 162);
    assert_eq!(initial.ended.rows[0].row.verdict, "A\tB\nC");
    assert_eq!(initial.ended.rows[0].row.ask.as_deref(), Some("D\nE\tF"));
    let List::Initial(my_turn) = list(root, live, None, None, true, 24, None).unwrap() else {
        panic!("wrong my-turn envelope");
    };
    assert!(my_turn.live.is_empty());
    assert_eq!(my_turn.ended.total, 203);
    let mut seen: Vec<_> = initial.ended.rows.into_iter().map(|r| r.row.id).collect();
    let mut next = initial.ended.next;
    let mut sizes = vec![seen.len()];
    // Insert a newer artifact between pages: remaining keys are unchanged even though total increases.
    let mut newer = row(999);
    newer.row.published_ms += 1000;
    rows.insert(0, newer);
    write_index(root, &rows).unwrap();
    while let Some(cursor) = next {
        let List::After(page) = list(root, live, None, None, false, 48, Some(&cursor)).unwrap()
        else {
            panic!("wrong continuation envelope");
        };
        assert_eq!(page.total, 163);
        sizes.push(page.rows.len());
        seen.extend(page.rows.into_iter().map(|r| r.row.id));
        next = page.next;
    }
    assert_eq!(sizes, [24, 48, 48, 42]);
    assert_eq!(
        seen,
        rows.iter()
            .skip(1)
            .filter(|e| e.row.author.created_ms == Some(11))
            .map(|e| e.row.id.clone())
            .collect::<Vec<_>>()
    );
    let List::Initial(filtered) = list(
        root,
        live,
        Some(Path::new("/repo")),
        Some("runner"),
        false,
        50,
        None,
    )
    .unwrap() else {
        panic!()
    };
    assert_eq!(filtered.ended.total, 30);
    assert_eq!(filtered.live.len(), 8);
    assert!(filtered.ended.next.is_none());
    assert!(list(root, live, None, None, false, 0, None).is_err());
    assert!(list(root, live, None, None, false, 24, Some("bad")).is_err());
}

#[test]
fn index_can_be_rebuilt_from_artifacts() {
    let t = tempfile::tempdir().unwrap();
    let f = t.path().join("input.ade.md");
    let root = t.path().join("store");
    fs::write(&f, HEAD).unwrap();
    let Publish::Written(row, _) =
        publish(&root, &f, None, Author::default(), None, false).unwrap()
    else {
        panic!("first publication must write a version");
    };
    fs::remove_file(root.join(INDEX)).unwrap();
    let List::Initial(v) = list(&root, "", None, None, false, 24, None).unwrap() else {
        panic!()
    };
    assert_eq!(v.ended.rows[0].row.id, row.id);
}

#[test]
fn author_uses_observed_identity_and_last_model_flag() {
    let a = parse_author(br#"{"address":"lab/t77","created_ms":139,"name":"","title":"Runner","status":{"app":"pi"},"cwd":"/launch","foreground":{"cwd":"/current"},"argv":["pi","--model","model-a","--model=model-b"]}"#).unwrap();
    assert_eq!(a.key().as_deref(), Some("lab/t77@139"));
    assert_eq!(a.cwd.as_deref(), Some(Path::new("/current")));
    assert_eq!(a.model.as_deref(), Some("model-b"));
    assert_eq!(a.name.as_deref(), Some("Runner"));
}
