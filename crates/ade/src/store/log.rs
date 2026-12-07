use super::*;
use serde_json::{Value, json};

#[derive(Deserialize, Serialize)]
struct Record {
    id: String,
    created_ms: u64,
    version: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    by: Option<Author>,
    #[serde(flatten)]
    entry: Entry,
}

#[derive(Deserialize, Serialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(super) enum Entry {
    Choice {
        what: String,
        pick: String,
        why: String,
        over: Vec<Alternative>,
        block: Option<String>,
    },
    Qa {
        q: String,
        a: String,
        block: Option<String>,
    },
    Version {
        via: Via,
        changed: Vec<String>,
    },
    Hide {
        target: String,
    },
}

impl Entry {
    fn same_text(&self, other: &Self) -> bool {
        match (self, other) {
            (
                Self::Choice {
                    what,
                    pick,
                    why,
                    over,
                    ..
                },
                Self::Choice {
                    what: w,
                    pick: p,
                    why: y,
                    over: o,
                    ..
                },
            ) => (what, pick, why, over) == (w, p, y, o),
            (
                Self::Qa { q, a, .. },
                Self::Qa {
                    q: question,
                    a: answer,
                    ..
                },
            ) => {
                q[qa_text_range(q)] == question[qa_text_range(question)]
                    && a[qa_text_range(a)] == answer[qa_text_range(answer)]
            }
            _ => false,
        }
    }
}

#[derive(Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(super) enum Via {
    Publish,
    Patch,
}

#[derive(Deserialize, Serialize, PartialEq, Eq)]
pub(super) struct Alternative {
    pub name: String,
    why_not: String,
}

fn read(dir: &Path, artifact_id: &str) -> Vec<Record> {
    let path = dir.join("log");
    let mut entries = Vec::new();
    let files = match fs::read_dir(&path) {
        Ok(files) => files,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return entries,
        Err(e) => {
            eprintln!("ade: warn: log-read: {}: {e}", path.display());
            return entries;
        }
    };
    for file in files {
        let file = match file {
            Ok(file) => file.path(),
            Err(e) => {
                eprintln!("ade: warn: log-read: {}: {e}", path.display());
                continue;
            }
        };
        if file.extension().is_some_and(|ext| ext == "json") {
            match read_record(&file, artifact_id) {
                Ok(record) => entries.push(record),
                Err(e) => eprintln!("ade: warn: log-read: skipping {}: {e:#}", file.display()),
            }
        }
    }
    entries.sort_unstable_by(|a, b| (a.created_ms, &a.id).cmp(&(b.created_ms, &b.id)));
    entries
}

fn read_record(file: &Path, artifact_id: &str) -> Result<Record> {
    ensure!(regular_file(file), "expected a regular log file");
    let record: Record = read_json(file)?;
    ensure!(
        split_id(&record.id).is_some_and(|(id, suffix)| {
            id == artifact_id && file.file_stem().and_then(|s| s.to_str()) == Some(suffix)
        }),
        "entry ID does not match its file"
    );
    Ok(record)
}

fn entry_id(id: &str) -> Result<(&str, &str)> {
    split_id(id).context("invalid entry id; fix: pass an entry id from ade log list")
}

// Direct lookup also finds hidden entries, so existing comments keep their context.
pub(super) fn target(dir: &Path, artifact_id: &str, id: &str) -> Result<Entry> {
    let (owner, suffix) = entry_id(id)?;
    ensure!(owner == artifact_id, "entry belongs to another artifact");
    let entry = read_record(&dir.join("log").join(format!("{suffix}.json")), artifact_id)
        .with_context(|| format!("unknown or unreadable entry: {id}"))?
        .entry;
    ensure!(
        !matches!(entry, Entry::Hide { .. }),
        "cannot target a hide record"
    );
    Ok(entry)
}

fn append(dir: &Path, row: &Row, by: Option<Author>, entry: Entry) -> Result<String> {
    let records = dir.join("log");
    fs::create_dir_all(&records)?;
    let (suffix, path) = loop {
        let suffix = unique_id()?;
        let path = records.join(format!("{suffix}.json"));
        if !path.try_exists()? {
            break (suffix, path);
        }
    };
    let record = Record {
        id: format!("{}.{suffix}", row.id),
        created_ms: u64::try_from(jiff::Timestamp::now().as_millisecond())?,
        version: row.version,
        by,
        entry,
    };
    write_json(&path, &record)?;
    Ok(record.id)
}

pub(super) fn version(
    dir: &Path,
    row: &Row,
    prev: Option<&Meta>,
    current: &BlockMap,
    via: Via,
) -> Result<()> {
    let changed = if let Some(prev) = prev {
        let old = block_map_on_disk(&revision_path(dir, prev), false)?;
        let pairs: HashSet<_> = old.blocks.iter().map(|b| (&b.id, &b.sha256)).collect();
        current
            .blocks
            .iter()
            .filter(|b| !pairs.contains(&(&b.id, &b.sha256)))
            .map(|b| b.id.clone())
            .collect()
    } else {
        vec![]
    };
    append(dir, row, None, Entry::Version { via, changed })?;
    Ok(())
}

