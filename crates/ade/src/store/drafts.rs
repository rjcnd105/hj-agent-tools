use super::*;
use crate::model::BlockData;
use std::{
    hash::Hash,
    io::{Read, Seek},
};

pub(super) type Bases = std::collections::BTreeMap<PathBuf, u64>;

/// The artifact that already publishes from `path`, even when the file is gone.
pub fn draft_owner(root: &Path, path: &Path) -> Result<Option<String>> {
    if !root.try_exists()? {
        return Ok(None);
    }
    // The index holds canonical paths. The folder can be gone as well, so
    // resolve the part that still exists and keep the rest as written.
    let path = std::path::absolute(path)?;
    let canonical = path
        .ancestors()
        .find_map(|up| Some(fs::canonicalize(up).ok()?.join(path.strip_prefix(up).ok()?)));
    let _lock = lock(root, false)?;
    let rows = index(root)?;
    Ok(path_owner(&rows, &canonical.unwrap_or(path))?.map(str::to_owned))
}

/// The command that publishes a fact-checked draft under its writer's name.
pub fn publish_line(root: &Path, draft: &Path, model: &str) -> String {
    let path = fs::canonicalize(draft).unwrap_or_else(|_| draft.to_owned());
    format!(
        "Publish: {} publish --new --model {} -- {}",
        short_invocation(root),
        shell_arg(model),
        shell_path(&path)
    )
}

pub(super) struct Snapshot {
    pub source: String,
    metadata: fs::Metadata,
}

impl Snapshot {
    pub fn read(path: &Path) -> Result<Self> {
        let mut file = File::open(path).with_context(|| format!("read {}", path.display()))?;
        let metadata = file.metadata()?;
        ensure!(metadata.is_file(), "draft is not a regular file");
        let mut source = String::new();
        file.read_to_string(&mut source)?;
        Ok(Self { source, metadata })
    }

    pub fn protect_revisions(&self, root: &Path) -> Result<()> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if self.metadata.nlink() > 1 {
                for entry in fs::read_dir(root.join("a"))? {
                    let entry = entry?;
                    if !entry.file_type()?.is_dir() {
                        continue;
                    }
                    let versions = entry.path().join("v");
                    if !versions.try_exists()? {
                        continue;
                    }
                    for rev in fs::read_dir(versions)? {
                        let rev = rev?;
                        if !rev.file_type()?.is_dir() {
                            continue;
                        }
                        let file = rev.path().join(REPORT);
                        if let Ok(meta) = fs::symlink_metadata(file) {
                            ensure!(
                                !same_inode(&meta, &self.metadata),
                                "draft is hardlinked to an immutable store revision"
                            );
                        }
                    }
                }
            }
        }
        let _ = root;
        Ok(())
    }

    pub fn write_back(&self, path: &Path, merged: &str) -> Result<()> {
        // Do not truncate on open, and do not replace the directory entry:
        // the editor may have a writable handle or hardlink to this inode.
        let path_is_current = || -> Result<bool> {
            let meta = fs::symlink_metadata(path)?;
            Ok(meta.is_file()
                && same_inode(&meta, &self.metadata)
                && fs::canonicalize(path)? == path)
        };
        ensure!(
            path_is_current()?,
            "draft was replaced after publish read it"
        );
        let mut file = OpenOptions::new().read(true).write(true).open(path)?;
        let meta = file.metadata()?;
        ensure!(same_inode(&meta, &self.metadata), "draft inode changed");
        ensure!(!meta.permissions().readonly(), "draft is read-only");
        let mut now = Vec::new();
        file.read_to_end(&mut now)?;
        ensure!(
            now == self.source.as_bytes() && path_is_current()?,
            "draft changed after publish read it"
        );
        file.rewind()?;
        file.write_all(merged.as_bytes())?;
        file.set_len(merged.len() as u64)?;
        file.sync_all()?;
        Ok(())
    }
}

#[cfg(unix)]
fn same_inode(a: &fs::Metadata, b: &fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    a.dev() == b.dev() && a.ino() == b.ino()
}

#[cfg(not(unix))]
fn same_inode(_: &fs::Metadata, _: &fs::Metadata) -> bool {
    false
}

