use crate::{
    face::{self, Face},
    media,
    model::{Block, Document, Range},
    report, wire,
};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet},
    fs::{self, File, OpenOptions},
    io::{self, BufRead, BufReader, BufWriter, Read, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};
use wait_timeout::ChildExt;

pub mod comments;
mod drafts;
pub mod form;
pub mod log;
pub use drafts::{draft_owner, publish_line};

const REPORT: &str = "report.ade.md";
const LOCK: &str = ".lock";
const DIRTY: &str = ".index-dirty";
const INDEX: &str = "index.tsv";
const INDEX_HEADER: &str = "id\tpublished_ms\tmetadata";

#[derive(Clone, Default, Deserialize, Serialize)]
pub struct Author {
    pub address: Option<String>,
    pub created_ms: Option<u64>,
    pub machine: Option<String>,
    pub name: Option<String>,
    pub app: Option<String>,
    pub model: Option<String>,
    pub cwd: Option<PathBuf>,
}
impl Author {
    fn key(&self) -> Option<String> {
        let addr = self.address.as_deref()?;
        let ms = self.created_ms?;
        if let Some(m) = &self.machine {
            if !addr.contains('/') {
                return Some(format!("{m}/{addr}@{ms}"));
            }
        }
        Some(format!("{addr}@{ms}"))
    }
}

#[derive(Deserialize)]
struct HcTerminal {
    address: String,
    created_ms: u64,
    machine: Option<String>,
    name: Option<String>,
    title: Option<String>,
    cwd: Option<PathBuf>,
    foreground: Option<HcForeground>,
    status: Option<HcStatus>,
    #[serde(default)]
    argv: Vec<String>,
}
#[derive(Deserialize)]
struct HcForeground {
    cwd: Option<PathBuf>,
}
#[derive(Deserialize)]
struct HcStatus {
    app: Option<String>,
}

fn nonblank(s: Option<String>) -> Option<String> {
    s.filter(|s| !s.trim().is_empty())
}
fn parse_author(raw: &[u8]) -> Option<Author> {
    let h: HcTerminal = serde_json::from_slice(raw).ok()?;
    let model = h
        .argv
        .iter()
        .enumerate()
        .filter_map(|(i, arg)| {
            if arg == "--model" {
                h.argv
                    .get(i + 1)
                    .map(String::as_str)
                    .filter(|v| !v.starts_with('-'))
            } else {
                arg.strip_prefix("--model=")
            }
        })
        .next_back()
        .filter(|s| !s.trim().is_empty())
        .map(str::to_owned);
    let (machine, address) = if let Some((m, a)) = h.address.split_once('/') {
        (Some(m.into()), a.to_owned())
    } else {
        (nonblank(h.machine), h.address)
    };
    Some(Author {
        address: nonblank(Some(address)),
        created_ms: Some(h.created_ms),
        machine,
        name: nonblank(h.name).or_else(|| nonblank(h.title)),
        app: h.status.and_then(|s| nonblank(s.app)),
        model,
        cwd: h.foreground.and_then(|p| p.cwd).or(h.cwd),
    })
}

pub fn author() -> Author {
    let live = || -> Option<Author> {
        let address = std::env::var_os("HC_TERMINAL_ID")?;
        if address.is_empty() {
            return None;
        }
        let capture = tempfile::tempfile().ok()?;
        let mut child = Command::new("hc")
            .args(["get", "--json"])
            .arg(address)
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .stdout(capture.try_clone().ok()?)
            .spawn()
            .ok()?;
        if !matches!(child.wait_timeout(std::time::Duration::from_secs(2)), Ok(Some(s)) if s.success())
        {
            let _ = child.kill();
            let _ = child.wait();
            return None;
        }
        use std::io::Seek;
        let mut capture = capture;
        capture.rewind().ok()?;
        let mut data = Vec::new();
        capture.take(1024 * 1024).read_to_end(&mut data).ok()?;
        parse_author(&data)
    };
    live().unwrap_or_else(|| Author {
        cwd: std::env::current_dir().ok(),
        ..Default::default()
    })
}

#[derive(Clone, Deserialize, Serialize)]
pub struct Row<Extra = ()> {
    pub id: String,
    pub title: String,
    pub published_ms: u64,
    pub version: u64,
    pub open_pins: usize,
    pub author: Author,
    pub status: String,
    pub verdict: String,
    pub ask: Option<String>,
    #[serde(flatten, skip_serializing)]
    extra: Extra,
}

#[derive(Clone, Deserialize, Serialize)]
struct Meta {
    #[serde(flatten)]
    row: Row,
    source_path: PathBuf,
    report_sha256: String,
    media: media::Media,
    #[serde(default)]
    drafts: drafts::Bases,
}
#[derive(Serialize)]
struct IndexEntry {
    #[serde(flatten)]
    row: Row,
    source_path: PathBuf,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    draft_paths: Vec<PathBuf>,
}

#[derive(Deserialize)]
struct SourcePath {
    source_path: PathBuf,
    #[serde(default)]
    draft_paths: Vec<PathBuf>,
}

impl IndexEntry {
    fn decode(metadata: &str) -> serde_json::Result<Self> {
        // Flatten the extra field rather than the whole row: Serde can deserialize
        // the known fields directly instead of buffering them as arbitrary values.
        let Row {
            id,
            title,
            published_ms,
            version,
            open_pins,
            author,
            status,
            verdict,
            ask,
            extra,
        } = serde_json::from_str::<Row<SourcePath>>(metadata)?;
        Ok(Self {
            row: Row {
                id,
                title,
                published_ms,
                version,
                open_pins,
                author,
                status,
                verdict,
                ask,
                extra: (),
            },
            source_path: extra.source_path,
            draft_paths: extra.draft_paths,
        })
    }
}

impl From<&Meta> for IndexEntry {
    fn from(m: &Meta) -> Self {
        Self {
            row: m.row.clone(),
            source_path: m.source_path.clone(),
            draft_paths: m.drafts.keys().cloned().collect(),
        }
    }
}