fn visible(records: &[Record]) -> impl Iterator<Item = &Record> {
    let hidden: HashSet<_> = records
        .iter()
        .filter_map(|r| match &r.entry {
            Entry::Hide { target } => Some(target.as_str()),
            _ => None,
        })
        .collect();
    records
        .iter()
        .filter(move |r| !matches!(r.entry, Entry::Hide { .. }) && !hidden.contains(r.id.as_str()))
}

pub(super) fn history(dir: &Path, row: &Row, blocks: HashSet<&str>) -> Vec<Value> {
    let records = read(dir, &row.id);
    let report_author = row.author.key();
    visible(&records).map(|r| {
        let by = r.by.as_ref().and_then(|a| {
            if a.key() == report_author {
                None
            } else {
                a.name.as_deref().or(a.address.as_deref())
            }
        });
        let location = |block: &Option<String>| block.as_deref().filter(|id| blocks.contains(id)).map(str::to_owned);
        let mut fields = match &r.entry {
            Entry::Version { via, changed } => json!({
                "kind": "version", "via": via, "changed_n": changed.len(),
                "changed": changed.iter().filter(|id| blocks.contains(id.as_str())).collect::<Vec<_>>(),
            }),
            Entry::Choice { what, pick, why, over, block } => json!({
                "kind": "choice", "by": by, "what": what, "pick": pick, "why": why, "over": over, "block": location(block),
            }),
            Entry::Qa { q, a, block } => json!({ "kind": "qa", "by": by, "q": q, "a": a, "block": location(block) }),
            Entry::Hide { .. } => unreachable!("hidden records are not projected"),
        };
        fields["id"] = json!(r.id);
        fields["version"] = json!(r.version);
        fields["created_ms"] = json!(r.created_ms);
        fields
    }).collect()
}

#[derive(clap::Args)]
pub struct Location {
    /// Attach to the first block under this exact heading.
    #[arg(long, conflicts_with = "block", allow_hyphen_values = true)]
    under: Option<String>,
    /// Attach to this block ID in the latest revision.
    #[arg(long)]
    block: Option<String>,
}

impl Location {
    fn resolve(self, dir: &Path, m: &Meta) -> Result<Option<String>> {
        let revision = revision_path(dir, m);
        if let Some(heading) = self.under {
            let (_, doc, _) = inspect_revision(&revision, Some(&m.report_sha256), false)?;
            let headings = || doc.sections.iter().filter_map(|s| s.title.as_deref());
            let mut matches = doc
                .sections
                .iter()
                .filter(|s| s.title.as_deref() == Some(&heading));
            let first = matches.next();
            if first.is_none() || matches.next().is_some() {
                bail!(
                    "heading {heading:?} must match exactly once; headings: {:?}",
                    headings().collect::<Vec<_>>()
                );
            }
            let block = first
                .unwrap()
                .blocks
                .first()
                .with_context(|| format!("heading {heading:?} has no block"))?;
            Ok(Some(block.id.clone()))
        } else {
            if let Some(block) = &self.block {
                ensure!(
                    block_map_on_disk(&revision, false)?
                        .blocks
                        .iter()
                        .any(|b| &b.id == block),
                    "unknown block: {block}"
                );
            }
            Ok(self.block)
        }
    }
}

pub struct Choice {
    pub what: String,
    pub pick: String,
    pub why: String,
    pub over: Vec<String>,
}

fn nonempty(label: &str, value: &str) -> Result<()> {
    ensure!(!value.trim().is_empty(), "{label} is empty");
    Ok(())
}

fn long(label: &str, value: &str, max: usize) {
    if value.chars().count() > max {
        eprintln!("ade: warn: log-long: {label} exceeds {max} characters");
    }
}

fn find_artifact(root: &Path, id: &str) -> Result<PathBuf> {
    let dir = artifact(root, id)?;
    ensure!(
        regular_file(&dir.join("meta.json")),
        "unknown artifact: {id}"
    );
    Ok(dir)
}

fn record(
    root: &Path,
    id: &str,
    location: Location,
    build: impl FnOnce(Option<String>) -> Entry,
) -> Result<String> {
    let dir = find_artifact(root, id)?;
    let by = author();
    let _lock = lock(root, true)?;
    let m = read_meta(&dir, id)?;
    let entry = build(location.resolve(&dir, &m)?);
    let records = read(&dir, id);
    if let Some(existing) = visible(&records).find(|r| r.entry.same_text(&entry)) {
        eprintln!("unchanged");
        return Ok(existing.id.clone());
    }
    match &entry {
        Entry::Choice {
            what,
            pick,
            why,
            over,
            ..
        } => {
            long("what", what, 60);
            long("pick", pick, 40);
            long("why", why, 200);
            for other in over {
                long("alternative name", &other.name, 40);
                long("why not", &other.why_not, 120);
            }
            if records
                .iter()
                .filter(|r| r.version == m.row.version && matches!(r.entry, Entry::Choice { .. }))
                .count()
                >= 3
            {
                eprintln!(
                    "ade: warn: log-many: more than three choices for v{}",
                    m.row.version
                );
            }
        }
        Entry::Qa { q, a, .. } => {
            long("question", q, 200);
            long("answer", a, 4000);
        }
        _ => unreachable!(),
    }
    append(&dir, &m.row, Some(by), entry)
}