#[cfg(all(test, unix))]
#[test]
fn writeback_refuses_changed_bytes_and_an_identical_replacement_inode() {
    let temp = tempfile::tempdir().unwrap();
    let dir = fs::canonicalize(temp.path()).unwrap();
    let path = dir.join("draft.ade.md");
    fs::write(&path, "base").unwrap();
    let snapshot = Snapshot::read(&path).unwrap();
    fs::write(&path, "edit").unwrap();
    assert!(snapshot.write_back(&path, "merged").is_err());
    assert_eq!(fs::read_to_string(&path).unwrap(), "edit");

    fs::rename(&path, dir.join("original.ade.md")).unwrap();
    fs::write(&path, "base").unwrap();
    assert!(snapshot.write_back(&path, "merged").is_err());
    assert_eq!(fs::read_to_string(&path).unwrap(), "base");
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
enum Key {
    Header(String),
    Heading(String),
    Block(String),
}

struct Unit<'a> {
    key: Key,
    bytes: &'a str,
    line: usize,
    name: Option<String>,
    id: Option<&'a str>,
    heading: Option<&'a str>,
    owner: usize,
    image: bool,
}

fn normalized(raw: &str) -> String {
    let mut lf = raw.replace("\r\n", "\n").replace('\r', "\n");
    while let Some(last) = lf.rsplit('\n').next().filter(|line| line.trim().is_empty()) {
        if lf.is_empty() {
            break;
        }
        lf.truncate(lf.len().saturating_sub(last.len() + 1));
    }
    lf
}

fn units<'a>(source: &'a str, doc: &'a Document) -> Vec<Unit<'a>> {
    let mut parts = vec![(
        0,
        Unit {
            key: Key::Header(String::new()),
            bytes: "",
            line: 1,
            name: Some("header".into()),
            id: None,
            heading: None,
            owner: 0,
            image: false,
        },
    )];
    for section in &doc.sections {
        let owner = section.title.as_ref().map_or(0, |_| parts.len());
        if let Some(title) = section.title.as_deref() {
            parts.push((
                section.byte,
                Unit {
                    key: Key::Heading(String::new()),
                    bytes: "",
                    line: section.line,
                    name: Some(format!("heading {title:?}")),
                    id: None,
                    heading: Some(title),
                    owner,
                    image: false,
                },
            ));
        }
        for b in &section.blocks {
            parts.push((
                b.bytes.start,
                Unit {
                    key: Key::Block(fingerprint(b)),
                    bytes: "",
                    line: b.line,
                    name: None,
                    id: Some(&b.id),
                    heading: b.heading.as_deref(),
                    owner,
                    image: matches!(b.data, BlockData::Image { .. }),
                },
            ));
        }
    }
    let mut end = source.len();
    for (start, part) in parts.iter_mut().rev() {
        part.bytes = &source[*start..end];
        match &mut part.key {
            Key::Header(key) | Key::Heading(key) => *key = normalized(part.bytes),
            Key::Block(_) => {}
        }
        end = *start;
    }
    parts.into_iter().map(|(_, part)| part).collect()
}

// Reconcile each side with the base before deciding whether it changed
// structure. The two tables contain a partial bijection, never two matches
// for the same unit.
struct Matches {
    base: Vec<Option<usize>>,
    side: Vec<Option<usize>>,
}

impl Matches {
    fn pair(&mut self, base: usize, side: usize) {
        debug_assert!(self.base[base].is_none() && self.side[side].is_none());
        self.base[base] = Some(side);
        self.side[side] = Some(base);
    }

    fn groups<K: Eq + Hash>(
        &mut self,
        base: impl Iterator<Item = (usize, K)>,
        side: impl Iterator<Item = (usize, K)>,
        ordinal: bool,
    ) -> std::result::Result<(), usize> {
        let mut left: HashMap<_, Vec<_>> = HashMap::new();
        let mut right: HashMap<_, Vec<_>> = HashMap::new();
        for (i, key) in base.filter(|(i, _)| self.base[*i].is_none()) {
            left.entry(key).or_default().push(i);
        }
        for (i, key) in side.filter(|(i, _)| self.side[*i].is_none()) {
            right.entry(key).or_default().push(i);
        }
        let mut ambiguous: Option<usize> = None;
        for (key, indices) in right {
            if let Some(old) = left.remove(&key) {
                if old.len() == indices.len() && (ordinal || old.len() == 1) {
                    for (i, j) in old.into_iter().zip(indices) {
                        self.pair(i, j);
                    }
                } else {
                    ambiguous = Some(ambiguous.map_or(indices[0], |i| i.min(indices[0])));
                }
            }
        }
        ambiguous.map_or(Ok(()), Err)
    }