#[derive(Deserialize, Serialize)]
struct BlockMap {
    blocks: Vec<BlockRef>,
}
#[derive(Deserialize, Serialize)]
struct BlockRef {
    #[serde(default, deserialize_with = "decode_block_id")]
    id: String,
    kind: String,
    range: Range,
    heading: Option<String>,
    sha256: String,
}
fn decode_block_id<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> std::result::Result<String, D::Error> {
    // Missing and non-string IDs are invalid too, without making the map unreadable.
    Ok(match serde_json::Value::deserialize(deserializer)? {
        serde_json::Value::String(id) => id,
        _ => String::new(),
    })
}
fn fingerprint(block: &Block) -> String {
    let mut h = Sha256::new();
    h.update(block.data.kind().as_bytes());
    h.update(b"\0");
    // CRLF and bare CR are transport choices, not edits to a block.
    h.update(
        block
            .source
            .replace("\r\n", "\n")
            .replace('\r', "\n")
            .as_bytes(),
    );
    hex_lower(&h.finalize())
}
pub(super) fn hex_lower(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write as _;
        let _ = write!(out, "{b:02x}");
    }
    out
}
fn digest(bytes: &[u8]) -> String {
    hex_lower(&Sha256::digest(bytes))
}
fn unique_id() -> Result<String> {
    let mut bytes = [0; 16];
    getrandom::fill(&mut bytes).map_err(|e| anyhow::anyhow!("cannot generate artifact id: {e}"))?;
    Ok(format!("{:032x}", u128::from_be_bytes(bytes)))
}
fn block_map(doc: &Document) -> BlockMap {
    BlockMap {
        blocks: doc
            .blocks()
            .map(|b| BlockRef {
                id: b.id.clone(),
                kind: b.data.kind().into(),
                range: b.range,
                heading: b.heading.clone(),
                sha256: fingerprint(b),
            })
            .collect(),
    }
}
fn load_block_map(version: &Path) -> Result<BlockMap> {
    block_map_on_disk(version, true)
}

fn block_map_on_disk(version: &Path, persist_repairs: bool) -> Result<BlockMap> {
    let path = version.join("blocks.json");
    let mut map: BlockMap = read_json(&path)?;
    let mut ids = HashSet::new();
    if !map.blocks.iter().all(|b| {
        b.id.strip_prefix("b-").is_some_and(|suffix| {
            suffix.len() == 32
                && suffix
                    .bytes()
                    .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
        }) && ids.insert(&b.id)
    }) {
        // Readers hold shared locks. Derive the same fresh IDs for concurrent
        // repairs of this revision so either atomic replacement gives the same map.
        let namespace = fs::canonicalize(version)?;
        for (i, block) in map.blocks.iter_mut().enumerate() {
            let mut hash = Sha256::new();
            hash.update(b"ade:block-id-repair\0");
            hash.update(namespace.as_os_str().as_encoded_bytes());
            hash.update(b"\0");
            hash.update((i as u64).to_be_bytes());
            hash.update(block.sha256.as_bytes());
            let digest = hex_lower(&hash.finalize());
            block.id = format!("b-{}", &digest[..32]);
        }
        if persist_repairs {
            write_json(&path, &map)?;
        }
    }
    Ok(map)
}

fn carry_forward(doc: &mut Document, old: BlockMap) -> Result<()> {
    let mut old_by_body: HashMap<_, Vec<_>> = HashMap::new();
    for b in old.blocks {
        old_by_body.entry(b.sha256.clone()).or_default().push(b);
    }
    let mut new_by_body: HashMap<_, Vec<_>> = HashMap::new();
    for (i, b) in doc.blocks().enumerate() {
        new_by_body
            .entry(fingerprint(b))
            .or_default()
            .push((i, b.heading.as_deref()));
    }
    let mut matches = HashMap::new();
    for (hash, new) in new_by_body {
        let Some(old) = old_by_body.get(&hash) else {
            continue;
        };
        let mut old_by_heading: HashMap<_, Vec<_>> = HashMap::new();
        for (i, b) in old.iter().enumerate() {
            old_by_heading
                .entry(b.heading.as_deref())
                .or_default()
                .push(i);
        }
        let mut new_by_heading: HashMap<_, Vec<_>> = HashMap::new();
        for &(i, heading) in &new {
            new_by_heading.entry(heading).or_default().push(i);
        }
        // Match under unchanged headings first. An ordinal is usable only if
        // there aren't insertions/deletions in that set of identical bodies.
        for (heading, positions) in &new_by_heading {
            if let Some(ids) = old_by_heading.get(heading)
                && ids.len() == positions.len()
            {
                for (&i, &j) in positions.iter().zip(ids) {
                    matches.insert(i, &old[j].id);
                }
            }
        }
        let old_renamed: Vec<_> = old
            .iter()
            .filter(|b| !new_by_heading.contains_key(&b.heading.as_deref()))
            .collect();
        let new_renamed: Vec<_> = new
            .iter()
            .filter(|(_, heading)| !old_by_heading.contains_key(heading))
            .collect();
        if old_renamed.len() == new_renamed.len() {
            for ((i, _), b) in new_renamed.into_iter().zip(old_renamed) {
                matches.insert(*i, &b.id);
            }
        }
    }
    for (i, block) in doc.blocks_mut().enumerate() {
        if let Some(id) = matches.get(&i) {
            block.id.clone_from(id);
        }
    }
    assign_new_block_ids(doc)
}

fn assign_new_block_ids(doc: &mut Document) -> Result<()> {
    for block in doc.blocks_mut().filter(|b| b.id.is_empty()) {
        block.id = format!("b-{}", unique_id()?);
    }
    Ok(())
}