pub fn choice(root: &Path, id: &str, location: Location, choice: Choice) -> Result<String> {
    let Choice {
        what,
        pick,
        why,
        over,
    } = choice;
    nonempty("--what", &what)?;
    nonempty("--pick", &pick)?;
    nonempty("--why", &why)?;
    ensure!(!over.is_empty(), "provide at least one --over");
    let over = over
        .into_iter()
        .map(|s| {
            let (name, why_not) = s.split_once(": ").context("--over needs 'name: reason'")?;
            nonempty("alternative name", name)?;
            nonempty("why not", why_not)?;
            ensure!(name.trim() != pick.trim(), "--pick is also named in --over");
            Ok(Alternative {
                name: name.into(),
                why_not: why_not.into(),
            })
        })
        .collect::<Result<Vec<_>>>()?;
    record(root, id, location, |block| Entry::Choice {
        what,
        pick,
        why,
        over,
        block,
    })
}

fn qa_text_range(text: &str) -> std::ops::Range<usize> {
    // Keep the first content line's indentation and all interior bytes.
    let leading: usize = text
        .split_inclusive(['\r', '\n'])
        .take_while(|line| line.trim().is_empty())
        .map(str::len)
        .sum();
    leading..leading + text[leading..].trim_end().len()
}

fn trim_qa_edges(text: &mut String) {
    let content = qa_text_range(text);
    text.truncate(content.end);
    text.replace_range(..content.start, "");
}

pub fn qa(
    root: &Path,
    id: &str,
    location: Location,
    mut q: String,
    mut a: String,
) -> Result<String> {
    trim_qa_edges(&mut q);
    trim_qa_edges(&mut a);
    nonempty("--question", &q)?;
    nonempty("--answer", &a)?;
    record(root, id, location, |block| Entry::Qa { q, a, block })
}

pub fn hide(root: &Path, id: &str) -> Result<String> {
    let (artifact_id, _) = entry_id(id)?;
    let dir = find_artifact(root, artifact_id)?;
    let by = author();
    let _lock = lock(root, true)?;
    let m = read_meta(&dir, artifact_id)?;
    let entry = Entry::Hide { target: id.into() };
    if let Some(found) = read(&dir, artifact_id)
        .into_iter()
        .find(|r| r.entry == entry)
    {
        eprintln!("unchanged");
        return Ok(found.id);
    }
    target(&dir, artifact_id, id)?;
    append(&dir, &m.row, Some(by), entry)
}

pub fn list(root: &Path, id: &str) -> Result<Vec<Value>> {
    let dir = find_artifact(root, id)?;
    let _lock = lock(root, false)?;
    let m = read_meta(&dir, id)?;
    let map = block_map_on_disk(&revision_path(&dir, &m), false)?;
    Ok(history(
        &dir,
        &m.row,
        map.blocks.iter().map(|b| b.id.as_str()).collect(),
    ))
}

pub fn remind(root: &Path) -> Option<String> {
    use std::fmt::Write as _;
    let address = std::env::var("HC_TERMINAL_ID")
        .ok()
        .filter(|s| !s.is_empty())?;
    let address = address.rsplit('/').next()?;
    // The index is an atomic snapshot. Never take the store lock, rebuild the
    // index, or start hc on a prompt without a matching terminal address.
    let rows = read_index(root).ok()?;
    let mut candidates = rows
        .iter()
        .filter(|r| r.row.author.address.as_deref() == Some(address))
        .peekable();
    candidates.peek()?;
    let key = author().key()?;
    let reports: Vec<_> = candidates
        .filter(|r| r.row.author.key().as_deref() == Some(&key))
        .take(3)
        .map(|r| format!("{} {:?}", r.row.id, r.row.title))
        .collect();
    if reports.is_empty() {
        return None;
    }
    let ade = ade_invocation(root);
    let mut text = format!(
        "[ade] Reports this session wrote: {}.\n",
        reports.join("; ")
    );
    writeln!(text, "If the owner typed the message above to understand that work (a question, not a request to do or change something, and not an [Artifact …] or agent message), save the exact answer you will give in chat to a temporary file without adding or removing line breaks. Then run this before your answer:").unwrap();
    writeln!(text, "{ade} log qa <id> --question '<the question as asked>' --answer - < '<answer file>'\nOtherwise ignore this note.").unwrap();
    Some(text)
}