    // An edited unit with no exact text match has only its ordinal between
    // the same surviving neighbors in the same section. Never consume a
    // different number of old and new units as position-based edits.
    fn slots(
        &mut self,
        base: &[Unit<'_>],
        side: &[Unit<'_>],
        headings: bool,
    ) -> std::result::Result<(), usize> {
        type Gap = (usize, Option<usize>, Option<usize>);
        let gaps = |units: &[Unit<'_>], map: &[Option<usize>], base_side: bool| {
            let indices = || {
                units.iter().enumerate().filter_map(|(i, u)| {
                    let owner = match (&u.key, headings) {
                        (Key::Heading(_), true) => Some(0),
                        (Key::Block(_), false) if base_side => Some(u.owner),
                        (Key::Block(_), false) => map[u.owner],
                        _ => None,
                    }?;
                    if !headings && let Some(j) = map[i] {
                        let (b, s) = if base_side { (i, j) } else { (j, i) };
                        // A block moved across sections is not an ordinal
                        // anchor for inferring changes inside either section.
                        if self.side[side[s].owner] != Some(base[b].owner) {
                            return None;
                        }
                    }
                    Some((i, owner))
                })
            };
            let mut next = HashMap::new();
            let mut right = vec![None; units.len()];
            for (i, owner) in indices().rev() {
                if let Some(j) = map[i] {
                    next.insert(owner, if base_side { i } else { j });
                } else {
                    right[i] = next.get(&owner).copied();
                }
            }
            let mut previous = HashMap::new();
            let mut result: Vec<(usize, Gap)> = Vec::new();
            for (i, owner) in indices() {
                if let Some(j) = map[i] {
                    previous.insert(owner, if base_side { i } else { j });
                } else {
                    result.push((i, (owner, previous.get(&owner).copied(), right[i])));
                }
            }
            result
        };
        let old = gaps(base, &self.base, true);
        let new = gaps(side, &self.side, false);
        self.groups(old.into_iter(), new.into_iter(), true)
    }
}

fn reconcile(base: &[Unit<'_>], side: &[Unit<'_>]) -> std::result::Result<Matches, usize> {
    let mut m = Matches {
        base: vec![None; base.len()],
        side: vec![None; side.len()],
    };
    m.pair(0, 0);
    fn ids<'a>(units: &'a [Unit<'_>]) -> impl Iterator<Item = (usize, &'a str)> {
        units
            .iter()
            .enumerate()
            .filter_map(|(i, u)| u.id.filter(|id| !id.is_empty()).map(|id| (i, id)))
    }
    fn keys<'a>(units: &'a [Unit<'_>], headings: bool) -> impl Iterator<Item = (usize, &'a Key)> {
        units
            .iter()
            .enumerate()
            .filter(move |(_, u)| match u.key {
                Key::Header(_) => false,
                Key::Heading(_) => headings,
                Key::Block(_) => !headings,
            })
            .map(|(i, u)| (i, &u.key))
    }
    // The latest revision's stored IDs disambiguate patches of identical
    // bodies. A parsed working draft has no IDs.
    m.groups(ids(base), ids(side), false)?;
    m.groups(keys(base, true), keys(side, true), true)?;
    m.slots(base, side, true)?;
    let old = base
        .iter()
        .enumerate()
        .filter(|(_, u)| matches!(u.key, Key::Block(_)))
        .map(|(i, u)| (i, (u.owner, &u.key)));
    let owners = &m.side;
    let new = side
        .iter()
        .enumerate()
        .filter(|(_, u)| matches!(u.key, Key::Block(_)))
        .filter_map(|(i, u)| owners[u.owner].map(|o| (i, (o, &u.key))))
        .collect::<Vec<_>>();
    // Equal duplicates under the same heading have a usable ordinal.
    // A different count is ambiguous unless IDs already resolved it.
    m.groups(old, new.into_iter(), true)?;
    // An unchanged body can move to another section if its identity is unique.
    m.groups(keys(base, false), keys(side, false), false)?;
    m.slots(base, side, false)?;
    Ok(m)
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Identity<'a> {
    Base(usize),
    New(&'a Key, usize),
}

#[derive(Clone, Copy)]
struct Entry<'a> {
    identity: Identity<'a>,
    owner: Identity<'a>,
    unit: &'a Unit<'a>,
}

fn layout<'a>(units: &'a [Unit<'a>], base: impl Iterator<Item = Option<usize>>) -> Vec<Entry<'a>> {
    let mut seen = HashMap::new();
    let mut result: Vec<Entry<'a>> = Vec::with_capacity(units.len());
    for (i, (unit, base)) in units.iter().zip(base).enumerate() {
        let identity = base.map(Identity::Base).unwrap_or_else(|| {
            let ordinal = seen.entry(&unit.key).or_insert(0);
            let identity = Identity::New(&unit.key, *ordinal);
            *ordinal += 1;
            identity
        });
        let owner = if unit.owner == i {
            identity
        } else {
            result[unit.owner].identity
        };
        result.push(Entry {
            identity,
            owner,
            unit,
        });
    }
    result
}

type Slot<'a> = (Identity<'a>, Identity<'a>);

impl<'a> Entry<'a> {
    fn slot(&self) -> Slot<'a> {
        (self.identity, self.owner)
    }
}

struct Selected<'a> {
    slot: Slot<'a>,
    unit: &'a Unit<'a>,
    latest_id: Option<&'a str>,
    image_origin: Option<media::MergeImage>,
}

struct Plan<'a> {
    units: Vec<Selected<'a>>,
    imported: usize,
}