fn id_ok(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 120
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}
fn split_id(id: &str) -> Option<(&str, &str)> {
    let (artifact, suffix) = id.split_once('.')?;
    (id_ok(artifact) && suffix.len() == 32 && suffix.bytes().all(|b| b.is_ascii_hexdigit()))
        .then_some((artifact, suffix))
}
fn artifact(root: &Path, id: &str) -> Result<PathBuf> {
    ensure!(id_ok(id), "invalid artifact id");
    Ok(root.join("a").join(id))
}
fn read_meta(dir: &Path, id: &str) -> Result<Meta> {
    let m: Meta = read_json(&dir.join("meta.json"))?;
    ensure!(m.row.id == id, "artifact id does not match metadata");
    Ok(m)
}
fn revision_path(dir: &Path, m: &Meta) -> PathBuf {
    dir.join("v").join(m.row.version.to_string())
}
fn find_block<'a>(doc: &'a Document, id: &str) -> Result<&'a Block> {
    doc.blocks()
        .find(|b| b.id == id)
        .with_context(|| format!("unknown block: {id}"))
}
fn read_json<T: serde::de::DeserializeOwned>(p: &Path) -> Result<T> {
    let f = File::open(p).with_context(|| p.display().to_string())?;
    serde_json::from_reader(BufReader::new(f)).with_context(|| format!("invalid {}", p.display()))
}
fn atomic(path: &Path, write: impl FnOnce(&mut BufWriter<&File>) -> Result<()>) -> Result<()> {
    let tmp = tempfile::NamedTempFile::new_in(path.parent().context("file has no parent")?)?;
    {
        let mut out = BufWriter::new(tmp.as_file());
        write(&mut out)?;
        out.flush()?;
    }
    tmp.as_file().sync_all()?;
    tmp.persist(path)
        .with_context(|| format!("write {}", path.display()))?;
    Ok(())
}
fn write_json(path: &Path, v: &impl Serialize) -> Result<()> {
    atomic(path, |out| {
        serde_json::to_writer_pretty(&mut *out, v)?;
        out.write_all(b"\n")?;
        Ok(())
    })
}
fn lock(root: &Path, exclusive: bool) -> Result<Option<File>> {
    if exclusive {
        fs::create_dir_all(root)?;
    } else if !root.try_exists()? {
        return Ok(None);
    }
    let f = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(root.join(LOCK))?;
    if exclusive {
        f.lock()?;
    } else {
        f.lock_shared()?;
    }
    Ok(Some(f))
}

fn cursor_of(row: &Row) -> (u64, &str) {
    (row.published_ms, &row.id)
}
fn sort_index(rows: &mut [IndexEntry]) {
    rows.sort_unstable_by(|a, b| cursor_of(&b.row).cmp(&cursor_of(&a.row)));
}
fn write_index(root: &Path, rows: &[IndexEntry]) -> Result<()> {
    atomic(&root.join(INDEX), |out| {
        writeln!(out, "{INDEX_HEADER}\t{}", rows.len())?;
        for entry in rows {
            write!(out, "{}\t{}\t", entry.row.id, entry.row.published_ms)?;
            serde_json::to_writer(&mut *out, entry)?;
            out.write_all(b"\n")?;
        }
        Ok(())
    })
}
fn read_index(root: &Path) -> Result<Vec<IndexEntry>> {
    let mut lines = BufReader::new(File::open(root.join(INDEX))?).lines();
    let header = lines.next().transpose()?.context("missing index header")?;
    let (cols, count) = header.rsplit_once('\t').context("invalid index header")?;
    ensure!(cols == INDEX_HEADER, "invalid index header");
    let count = count.parse::<usize>().context("invalid index row count")?;
    let mut rows: Vec<IndexEntry> = vec![];
    let mut ids = HashSet::new();
    for line in lines {
        let line = line?;
        let mut cols = line.splitn(3, '\t');
        let (Some(id), Some(ms), Some(metadata)) = (cols.next(), cols.next(), cols.next()) else {
            bail!("invalid index row");
        };
        let e = IndexEntry::decode(metadata)?;
        ensure!(
            id_ok(id)
                && e.row.id == id
                && ms.parse::<u64>()? == e.row.published_ms
                && rows
                    .last()
                    .is_none_or(|p| cursor_of(&p.row) > cursor_of(&e.row))
                && ids.insert(id.to_owned()),
            "invalid index key"
        );
        rows.push(e);
    }
    ensure!(rows.len() == count, "index row count mismatch");
    Ok(rows)
}
fn rebuild(root: &Path) -> Result<Vec<IndexEntry>> {
    let mut rows = vec![];
    match fs::read_dir(root.join("a")) {
        Ok(entries) => {
            for entry in entries {
                let entry = entry?;
                if !entry.file_type()?.is_dir() {
                    continue;
                }
                let Some(id) = entry.file_name().into_string().ok().filter(|id| id_ok(id)) else {
                    continue;
                };
                let dir = entry.path();
                let m = match read_meta(&dir, &id) {
                    Ok(m) => m,
                    // A staged first publication may not have committed metadata yet.
                    Err(e)
                        if e.downcast_ref::<io::Error>()
                            .is_some_and(|e| e.kind() == io::ErrorKind::NotFound) =>
                    {
                        continue;
                    }
                    Err(e) => {
                        eprintln!(
                            "ade: warning: skipping {}: {e:#}",
                            dir.join("meta.json").display()
                        );
                        continue;
                    }
                };
                let mut entry = IndexEntry::from(&m);
                entry.row.open_pins = comments::Threads::read(&dir, &id)?.open_pins();
                rows.push(entry);
            }
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.into()),
    }
    sort_index(&mut rows);
    Ok(rows)
}
fn index(root: &Path) -> Result<Vec<IndexEntry>> {
    match fs::symlink_metadata(root.join(DIRTY)) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            if let Ok(rows) = read_index(root) {
                return Ok(rows);
            }
        }
        Err(e) => return Err(e.into()),
        Ok(_) => {}
    }
    rebuild(root)
}

fn mark_index_dirty(root: &Path) -> Result<()> {
    // Create a separate file, then replace the directory entry, never its target.
    atomic(&root.join(DIRTY), |_| Ok(()))
}
fn finish_index(root: &Path, rows: &[IndexEntry]) {
    // The record is already committed; leave the dirty marker so readers rebuild.
    if let Err(e) = write_index(root, rows).and_then(|()| Ok(fs::remove_file(root.join(DIRTY))?)) {
        eprintln!("ade: warning: record committed, index needs rebuild: {e:#}");
    }
}

fn older_revision(dir: &Path, latest: u64, source: &[u8]) -> Result<Option<u64>> {
    let mut versions = Vec::new();
    for entry in fs::read_dir(dir.join("v"))? {
        let entry = entry?;
        let Ok(version) = entry.file_name().to_string_lossy().parse::<u64>() else {
            continue;
        };
        if version < latest && entry.file_type()?.is_dir() {
            versions.push((version, entry.path().join(REPORT)));
        }
    }
    versions.sort_unstable_by_key(|(version, _)| std::cmp::Reverse(*version));
    for (version, file) in versions {
        if file.metadata()?.len() == source.len() as u64 && fs::read(file)? == source {
            return Ok(Some(version));
        }
    }
    Ok(None)
}