enum Conflict<'a> {
    Structure(&'a Unit<'a>, Option<&'a Unit<'a>>),
    Content(&'a Unit<'a>, &'a Unit<'a>),
    Deleted(&'a Unit<'a>, bool),
}

fn plan<'a>(
    base: &[Entry<'a>],
    draft: &[Entry<'a>],
    latest: &[Entry<'a>],
) -> std::result::Result<Plan<'a>, Conflict<'a>> {
    let same =
        |a: &[Entry<'_>], b: &[Entry<'_>]| a.iter().map(Entry::slot).eq(b.iter().map(Entry::slot));
    let local_structure = !same(base, draft);
    let latest_structure = !same(base, latest);
    let local: HashMap<_, _> = draft.iter().map(|e| (e.identity, e)).collect();
    let remote: HashMap<_, _> = latest.iter().map(|e| (e.identity, e)).collect();
    if local_structure && latest_structure && !same(draft, latest) {
        // Prefer an added/deleted unit for the diagnostic; a first positional
        // mismatch can be a heading merely shifted by the real conflict.
        let addition = |side: &[Entry<'a>]| {
            side.iter()
                .find(|e| matches!(e.identity, Identity::New(..)))
                .map(|e| e.unit)
        };
        let missing = |side: &HashMap<Identity<'a>, &Entry<'a>>| {
            base.iter()
                .find(|e| !side.contains_key(&e.identity))
                .map(|e| e.unit)
        };
        let mismatch = draft.iter().zip(latest).find(|(a, b)| a.slot() != b.slot());
        let local = addition(draft)
            .or_else(|| missing(&local))
            .or_else(|| mismatch.map(|(a, _)| a.unit))
            .unwrap_or(draft[0].unit);
        let remote = addition(latest)
            .or_else(|| missing(&remote))
            .or_else(|| mismatch.map(|(_, b)| b.unit));
        return Err(Conflict::Structure(local, remote));
    }

    let from_latest = latest_structure && !local_structure;
    let skeleton = if from_latest { latest } else { draft };
    let mut deleted_by_latest = 0;
    for entry in base {
        match (local.get(&entry.identity), remote.get(&entry.identity)) {
            (Some(a), None) if a.unit.key != entry.unit.key => {
                return Err(Conflict::Deleted(a.unit, true));
            }
            (None, Some(b)) if b.unit.key != entry.unit.key => {
                return Err(Conflict::Deleted(b.unit, false));
            }
            _ => {}
        }
        deleted_by_latest += usize::from(from_latest && !remote.contains_key(&entry.identity));
    }

    let mut reordered = HashSet::new();
    if from_latest {
        let before = base.iter().filter(|e| remote.contains_key(&e.identity));
        let after = latest
            .iter()
            .filter(|e| matches!(e.identity, Identity::Base(_)));
        reordered.extend(
            before
                .zip(after)
                .filter(|(a, b)| a.slot() != b.slot())
                .map(|(_, b)| b.identity),
        );
    }
    let mut imported = deleted_by_latest;
    let mut units = Vec::with_capacity(skeleton.len());
    for slot in skeleton {
        let (unit, latest) = match (local.get(&slot.identity), remote.get(&slot.identity)) {
            (Some(a), Some(b)) if a.unit.key == b.unit.key => (a.unit, false),
            (Some(a), Some(b)) => {
                let Identity::Base(i) = slot.identity else {
                    unreachable!("new identity includes its key")
                };
                if a.unit.key == base[i].unit.key {
                    (b.unit, true)
                } else if b.unit.key == base[i].unit.key {
                    (a.unit, false)
                } else {
                    return Err(Conflict::Content(a.unit, b.unit));
                }
            }
            (Some(a), None) => (a.unit, false),
            (None, Some(b)) => (b.unit, true),
            (None, None) => unreachable!("selected unit belongs to one side"),
        };
        imported += usize::from(latest || reordered.contains(&slot.identity));
        // Identity follows the reconciled slot, including locally edited
        // blocks. Asset reuse, unlike ID reuse, requires unchanged content.
        let latest_entry = remote.get(&slot.identity);
        let latest_id = latest_entry
            .and_then(|entry| entry.unit.id)
            .filter(|id| !id.is_empty());
        let image_origin = if unit.image
            && latest_id.is_some()
            && latest_entry.is_some_and(|entry| entry.unit.key == unit.key)
        {
            Some(if latest {
                media::MergeImage::Imported
            } else {
                media::MergeImage::Unchanged
            })
        } else {
            None
        };
        units.push(Selected {
            slot: slot.slot(),
            unit,
            latest_id,
            image_origin,
        });
    }
    Ok(Plan { units, imported })
}

pub(super) enum Merge {
    Rejected(Vec<report::Diagnostic>),
    Ready {
        source: String,
        doc: Document,
        diagnostics: Vec<report::Diagnostic>,
        imported: usize,
        inherited_images: media::MergeImages,
    },
}

pub(super) struct MergeContext<'a> {
    pub base: u64,
    pub latest: u64,
    pub ade: &'a str,
    pub id: &'a str,
    pub recovery: &'a str,
}

impl MergeContext<'_> {
    fn unit_name(&self, unit: &Unit<'_>) -> String {
        let name = unit.name.clone().unwrap_or_else(|| {
            let first = unit.bytes.lines().next().unwrap_or("");
            unit.id.filter(|id| !id.is_empty()).map_or_else(
                || format!("block {first:?}"),
                |id| format!("block {id} ({first:?})"),
            )
        });
        if matches!(unit.key, Key::Block(_)) {
            format!(
                "{name} under {}",
                unit.heading
                    .map_or("the preamble".into(), |heading| format!("{heading:?}"))
            )
        } else {
            name
        }
    }

    fn conflict(&self, conflict: Conflict<'_>) -> report::Diagnostic {
        let (unit, latest, reason) = match conflict {
            Conflict::Content(local, latest) => (
                local,
                Some(latest),
                format!(
                    "{} changed in both the draft and v{} (base v{})",
                    self.unit_name(latest),
                    self.latest,
                    self.base
                ),
            ),
            Conflict::Deleted(unit, by_latest) => {
                let side = if by_latest {
                    format!("v{}", self.latest)
                } else {
                    "the draft".into()
                };
                (
                    unit,
                    (!by_latest).then_some(unit),
                    format!(
                        "{side} deleted {} edited on the other side (base v{})",
                        self.unit_name(unit),
                        self.base
                    ),
                )
            }
            Conflict::Structure(local, latest) => {
                let right =
                    latest.map_or_else(|| "another structure".into(), |unit| self.unit_name(unit));
                (
                    local,
                    latest,
                    format!(
                        "different structure: {} in the draft; {right} in v{} (base v{})",
                        self.unit_name(local),
                        self.latest,
                        self.base
                    ),
                )
            }
        };
        let id_arg = shell_arg(self.id);
        let read = latest
            .and_then(|u| u.id)
            .filter(|id| !id.is_empty())
            .map_or_else(
                || format!("{} outline -- {id_arg}", self.ade),
                |id| format!("{} read --block {} -- {id_arg}", self.ade, shell_arg(id)),
            );
        diagnostic(
            unit.line,
            report::Level::Error,
            "stale-draft",
            reason,
            format!(
                "make this part match v{}, publish, then reapply your edit. v{}: {read}",
                self.latest, self.latest
            ),
        )
    }

    fn ambiguous(&self, unit: &Unit<'_>) -> report::Diagnostic {
        diagnostic(
            unit.line,
            report::Level::Error,
            "stale-draft",
            format!(
                "ambiguous identity for {} against base v{}",
                self.unit_name(unit),
                self.base
            ),
            self.recovery.into(),
        )
    }

    fn invalid(&self, message: impl Into<String>) -> report::Diagnostic {
        diagnostic(
            1,
            report::Level::Error,
            "stale-draft",
            message.into(),
            self.recovery.into(),
        )
    }
}