fn shell_arg(arg: &str) -> String {
    format!("'{}'", arg.replace('\'', "'\\''"))
}

fn shell_path(path: &Path) -> String {
    shell_arg(&path.to_string_lossy())
}

pub fn ade_invocation(root: &Path) -> String {
    // Before the first publish the store does not exist yet.
    let absolute = fs::canonicalize(root).or_else(|_| std::path::absolute(root));
    let absolute = absolute.unwrap_or_else(|_| root.to_owned());
    format!("ade --store {}", shell_path(&absolute))
}

/// `ade` alone when it already means this store in the caller's shell.
fn short_invocation(root: &Path) -> String {
    let default = std::env::var_os("HOME").map(|home| Path::new(&home).join(".local/share/ade"));
    if std::env::var_os("ADE_STORE").is_none() && default.as_deref() == Some(root) {
        "ade".into()
    } else {
        ade_invocation(root)
    }
}

fn recovery_fix(ade: &str, id: &str) -> String {
    let artifact = shell_arg(id);
    format!(
        "recovery=$(mktemp -d \"${{TMPDIR:-/tmp}}/ade-recovery.XXXXXX\") && {ade} read --to \"$recovery/report.ade.md\" -- {artifact} # after merging: {ade} publish -- \"$recovery/report.ade.md\""
    )
}

fn path_owner<'a>(rows: &'a [IndexEntry], path: &Path) -> Result<Option<&'a str>> {
    let mut owners = rows
        .iter()
        .filter(|e| e.source_path == path || e.draft_paths.iter().any(|p| p == path));
    let owner = owners.next().map(|e| e.row.id.as_str());
    ensure!(
        owners.next().is_none(),
        "draft path has more than one artifact: {}",
        path.display()
    );
    Ok(owner)
}

fn store_copy<'a>(root: &Path, input: &'a Path) -> Result<Option<(&'a str, u64)>> {
    let Ok(relative) = input.strip_prefix(root.join("a")) else {
        return Ok(None);
    };
    let parts: Vec<_> = relative.iter().collect();
    if let [id, v, n, file] = parts[..]
        && v == "v"
        && file == REPORT
        && let (Some(id), Some(n)) = (id.to_str(), n.to_str())
        && let Ok(version) = n.parse::<u64>()
        && version > 0
        && n == version.to_string()
    {
        return Ok(Some((id, version)));
    }
    bail!("cannot publish a draft from inside the store")
}

pub enum Publish {
    Written(Row, Vec<report::Diagnostic>),
    Unchanged(String, Vec<report::Diagnostic>),
    Rejected(Vec<report::Diagnostic>),
}

pub fn publish(
    root: &Path,
    input: &Path,
    id: Option<&str>,
    mut author: Author,
    model: Option<String>,
    new: bool,
) -> Result<Publish> {
    use drafts::{Merge, MergeContext, diagnostic};
    use report::Level::{Error, Warn};

    // Do not create a store for a rejected first publish. Re-read under the
    // exclusive lock once it exists so the merge and writeback share a snapshot.
    if !root.try_exists()? {
        let draft = drafts::Snapshot::read(input)?;
        let (_, ds) = report::parse(&draft.source);
        if ds.iter().any(|d| d.level == Error) {
            return Ok(Publish::Rejected(ds));
        }
    }
    let _lock = lock(root, true)?;
    let input = fs::canonicalize(input).with_context(|| format!("read {}", input.display()))?;
    let absolute_root = fs::canonicalize(root)?;
    let mut rows = index(root)?;
    if let Some((owner, base)) = store_copy(&absolute_root, &input)? {
        ensure!(
            id.is_none_or(|id| id == owner),
            "store revision belongs to artifact {owner}"
        );
        let dir = artifact(root, owner)?;
        let meta = read_meta(&dir, owner)?;
        ensure!(base <= meta.row.version, "v{base} is not published");
        inspect_revision(
            input.parent().unwrap(),
            (base == meta.row.version).then_some(meta.report_sha256.as_str()),
            false,
        )?;
        return Ok(Publish::Unchanged(owner.into(), vec![]));
    }
    let owner = path_owner(&rows, &input)?;
    if new && let Some(owner) = owner {
        // Running the same command twice is fine; another report is not.
        let latest = read_meta(&artifact(root, owner)?, owner)?;
        ensure!(
            digest(&fs::read(&input)?) == latest.report_sha256,
            "{} already belongs to artifact {owner}; fix: save another report under a new file name, or update that one with ade publish without --new",
            input.display()
        );
    }
    let fixed_id = id.or(owner);
    let id = fixed_id.map(str::to_owned).map_or_else(unique_id, Ok)?;
    let dir = artifact(root, &id)?;
    let prev = if fixed_id.is_some() {
        ensure!(
            dir.join("meta.json").try_exists()?,
            "unknown artifact: {id}"
        );
        Some(read_meta(&dir, &id)?)
    } else {
        None
    };
    let ade = format!("ade --store {}", shell_path(&absolute_root));
    let recovery = recovery_fix(&ade, &id);
    if let Some(owner) = owner.filter(|&owner| owner != id) {
        return Ok(Publish::Rejected(vec![diagnostic(
            1,
            Error,
            "stale-draft",
            format!("draft belongs to artifact {owner}, not {id}"),
            recovery,
        )]));
    }
    let draft = drafts::Snapshot::read(&input)?;
    let (mut doc, mut diagnostics) = report::parse(&draft.source);
    if diagnostics.iter().any(|d| d.level == Error) {
        return Ok(Publish::Rejected(diagnostics));
    }
    let mut merged = None;
    let mut unchanged = false;
    if let Some(latest) = &prev {
        let version = latest.row.version;
        if digest(draft.source.as_bytes()) == latest.report_sha256 {
            register_base(root, &mut rows, &dir, latest, &input)?;
            return Ok(Publish::Unchanged(id, diagnostics));
        }
        let base = match latest.drafts.get(&input).copied() {
            Some(base) => Some(base),
            None => older_revision(&dir, version, draft.source.as_bytes())?,
        };
        let Some(base) = base else {
            return Ok(Publish::Rejected(vec![diagnostic(
                1,
                Error,
                "stale-draft",
                format!("cannot identify a published base for this draft; latest is v{version}"),
                recovery,
            )]));
        };
        ensure!(
            (1..=version).contains(&base),
            "invalid base v{base} for latest v{version}"
        );
        if base < version {
            let context = MergeContext {
                base,
                latest: version,
                ade: &ade,
                id: &id,
                recovery: &recovery,
            };
            let versions = dir.join("v");
            let (base_source, base_doc, _) =
                inspect_revision(&versions.join(base.to_string()), None, false)?;
            let (latest_source, latest_doc, _) = inspect_revision(
                &revision_path(&dir, latest),
                Some(&latest.report_sha256),
                false,
            )?;
            let mut result = drafts::merge(
                (&base_source, &base_doc),
                (&draft.source, &doc),
                (&latest_source, &latest_doc),
                &context,
            )?;
            let matches_latest = |merge: &Merge| match merge {
                Merge::Ready { source, doc, .. } if source == &latest_source => {
                    // Identical source is insufficient if the merge reordered
                    // two blocks whose contents have since become identical.
                    doc.blocks()
                        .zip(latest_doc.blocks())
                        .all(|(candidate, current)| {
                            candidate.id.is_empty() || candidate.id == current.id
                        })
                }
                _ => false,
            };
            // A successful commit followed by failed writeback leaves the old
            // base in place. Accept a retry if merging against the preceding
            // version reproduces the current source and every retained ID.
            if version - 1 > base
                && !matches_latest(&result)
                && let Ok((before, before_doc, _)) =
                    inspect_revision(&versions.join((version - 1).to_string()), None, false)
                && let Ok(proven @ Merge::Ready { .. }) = drafts::merge(
                    (&base_source, &base_doc),
                    (&draft.source, &doc),
                    (&before, &before_doc),
                    &context,
                )
                && matches_latest(&proven)
            {
                result = proven;
            }
            unchanged = matches_latest(&result);
            match result {
                Merge::Rejected(ds) => return Ok(Publish::Rejected(ds)),
                Merge::Ready {
                    source,
                    doc: next,
                    diagnostics: ds,
                    imported,
                    inherited_images,
                } => {
                    doc = next;
                    diagnostics = ds;
                    merged = Some((source, imported, inherited_images));
                }
            }
        }
    }
    let source = merged
        .as_ref()
        .map_or(draft.source.as_str(), |m| m.0.as_str());
    let write_back = source != draft.source;
    let committed;
    let meta = if unchanged {
        prev.as_ref().unwrap()
    } else {
        if merged.is_some() {
            assign_new_block_ids(&mut doc)?;
        } else {
            let old = match &prev {
                Some(p) => load_block_map(&revision_path(&dir, p))?,
                None => BlockMap { blocks: vec![] },
            };
            carry_forward(&mut doc, old)?;
        }
        author.model = match (model, &prev) {
            (Some(model), _) => nonblank(Some(model)),
            (None, None) => author.model,
            (None, Some(previous)) => {
                let previous = &previous.row.author;
                // A missing identity cannot establish continuity, and a reused
                // terminal address is distinct when its creation time changed.
                if author
                    .key()
                    .is_some_and(|key| previous.key().as_ref() == Some(&key))
                {
                    previous.model.clone()
                } else {
                    None
                }
            }
        };
        let (meta, warnings) = publish_revision(
            root,
            &mut rows,
            Publication {
                id: id.clone(),
                source,
                doc: &doc,
                source_path: input.clone(),
                media_base: &input,
                author,
                prev: prev.as_ref(),
                patched_block: None,
                matched_draft: (!write_back).then_some(input.as_path()),
                inherited_images: merged.as_ref().map(|m| &m.2),
            },
        )?;
        diagnostics.extend(warnings);
        committed = meta;
        &committed
    };
    let version = meta.row.version;
    let mut synced = true;
    if write_back || unchanged {
        let result = (|| -> Result<()> {
            if write_back {
                // Avoid modifying a hardlink to an immutable revision of this artifact.
                draft.protect_revisions(&absolute_root)?;
                draft.write_back(&input, source)?;
            }
            register_base(root, &mut rows, &dir, meta, &input)
        })();
        if let Err(e) = result {
            synced = false;
            diagnostics.push(diagnostic(
                1,
                Warn,
                "draft-sync",
                format!(
                    "saved v{version} but did not synchronize draft {}: {e:#}",
                    input.display()
                ),
                recovery,
            ));
        }
    }
    if let Some((_, imported, _)) = &merged {
        let latest = prev.as_ref().unwrap().row.version;
        let status = if synced {
            format!("draft {} is now v{version}", input.display())
        } else {
            format!("merged text is saved in v{version}; the draft base did not advance")
        };
        diagnostics.push(diagnostic(
            1,
            Warn,
            "draft-merged",
            format!("merged {imported} unit(s) from v{latest}; {status}"),
            "re-read the saved text before editing again".into(),
        ));
    }
    if unchanged {
        Ok(Publish::Unchanged(id, diagnostics))
    } else {
        Ok(Publish::Written(meta.row.clone(), diagnostics))
    }
}

fn register_base(
    root: &Path,
    rows: &mut [IndexEntry],
    dir: &Path,
    m: &Meta,
    path: &Path,
) -> Result<()> {
    if m.drafts.get(path) == Some(&m.row.version) {
        return Ok(());
    }
    let mut m = m.clone();
    m.drafts.insert(path.to_owned(), m.row.version);
    mark_index_dirty(root)?;
    write_json(&dir.join("meta.json"), &m)?;
    if let Some(row) = rows.iter_mut().find(|entry| entry.row.id == m.row.id) {
        row.draft_paths = m.drafts.keys().cloned().collect();
        finish_index(root, rows);
    }
    Ok(())
}

struct Publication<'a> {
    id: String,
    source: &'a str,
    doc: &'a Document,
    source_path: PathBuf,
    media_base: &'a Path,
    author: Author,
    prev: Option<&'a Meta>,
    patched_block: Option<&'a str>,
    matched_draft: Option<&'a Path>,
    inherited_images: Option<&'a media::MergeImages>,
}