pub(super) fn diagnostic(
    line: usize,
    level: report::Level,
    code: &'static str,
    message: String,
    fix: String,
) -> report::Diagnostic {
    report::Diagnostic {
        line,
        level,
        code,
        message,
        fix,
    }
}

pub(super) fn merge(
    (base_source, base_doc): (&str, &Document),
    (draft_source, draft_doc): (&str, &Document),
    (latest_source, latest_doc): (&str, &Document),
    context: &MergeContext<'_>,
) -> Result<Merge> {
    let base = units(base_source, base_doc);
    let draft = units(draft_source, draft_doc);
    let latest = units(latest_source, latest_doc);
    let dm = match reconcile(&base, &draft) {
        Ok(matches) => matches,
        Err(i) => return Ok(Merge::Rejected(vec![context.ambiguous(&draft[i])])),
    };
    let lm = match reconcile(&base, &latest) {
        Ok(matches) => matches,
        Err(i) => return Ok(Merge::Rejected(vec![context.ambiguous(&latest[i])])),
    };
    let base_layout = layout(&base, (0..base.len()).map(Some));
    let draft_layout = layout(&draft, dm.side.into_iter());
    let latest_layout = layout(&latest, lm.side.into_iter());
    let plan = match plan(&base_layout, &draft_layout, &latest_layout) {
        Ok(plan) => plan,
        Err(conflict) => return Ok(Merge::Rejected(vec![context.conflict(conflict)])),
    };
    Ok(render(plan, context))
}