// Callers hold the store's exclusive lock from revision selection through publication.
fn publish_revision(
    root: &Path,
    rows: &mut Vec<IndexEntry>,
    p: Publication<'_>,
) -> Result<(Meta, Vec<report::Diagnostic>)> {
    let Publication {
        id,
        source,
        doc,
        source_path,
        media_base,
        author,
        prev,
        patched_block,
        matched_draft,
        inherited_images,
    } = p;
    let dir = artifact(root, &id)?;
    let versions = dir.join("v");
    fs::create_dir_all(&versions)?;
    let mut version = prev.map_or(1, |m| m.row.version.saturating_add(1));
    while versions.join(version.to_string()).try_exists()? {
        version = version.checked_add(1).context("version exhausted")?;
    }
    let published_ms = u64::try_from(jiff::Timestamp::now().as_millisecond())?;
    let open_pins = comments::Threads::read(&dir, &id)?.open_pins();
    let (media, warnings, assets) = media::publish(
        &dir,
        media_base,
        doc,
        prev.map(|m| (&m.media, m.source_path.as_path())),
        patched_block,
        inherited_images,
    )?;
    let row = Row {
        title: doc.header.title.clone(),
        published_ms: prev.map_or(published_ms, |m| {
            published_ms.max(m.row.published_ms.saturating_add(1))
        }),
        version,
        open_pins,
        id,
        author,
        status: doc.header.status.clone(),
        verdict: doc.header.verdict.clone(),
        ask: (doc.header.ask != "none").then(|| doc.header.ask.clone()),
        extra: (),
    };
    let mut drafts = prev.map_or_else(drafts::Bases::new, |m| m.drafts.clone());
    if let Some(path) = matched_draft {
        drafts.insert(path.to_owned(), version);
    }
    let meta = Meta {
        row,
        source_path,
        report_sha256: digest(source.as_bytes()),
        media,
        drafts,
    };
    // Commit an immutable version before pointing meta.json at it. If index publication
    // is interrupted, readers rebuild from canonical meta.json and comments.
    let staged = tempfile::tempdir_in(&versions)?;
    atomic(&staged.path().join(REPORT), |out| {
        out.write_all(source.as_bytes())?;
        Ok(())
    })?;
    let map = block_map(doc);
    write_json(&staged.path().join("blocks.json"), &map)?;
    write_json(&staged.path().join(face::FILE), &face::CachedFace::new(doc))?;
    assets.commit()?;
    fs::rename(staged.path(), versions.join(meta.row.version.to_string()))?;
    mark_index_dirty(root)?;
    write_json(&dir.join("meta.json"), &meta)?;
    let via = if patched_block.is_some() {
        log::Via::Patch
    } else {
        log::Via::Publish
    };
    if let Err(err) = log::version(&dir, &meta.row, prev, &map, via) {
        eprintln!(
            "ade: warn: log-write: could not record v{}: {err:#}",
            meta.row.version
        );
    }
    rows.retain(|e| e.row.id != meta.row.id);
    rows.push(IndexEntry::from(&meta));
    sort_index(rows);
    finish_index(root, rows);
    Ok((meta, warnings))
}

/// The list response decorates selected rows; persisted metadata never contains a face.
#[derive(Serialize)]
pub struct ListRow {
    #[serde(flatten)]
    pub row: Row,
    pub face: Face,
    pub unseen: bool,
}
fn list_row(root: &Path, row: Row) -> Result<ListRow> {
    let version = root
        .join("a")
        .join(&row.id)
        .join("v")
        .join(row.version.to_string());
    let face = read_json::<face::CachedFace>(&version.join(face::FILE))
        .ok()
        .and_then(face::CachedFace::current)
        .or_else(|| {
            read_revision(&version, None)
                .ok()
                .map(|(doc, _)| Face::from_document(&doc))
        })
        // An orphaned index entry may have lost its source as well; keep the card navigable.
        .unwrap_or_else(|| Face::header(&row.status, &row.title, &row.verdict, row.ask.as_deref()));
    let unseen = is_unseen(root, &row)?;
    Ok(ListRow { row, face, unseen })
}

#[derive(Serialize)]
pub struct Page {
    pub rows: Vec<ListRow>,
    pub next: Option<String>,
    pub total: usize,
}
#[derive(Serialize)]
pub struct Initial {
    pub live: Vec<ListRow>,
    pub ended: Page,
}
#[derive(Serialize)]
#[serde(untagged)]
pub enum List {
    Initial(Initial),
    After(Page),
}

/// One line per report for an agent looking for an ID; `--json` has the rest.
impl std::fmt::Display for List {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        let (live, page) = match self {
            Self::Initial(list) => (list.live.as_slice(), &list.ended),
            Self::After(page) => (&[][..], page),
        };
        for ListRow { row, .. } in live.iter().chain(&page.rows) {
            write!(f, "{} | {} | {}", row.id, row.status, row.title)?;
            if let Some(ask) = &row.ask {
                write!(f, " | {ask}")?;
            }
            writeln!(f)?;
        }
        if let Some(next) = &page.next {
            writeln!(f, "more: --after {next}")?;
        }
        Ok(())
    }
}

pub fn list(
    root: &Path,
    live: &str,
    scope: Option<&Path>,
    filter: Option<&str>,
    my_turn: bool,
    limit: usize,
    after: Option<&str>,
) -> Result<List> {
    ensure!(limit > 0, "--limit must be at least 1");
    let cursor = after
        .map(|s| -> Result<(u64, &str)> {
            let (ms, id) = s
                .split_once(',')
                .context("--after must be <published_ms>,<id>")?;
            ensure!(id_ok(id), "invalid cursor id");
            Ok((ms.parse().context("invalid cursor timestamp")?, id))
        })
        .transpose()?;
    let _lock = lock(root, false)?;
    let entries = if _lock.is_some() {
        index(root)?
    } else {
        vec![]
    };
    let live_keys: HashSet<_> = live.split(',').filter(|s| !s.is_empty()).collect();
    let mut live_rows = vec![];
    let mut page = Page {
        rows: vec![],
        next: None,
        total: 0,
    };
    let mut more = false;
    let query = filter.map(|s| s.trim().to_lowercase());
    for e in entries {
        let row = e.row;
        if scope.is_some_and(|s| {
            row.author
                .cwd
                .as_ref()
                .is_none_or(|cwd| !cwd.starts_with(s))
        }) {
            continue;
        }
        if let Some(q) = &query {
            let mut values = [
                Some(row.title.as_str()),
                row.author.name.as_deref(),
                row.author.app.as_deref(),
                row.author.model.as_deref(),
            ]
            .into_iter()
            .flatten();
            if !values.any(|s| s.to_lowercase().contains(q)) {
                continue;
            }
        }
        if my_turn
            && row.status != "needs-decision"
            && row.ask.as_deref().is_none_or(|ask| ask.trim().is_empty())
        {
            continue;
        }
        if !my_turn
            && row
                .author
                .key()
                .is_some_and(|k| live_keys.contains(k.as_str()))
        {
            if cursor.is_none() {
                live_rows.push(list_row(root, row)?);
            }
            continue;
        }
        page.total += 1;
        if cursor.is_some_and(|c| cursor_of(&row) >= c) {
            continue;
        }
        if page.rows.len() < limit {
            page.rows.push(list_row(root, row)?);
        } else {
            more = true;
        }
    }
    if more {
        page.next = page
            .rows
            .last()
            .map(|entry| format!("{},{}", entry.row.published_ms, entry.row.id));
    }
    Ok(if cursor.is_none() {
        List::Initial(Initial {
            live: live_rows,
            ended: page,
        })
    } else {
        List::After(page)
    })
}

pub fn view(root: &Path, id: &str, cache: Option<&Path>) -> Result<wire::View> {
    let dir = artifact(root, id)?;
    let _lock = lock(root, false)?;
    let m = read_meta(&dir, id)?;
    let (doc, diagnostics) = read_revision(&revision_path(&dir, &m), Some(&m.report_sha256))?;
    let threads = comments::Threads::read(&dir, id)?;
    let history = log::history(&dir, &m.row, doc.blocks().map(|b| b.id.as_str()).collect());
    let mut view = wire::view(m.row.clone(), &doc, &m.media, &dir, cache, diagnostics);
    view.history = history;
    view.form = form::view_state(&dir, &doc);
    view.decisions = comments::decision::view(root, &m.row, &doc, &threads, view.form.as_ref())?;
    (view.pins, view.feedback) = threads.view(&dir, &doc, m.row.version);
    Ok(view)
}

pub fn asset_path(root: &Path, id: &str, name: &str) -> Result<PathBuf> {
    ensure!(media::asset_name(name), "invalid asset name: {name}");
    let _lock = lock(root, false)?;
    let dir = artifact(&fs::canonicalize(root)?, id)?;
    read_meta(&dir, id)?;
    let assets = dir.join("assets");
    let path = assets.join(name);
    ensure!(
        regular_file(&path) && fs::canonicalize(&assets)? == assets,
        "not an asset of artifact {id}: {name}"
    );
    Ok(path)
}

fn read_revision(
    version: &Path,
    checksum: Option<&str>,
) -> Result<(Document, Vec<report::Diagnostic>)> {
    let (_, doc, diagnostics) = open_revision(version, checksum)?;
    Ok((doc, diagnostics))
}

fn open_revision(
    version: &Path,
    checksum: Option<&str>,
) -> Result<(String, Document, Vec<report::Diagnostic>)> {
    inspect_revision(version, checksum, true)
}

fn inspect_revision(
    version: &Path,
    checksum: Option<&str>,
    persist_repairs: bool,
) -> Result<(String, Document, Vec<report::Diagnostic>)> {
    let source = fs::read_to_string(version.join(REPORT))?;
    ensure!(
        checksum.is_none_or(|sha| digest(source.as_bytes()) == sha),
        "report differs from the published revision; publish it again"
    );
    let (mut doc, diagnostics) = report::parse_published(&source);
    ensure!(
        !diagnostics.iter().any(|d| d.level == report::Level::Error),
        "stored report failed the gate; run ade check on its source"
    );
    let saved = block_map_on_disk(version, persist_repairs)?;
    ensure!(
        doc.blocks().count() == saved.blocks.len(),
        "block map differs from the report; publish it again"
    );
    for (block, b) in doc.blocks_mut().zip(saved.blocks) {
        ensure!(
            block.range == b.range
                && block.bytes.end <= source.len()
                && b.sha256 == fingerprint(block),
            "block map differs from the report; publish it again"
        );
        block.id = b.id;
    }
    Ok((source, doc, diagnostics))
}

pub fn seen(root: &Path, id: &str, observed: u64) -> Result<()> {
    let dir = artifact(root, id)?;
    let _lock = lock(root, true)?;
    let m = read_meta(&dir, id)?;
    let local = root.join(".local/seen");
    fs::create_dir_all(&local)?;
    write_json(&local.join(id), &observed.min(m.row.version))
}

fn is_unseen(root: &Path, row: &Row) -> Result<bool> {
    let path = root.join(".local/seen").join(&row.id);
    match read_json::<u64>(&path) {
        Ok(version) => Ok(version != row.version),
        Err(e)
            if e.downcast_ref::<io::Error>()
                .is_some_and(|e| e.kind() == io::ErrorKind::NotFound) =>
        {
            Ok(true)
        }
        Err(e) => Err(e),
    }
}

pub fn count_unseen(root: &Path) -> Result<usize> {
    let Some(_lock) = lock(root, false)? else {
        return Ok(0);
    };
    let mut count = 0;
    for e in index(root)? {
        if is_unseen(root, &e.row)? {
            count += 1;
        }
    }
    Ok(count)
}

pub fn read(root: &Path, id: &str, block: Option<&str>) -> Result<String> {
    let dir = artifact(root, id)?;
    let _lock = lock(root, false)?;
    let m = read_meta(&dir, id)?;
    let (source, doc, _) = open_revision(&revision_path(&dir, &m), Some(&m.report_sha256))?;
    Ok(match block {
        Some(id) => format!("{}\n", find_block(&doc, id)?.source),
        None => source,
    })
}