fn render(plan: Plan<'_>, context: &MergeContext<'_>) -> Merge {
    let mut text = String::new();
    let mut inherited_images = media::MergeImages::new();
    for selected in &plan.units {
        if let Some(origin) = selected.image_origin {
            inherited_images.insert(text.len(), origin);
        }
        text.push_str(selected.unit.bytes);
    }
    let (mut doc, mut diagnostics) = report::parse(&text);
    if diagnostics.iter().any(|d| d.level == report::Level::Error) {
        diagnostics.insert(
            0,
            context.invalid("merged draft did not pass the report gate"),
        );
        return Merge::Rejected(diagnostics);
    }
    let parsed = units(&text, &doc);
    if parsed.len() != plan.units.len()
        || parsed.iter().zip(&plan.units).any(|(actual, selected)| {
            actual.key != selected.unit.key || plan.units[actual.owner].slot.0 != selected.slot.1
        })
    {
        return Merge::Rejected(vec![
            context.invalid("merged draft changed the selected heading or block boundaries"),
        ]);
    }
    // Parsing verified the exact sequence above, so the selected IDs belong
    // to these output blocks by ordinal. Unmatched blocks get fresh IDs on
    // commit; another fingerprint match could assign an ID to a sibling.
    let selected_blocks = plan
        .units
        .iter()
        .filter(|s| matches!(s.unit.key, Key::Block(_)));
    for (block, selected) in doc.blocks_mut().zip(selected_blocks) {
        if let Some(id) = selected.latest_id {
            block.id = id.into();
        }
    }
    Merge::Ready {
        source: text,
        doc,
        diagnostics,
        imported: plan.imported,
        inherited_images,
    }
}

#[cfg(test)]
mod properties;