pub fn read_to(root: &Path, id: &str, target: &Path) -> Result<PathBuf> {
    let dir = artifact(root, id)?;
    let _lock = lock(root, true)?;
    let meta = read_meta(&dir, id)?;
    let (source, _, _) = open_revision(&revision_path(&dir, &meta), Some(&meta.report_sha256))?;
    let parent = target
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let parent = fs::canonicalize(parent)?;
    let path = parent.join(target.file_name().context("draft path needs a file name")?);
    ensure!(
        !path.starts_with(fs::canonicalize(root)?.join("a")),
        "cannot create a draft inside the store"
    );
    let mut rows = index(root)?;
    ensure!(
        path_owner(&rows, &path)?.is_none_or(|owner| owner == id),
        "draft path belongs to another artifact"
    );
    let mut staged = tempfile::NamedTempFile::new_in(&parent)?;
    staged.write_all(source.as_bytes())?;
    staged.as_file().sync_all()?;
    staged
        .persist_noclobber(&path)
        .with_context(|| format!("create new draft {}", path.display()))?;
    register_base(root, &mut rows, &dir, &meta, &path)?;
    Ok(path)
}

pub fn outline(root: &Path, id: &str) -> Result<String> {
    use std::fmt::Write as _;
    let dir = artifact(root, id)?;
    let _lock = lock(root, false)?;
    let m = read_meta(&dir, id)?;
    let (doc, _) = read_revision(&revision_path(&dir, &m), Some(&m.report_sha256))?;
    let mut out = doc.header.lines();
    for section in &doc.sections {
        if let Some(title) = &section.title {
            writeln!(out, "\n## {title}").unwrap();
        }
        for b in &section.blocks {
            writeln!(out, "{} {}", b.id, b.data.kind()).unwrap();
        }
    }
    Ok(out)
}

pub enum Patch {
    Rejected(Vec<report::Diagnostic>),
    Published(Row, Vec<report::Diagnostic>),
}

pub fn patch(
    root: &Path,
    id: &str,
    target: &str,
    observed: u64,
    replacement: &str,
    reply: Option<&(String, String)>,
) -> Result<Patch> {
    let dir = artifact(root, id)?;
    let _lock = lock(root, true)?;
    if let Some((thread, body)) = reply {
        comments::check_reply(&dir, id, thread, body)?;
    }
    let m = read_meta(&dir, id)?;
    let (old_source, before, _) = open_revision(&revision_path(&dir, &m), Some(&m.report_sha256))?;
    let block = find_block(&before, target)?;
    if observed != m.row.version {
        ensure!(
            observed < m.row.version,
            "unknown version v{observed}; current version is v{}",
            m.row.version
        );
        let version = dir.join("v").join(observed.to_string());
        let (observed_doc, _) = read_revision(&version, None)
            .with_context(|| format!("cannot read observed version v{observed}"))?;
        ensure!(
            find_block(&observed_doc, target).is_ok_and(|old| old.source == block.source),
            "stale patch: block {target} changed since v{observed}; re-read it at v{} before editing",
            m.row.version,
        );
    }
    let mut source = old_source.clone();
    let old_bytes = block.bytes.clone();
    let replacement = replacement.trim_end_matches(['\r', '\n']);
    let new_bytes = old_bytes.start..old_bytes.start + replacement.len();
    source.replace_range(old_bytes.clone(), replacement);
    let (mut after, mut diagnostics) = report::parse(&source);
    if diagnostics.iter().any(|d| d.level == report::Level::Error) {
        report::patch_diagnostics(block.line, replacement, &mut diagnostics);
        return Ok(Patch::Rejected(diagnostics));
    }
    // Reparse the whole document: a locally inserted fence, heading or line break
    // can absorb or split a neighboring block even though its bytes are unchanged.
    let expected_bytes = |b: &Block| {
        if b.id == target {
            new_bytes.clone()
        } else if b.bytes.start >= old_bytes.end {
            (b.bytes.start - old_bytes.end + new_bytes.end)
                ..(b.bytes.end - old_bytes.end + new_bytes.end)
        } else {
            b.bytes.clone()
        }
    };
    let isolated = before.sections.len() == after.sections.len()
        && before
            .sections
            .iter()
            .zip(&after.sections)
            .all(|(old, new)| {
                old.title == new.title
                    && old.level == new.level
                    && old.blocks.len() == new.blocks.len()
                    && old.blocks.iter().zip(&new.blocks).all(|(a, b)| {
                        expected_bytes(a) == b.bytes
                            && (a.id == target || a.data.kind() == b.data.kind())
                    })
            });
    ensure!(
        isolated,
        "patch must replace exactly one block without changing any other block or heading"
    );
    for (old, new) in before.blocks().zip(after.blocks_mut()) {
        if old.id == target && old.data.kind() != new.data.kind() {
            let kind = old.data.kind();
            if matches!(
                kind,
                "stats" | "trace" | "compare" | "decision" | "todo" | "states" | "figure"
            ) {
                bail!(
                    "patch must keep block kind {kind}; include the ::{kind} fence and its closing ::"
                );
            }
            bail!(
                "patch must keep block kind {kind}; use the same Markdown structure as the original block"
            );
        }
        new.id = old.id.clone();
    }
    let (meta, warnings) = publish_revision(
        root,
        &mut index(root)?,
        Publication {
            id: id.into(),
            source: &source,
            doc: &after,
            source_path: m.source_path.clone(),
            media_base: &m.source_path,
            author: m.row.author.clone(),
            prev: Some(&m),
            patched_block: Some(target),
            matched_draft: None,
            inherited_images: None,
        },
    )?;
    diagnostics.extend(warnings);
    report::patch_diagnostics(block.line, replacement, &mut diagnostics);
    Ok(Patch::Published(meta.row, diagnostics))
}

pub(super) fn regular_file(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| m.is_file())
}

pub(super) fn put_asset(path: &Path, content: &[u8]) -> Result<()> {
    put_asset_from(path, content)
}

pub(super) fn put_asset_from(path: &Path, mut content: impl Read) -> Result<()> {
    if regular_file(path) {
        return Ok(());
    }
    fs::create_dir_all(path.parent().context("asset has no parent")?)?;
    atomic(path, |out| {
        io::copy(&mut content, out)?;
        Ok(())
    })
}

pub(super) fn asset_key(bytes: &[u8]) -> String {
    digest(bytes)
}

#[cfg(test)]
mod tests;
