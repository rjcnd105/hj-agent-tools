pub mod decision;

use super::*;
use crate::model::{BlockData, TableRow};
use std::{
    io::Read,
    time::{SystemTime, UNIX_EPOCH},
};

/// A pinned block up to this size travels in the message, which saves the agent
/// a turn. The measured average is 300 bytes.
const INLINE_BLOCK: usize = 2048;

#[derive(Clone, Copy, PartialEq, Eq, clap::ValueEnum, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Pin,
    Feedback,
    Highlight,
}

#[derive(Clone, Copy, clap::ValueEnum, Deserialize, Serialize)]
pub enum Prompt {
    #[value(name = "이해 안 됨")]
    Unclear,
    #[value(name = "더 깊게")]
    Deeper,
    #[value(name = "예시")]
    Example,
    #[value(name = "근거")]
    Evidence,
    #[value(name = "왜")]
    Why,
    #[value(name = "더 쉽게")]
    Simpler,
}

impl Prompt {
    fn pin_body(self) -> Option<&'static str> {
        Some(match self {
            Self::Unclear => "이해가 되지 않습니다. 핵심을 더 쉽게 설명해 주세요.",
            Self::Deeper => "이 내용을 한 단계 더 깊게 설명해 주세요.",
            Self::Example => "이 내용을 보여 주는 구체적인 예시를 추가해 주세요.",
            Self::Evidence => "이 주장을 뒷받침하는 근거를 추가해 주세요.",
            Self::Why | Self::Simpler => return None,
        })
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum Intent {
    Ask,
    Switch,
}

#[derive(Clone, Deserialize, Serialize)]
pub struct Anchor {
    pub block: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub row: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub quote: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub range: Option<Range>,
}

#[derive(Clone, Deserialize, Serialize)]
struct Record {
    id: String,
    seq: usize,
    created_ms: i64,
    #[serde(flatten)]
    action: Action,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(tag = "action", rename_all = "snake_case")]
enum Action {
    Add {
        kind: Kind,
        version: u64,
        body: String,
        anchor: Option<Anchor>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        row_key: Option<Vec<String>>,
        #[serde(skip_serializing_if = "Option::is_none")]
        entry: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        intent: Option<Intent>,
        #[serde(skip_serializing_if = "Option::is_none")]
        decide: Option<Box<decision::Decide>>,
        #[serde(skip_serializing_if = "Option::is_none")]
        form: Option<decision::Submission>,
    },
    Reply {
        thread: String,
        body: String,
        // S63 r1 wrote this flag. Future writers use a separate Resolve record
        // so every reader can replay the same thread state.
        #[serde(rename = "resolve", default, skip_serializing)]
        legacy_resolve: bool,
    },
    Resolve {
        thread: String,
    },
    Reopen {
        thread: String,
    },
    Delete {
        thread: String,
    },
}

#[derive(Serialize)]
pub struct Thread {
    id: String,
    kind: Kind,
    version: u64,
    created_ms: i64,
    body: String,
    resolved: bool,
    #[serde(skip)]
    resolved_by_legacy_reply: bool,
    #[serde(skip)]
    updated_ms: i64,
    replies: Vec<Reply>,
    #[serde(skip_serializing_if = "Option::is_none")]
    anchor: Option<Anchor>,
    #[serde(skip_serializing_if = "Option::is_none")]
    entry: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    intent: Option<Intent>,
    #[serde(skip)]
    row_key: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    decide: Option<Box<decision::Decide>>,
    #[serde(skip)]
    form: Option<decision::Submission>,
}

impl Thread {
    fn locate(&self, doc: &Document, version: u64) -> Option<Anchor> {
        locate(
            doc,
            self.anchor.as_ref()?,
            self.row_key.as_deref(),
            version == self.version,
        )
    }
}

#[derive(Serialize)]
struct Reply {
    id: String,
    created_ms: i64,
    body: String,
}

#[derive(Serialize)]
pub struct Pin {
    #[serde(flatten)]
    thread: Thread,
    location: Option<Anchor>,
    outdated: bool,
}

#[derive(Default)]
pub struct Threads {
    seq: usize,
    live: Vec<Thread>,
    superseded: HashSet<String>,
}

impl Threads {
    pub fn read(dir: &Path, artifact_id: &str) -> Result<Self> {
        let entries = match fs::read_dir(dir.join("comments")) {
            Ok(entries) => entries,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => return Err(e.into()),
        };
        let mut records = Vec::new();
        for entry in entries {
            let p = entry?.path();
            if p.extension().is_some_and(|ext| ext == "json") {
                let record: Record = read_json(&p)?;
                let (artifact, suffix) = split_id(&record.id)?;
                ensure!(
                    artifact == artifact_id
                        && p.file_stem().and_then(|s| s.to_str()) == Some(suffix),
                    "comment id does not match {}",
                    p.display()
                );
                records.push(record);
            }
        }
        records.sort_unstable_by_key(|r| r.seq);
        let mut threads = Self::default();
        for record in records {
            threads.apply(record)?;
        }
        Ok(threads)
    }

    fn apply(&mut self, record: Record) -> Result<()> {
        ensure!(
            record.seq == self.seq + 1,
            "invalid comment record sequence"
        );
        let Record {
            id,
            seq,
            created_ms,
            action,
        } = record;
        match action {
            Action::Add {
                kind,
                version,
                body,
                anchor,
                row_key,
                entry,
                intent,
                decide,
                form,
            } => {
                if let Some(d) = &decide {
                    self.superseded
                        .extend(d.replaces.iter().chain(&d.displaced).cloned());
                }
                self.live.push(Thread {
                    decide,
                    form,
                    id,
                    kind,
                    version,
                    created_ms,
                    body,
                    anchor,
                    row_key,
                    entry,
                    intent,
                    resolved: false,
                    resolved_by_legacy_reply: false,
                    updated_ms: created_ms,
                    replies: Vec::new(),
                });
            }
            Action::Reply {
                thread,
                body,
                legacy_resolve,
            } => {
                let target = self.thread_mut(&thread)?;
                target.replies.push(Reply {
                    id,
                    created_ms,
                    body,
                });
                if legacy_resolve && !target.resolved {
                    target.resolved = true;
                    target.resolved_by_legacy_reply = true;
                }
            }
            Action::Resolve { thread } => {
                let target = self.thread_mut(&thread)?;
                // A pre-history CLI could append this after an r1 reply whose
                // inline resolution flag it did not recognize.
                ensure!(
                    !target.resolved || target.resolved_by_legacy_reply,
                    "comment already resolved: {thread}"
                );
                target.resolved = true;
                target.updated_ms = created_ms;
                target.resolved_by_legacy_reply = false;
            }
            Action::Reopen { thread } => {
                let target = self.thread_mut(&thread)?;
                ensure!(target.resolved, "comment is already open: {thread}");
                target.resolved = false;
                target.updated_ms = created_ms;
                target.resolved_by_legacy_reply = false;
            }
            Action::Delete { thread } => {
                self.live.remove(self.thread_index(&thread)?);
            }
        }
        self.seq = seq;
        Ok(())
    }

    fn thread_index(&self, id: &str) -> Result<usize> {
        self.live
            .iter()
            .position(|t| t.id == id)
            .with_context(|| format!("unknown comment thread: {id}"))
    }

    fn thread_mut(&mut self, id: &str) -> Result<&mut Thread> {
        let i = self.thread_index(id)?;
        Ok(&mut self.live[i])
    }

    fn message(&self, id: &str) -> Result<(&Thread, &str)> {
        for thread in &self.live {
            if thread.id == id {
                return Ok((thread, &thread.body));
            }
            if let Some(reply) = thread.replies.iter().find(|r| r.id == id) {
                return Ok((thread, &reply.body));
            }
        }
        bail!("unknown comment: {id}")
    }

    pub fn open_pins(&self) -> usize {
        self.live
            .iter()
            .filter(|t| !t.resolved && !matches!(t.kind, Kind::Highlight))
            .count()
    }

    fn restore_row_keys(&mut self, dir: &Path, latest: &Document, version: u64) {
        let state_blocks: HashSet<_> = latest
            .blocks()
            .filter_map(|b| matches!(b.data, BlockData::States { .. }).then_some(b.id.as_str()))
            .collect();
        let mut by_version: HashMap<u64, Vec<_>> = HashMap::new();
        for thread in &mut self.live {
            let Some(a) = thread.anchor.as_ref().filter(|a| a.row.is_some()) else {
                continue;
            };
            let states = state_blocks.contains(a.block.as_str());
            if states {
                // Stored display cells can vary by projection. Do not use
                // them if the original source row is unavailable.
                thread.row_key = None;
            }
            if thread.row_key.is_none() && thread.version <= version {
                by_version
                    .entry(thread.version)
                    .or_default()
                    .push((thread, states));
            }
        }
        for (base, threads) in by_version {
            // Recover from the exact row the author saw, never from the current revision.
            let stored;
            let original = if base == version {
                latest
            } else {
                let path = dir.join("v").join(base.to_string());
                // A row lookup is best effort and must not repair the old
                // revision on disk, including when requested by deliver status.
                let Ok((_, doc, _)) = inspect_revision(&path, None, false) else {
                    continue;
                };
                stored = doc;
                &stored
            };
            for (thread, states) in threads {
                thread.row_key = thread.anchor.as_ref().and_then(|a| {
                    if states {
                        original_state_key(original, a)
                    } else {
                        legacy_row_key(original, a)
                    }
                });
            }
        }
    }

    pub fn view(mut self, dir: &Path, doc: &Document, version: u64) -> (Vec<Pin>, Vec<Thread>) {
        self.restore_row_keys(dir, doc, version);
        let mut pins = Vec::new();
        let mut feedback = Vec::new();
        for thread in self.live {
            if thread.anchor.is_some() {
                let location = thread.locate(doc, version);
                pins.push(Pin {
                    outdated: location.is_none(),
                    thread,
                    location,
                });
            } else {
                feedback.push(thread);
            }
        }
        (pins, feedback)
    }
}

fn split_id(id: &str) -> Result<(&str, &str)> {
    super::split_id(id).context("invalid comment id")
}

fn byte_offset(text: &str, offset: usize) -> Option<usize> {
    let mut units = 0;
    for (byte, ch) in text.char_indices() {
        if units == offset {
            return Some(byte);
        }
        units += ch.len_utf16();
        if units > offset {
            return None;
        }
    }
    (units == offset).then_some(text.len())
}

fn selected(text: &str, range: Range) -> Option<&str> {
    text.get(byte_offset(text, range.start)?..byte_offset(text, range.end)?)
}

fn occurrences<'a>(mut text: &'a str, quote: &'a str) -> impl Iterator<Item = usize> + 'a {
    let mut base = 0;
    std::iter::from_fn(move || {
        let hit = text.find(quote)?;
        let at = base + hit;
        // Advance one character, not one quote: overlapping matches are ambiguous too.
        let skip = hit + text[hit..].chars().next()?.len_utf8();
        text = &text[skip..];
        base += skip;
        Some(at)
    })
}

fn row_quote(cells: &[String]) -> String {
    cells.join(" | ")
}

fn legacy_row_key(doc: &Document, anchor: &Anchor) -> Option<Vec<String>> {
    let block = find_block(doc, &anchor.block).ok()?;
    let key = wire::row_cells(block).into_iter().nth(anchor.row?)?;
    let saved = anchor.quote.as_deref()?;
    // Older releases omitted empty fields; S41 r1 retained them without a key.
    let legacy = key
        .iter()
        .map(String::as_str)
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" | ");
    (saved == legacy || saved == row_quote(&key)).then_some(key)
}

fn original_state_key(doc: &Document, anchor: &Anchor) -> Option<Vec<String>> {
    let BlockData::States { table, .. } = &find_block(doc, &anchor.block).ok()?.data else {
        return None;
    };
    // States rows follow source order. The publishing CLI validated the ordinal
    // at comment creation, so it identifies the source row across projections.
    Some(
        state_source_cells(table.rows.get(anchor.row?)?)
            .map(str::to_owned)
            .collect(),
    )
}

fn state_source_cells(row: &TableRow) -> impl Iterator<Item = &str> {
    row.cells.iter().map(|c| c.raw.as_str())
}

fn locate(
    doc: &Document,
    anchor: &Anchor,
    row_key: Option<&[String]>,
    original: bool,
) -> Option<Anchor> {
    if let Some((text, _, _)) = wire::head_anchor(doc, &anchor.block) {
        if anchor.row.is_some() {
            return None;
        }
        let Some(quote) = anchor.quote.as_deref() else {
            return Some(anchor.clone());
        };
        if anchor.range.and_then(|r| selected(&text, r)) == Some(quote) {
            return Some(anchor.clone());
        }
        let mut hits = occurrences(&text, quote);
        let hit = hits.next()?;
        if hits.next().is_some() {
            return None;
        }
        let start = text[..hit].encode_utf16().count();
        return Some(Anchor {
            range: Some(Range {
                start,
                end: start + quote.encode_utf16().count(),
            }),
            ..anchor.clone()
        });
    }
    let same = doc.blocks().find(|b| b.id == anchor.block);
    if let Some(row) = anchor.row {
        let key = row_key?;
        let block = same?;
        let rows = wire::row_cells(block);
        let matches_row = |i| {
            if let BlockData::States { table, .. } = &block.data {
                table
                    .rows
                    .get(i)
                    .is_some_and(|row| state_source_cells(row).eq(key.iter().map(String::as_str)))
            } else {
                rows.get(i).is_some_and(|cells| cells == key)
            }
        };
        let row = if original {
            matches_row(row).then_some(row)?
        } else {
            let mut matches = (0..rows.len()).filter(|&i| matches_row(i));
            let row = matches.next()?;
            if matches.next().is_some() {
                return None;
            }
            row
        };
        return Some(Anchor {
            row: Some(row),
            quote: Some(row_quote(rows.get(row)?)),
            ..anchor.clone()
        });
    }
    let Some(quote) = anchor.quote.as_deref() else {
        return same.map(|_| anchor.clone());
    };
    let prose = wire::prose_view(same?)?;
    if anchor.range.and_then(|r| selected(&prose.md, r)) == Some(quote) {
        return Some(anchor.clone());
    }
    let mut hits = occurrences(&prose.md, quote);
    let hit = hits.next()?;
    if hits.next().is_some() {
        return None;
    }
    let start = prose.md[..hit].encode_utf16().count();
    Some(Anchor {
        range: Some(Range {
            start,
            end: start + quote.encode_utf16().count(),
        }),
        ..anchor.clone()
    })
}

fn prepare_anchor(doc: &Document, anchor: &mut Anchor) -> Result<Option<Vec<String>>> {
    if let Some((text, _, _)) = wire::head_anchor(doc, &anchor.block) {
        ensure!(anchor.row.is_none(), "header anchors do not support --row");
        return match (anchor.quote.as_deref(), anchor.range) {
            (None, None) => Ok(None),
            (Some(q), Some(range)) => {
                ensure!(
                    !q.trim().is_empty() && selected(&text, range) == Some(q),
                    "quote does not match its header's view text UTF-16 range"
                );
                Ok(None)
            }
            (Some(q), None) => {
                ensure!(!q.trim().is_empty(), "quote cannot be empty");
                let mut hits = occurrences(&text, q);
                let hit = hits
                    .next()
                    .with_context(|| format!("quote not found in {}", anchor.block))?;
                ensure!(
                    hits.next().is_none(),
                    "quote appears more than once in {}; pass --start and --end",
                    anchor.block
                );
                let start = text[..hit].encode_utf16().count();
                anchor.range = Some(Range {
                    start,
                    end: start + q.encode_utf16().count(),
                });
                Ok(None)
            }
            (None, Some(_)) => bail!("UTF-16 range requires --quote"),
        };
    }
    let b = find_block(doc, &anchor.block)?;
    if let Some(r) = anchor.row {
        ensure!(
            anchor.quote.is_none() && anchor.range.is_none(),
            "row pins derive their quote; omit --quote and range"
        );
        let key = wire::row_cells(b)
            .into_iter()
            .nth(r)
            .with_context(|| format!("row {r} is not in block {}", b.id))?;
        ensure!(
            key.iter().any(|cell| !cell.is_empty()),
            "row {r} has no quotable text"
        );
        anchor.quote = Some(row_quote(&key));
        return Ok(Some(key));
    }
    match (anchor.quote.as_deref(), anchor.range) {
        (None, None) => Ok(None),
        (Some(q), Some(range)) => {
            let prose = wire::prose_view(b).context("quote and range are for prose blocks only")?;
            ensure!(
                !q.trim().is_empty() && selected(&prose.md, range) == Some(q),
                "quote does not match its block's view Markdown UTF-16 range"
            );
            Ok(None)
        }
        (Some(q), None) => {
            let prose = wire::prose_view(b).context("quote is for prose blocks only")?;
            ensure!(!q.trim().is_empty(), "quote cannot be empty");
            let mut hits = occurrences(&prose.md, q);
            let hit = hits
                .next()
                .with_context(|| format!("quote not found in block {}", b.id))?;
            ensure!(
                hits.next().is_none(),
                "quote appears more than once in block {}; pass --start and --end",
                b.id
            );
            let start = prose.md[..hit].encode_utf16().count();
            anchor.range = Some(Range {
                start,
                end: start + q.encode_utf16().count(),
            });
            Ok(None)
        }
        (None, Some(_)) => bail!("UTF-16 range requires --quote"),
    }
}

fn append(
    root: &Path,
    dir: &Path,
    meta: &Meta,
    threads: &mut Threads,
    action: Action,
) -> Result<String> {
    let artifact_id = &meta.row.id;
    let before = threads.open_pins();
    let suffix = unique_id()?;
    let id = format!("{artifact_id}.{suffix}");
    let record = Record {
        id: id.clone(),
        seq: threads.seq + 1,
        created_ms: jiff::Timestamp::now().as_millisecond(),
        action,
    };
    threads.apply(record.clone())?;
    let after = threads.open_pins();
    let rows = if after != before {
        let mut rows = index(root)?;
        let entry = rows
            .iter_mut()
            .find(|e| e.row.id == *artifact_id)
            .context("artifact missing from index")?;
        let changed = entry.row.open_pins != after;
        entry.row.open_pins = after;
        changed.then_some(rows)
    } else {
        None
    };
    let records = dir.join("comments");
    fs::create_dir_all(&records)?;
    if rows.is_some() {
        mark_index_dirty(root)?;
    }
    write_json(&records.join(format!("{suffix}.json")), &record)?;
    if let Some(rows) = rows {
        finish_index(root, &rows);
    }
    Ok(id)
}

pub struct Add {
    pub kind: Kind,
    pub anchor: Option<Anchor>,
    pub observed_version: Option<u64>,
    pub body: Option<String>,
    pub prompt: Option<Prompt>,
    pub entry: Option<String>,
    pub switch: Option<usize>,
}

fn switch_body(what: &str, to: &str) -> String {
    format!("선택을 바꿔 주세요: {what} → {to}")
}

fn entry_body(
    entry: log::Entry,
    body: Option<String>,
    prompt: Option<Prompt>,
    switch: Option<usize>,
) -> Result<(String, Option<Intent>)> {
    use log::Entry;
    Ok(match (entry, body, prompt, switch) {
        (Entry::Choice { .. }, None, Some(Prompt::Why), None) => (
            "이 선택을 왜 했는지 더 풀어서 설명해 주세요.".into(),
            Some(Intent::Ask),
        ),
        (Entry::Qa { .. }, None, Some(Prompt::Simpler), None) => (
            "이 답이 이해되지 않습니다. 더 쉽게 설명해 주세요.".into(),
            Some(Intent::Ask),
        ),
        (Entry::Choice { what, over, .. }, None, None, Some(n)) => {
            let other = over
                .get(n)
                .context("--switch is outside the alternatives")?;
            (switch_body(&what, &other.name), Some(Intent::Switch))
        }
        (_, Some(body), None, None) => (nonempty_body(body)?, None),
        _ => bail!(
            "for a choice use --prompt '왜' or --switch; for a question use --prompt '더 쉽게'; or provide --body"
        ),
    })
}

pub fn add(root: &Path, artifact_id: &str, input: Add) -> Result<String> {
    let Add {
        kind,
        mut anchor,
        observed_version,
        body,
        prompt,
        entry,
        switch,
    } = input;
    let dir = artifact(root, artifact_id)?;
    let _lock = lock(root, true)?;
    let m = read_meta(&dir, artifact_id)?;
    if let Some(observed) = observed_version {
        ensure!(
            observed == m.row.version,
            "stale pin: observed version {observed}, current version {}; reload the report and select the pin again",
            m.row.version
        );
    }
    let (body, intent) = if matches!(kind, Kind::Highlight) {
        ensure!(
            entry.is_none() && switch.is_none() && prompt.is_none(),
            "highlight cannot use --entry, --switch, or --prompt"
        );
        let note = body.map(|b| b.trim().to_owned()).unwrap_or_default();
        (note, None)
    } else if let Some(entry_id) = &entry {
        ensure!(
            matches!(kind, Kind::Feedback) && anchor.is_none(),
            "--entry requires whole-report feedback without --block"
        );
        entry_body(
            log::target(&dir, artifact_id, entry_id)?,
            body,
            prompt,
            switch,
        )?
    } else {
        ensure!(switch.is_none(), "--switch requires --entry");
        let body = match (body, prompt) {
            (None, Some(prompt)) => {
                ensure!(
                    matches!(kind, Kind::Pin) && anchor.is_some(),
                    "one-tap prompts require --block or --entry"
                );
                prompt
                    .pin_body()
                    .context("this prompt requires --entry")?
                    .into()
            }
            (Some(body), None) => nonempty_body(body)?,
            (Some(_), Some(_)) => bail!("use either --body or --prompt"),
            (None, None) => bail!("provide --body or --prompt"),
        };
        (body, None)
    };
    let row_key = match (kind, &mut anchor) {
        (Kind::Pin, Some(anchor)) => {
            let (doc, _) = read_revision(&revision_path(&dir, &m), Some(&m.report_sha256))?;
            prepare_anchor(&doc, anchor)?
        }
        (Kind::Highlight, Some(anchor)) => {
            ensure!(
                anchor.quote.is_some(),
                "a highlight requires --block and --quote"
            );
            let (doc, _) = read_revision(&revision_path(&dir, &m), Some(&m.report_sha256))?;
            prepare_anchor(&doc, anchor)?
        }
        (Kind::Pin | Kind::Highlight, None) => bail!("a pin or highlight requires --block"),
        (Kind::Feedback, Some(_)) => bail!("feedback cannot have an anchor"),
        (Kind::Feedback, None) => None,
    };
    let mut threads = Threads::read(&dir, artifact_id)?;
    append(
        root,
        &dir,
        &m,
        &mut threads,
        Action::Add {
            kind,
            version: m.row.version,
            body,
            anchor,
            row_key,
            entry,
            intent,
            decide: None,
            form: None,
        },
    )
}

fn nonempty_body(body: String) -> Result<String> {
    ensure!(!body.trim().is_empty(), "comment body is empty");
    Ok(body.trim().to_owned())
}

pub enum Update {
    Reply { body: String, resolve: bool },
    Resolve,
    Reopen,
    Delete,
}

/// Fail before a patch is published when its reply could not be saved. The
/// caller holds the store lock, so a thread deleted meanwhile is seen.
pub(super) fn check_reply(dir: &Path, artifact_id: &str, thread: &str, body: &str) -> Result<()> {
    let (owner, _) = split_id(thread)?;
    ensure!(
        owner == artifact_id,
        "comment {thread} belongs to another artifact"
    );
    Threads::read(dir, owner)?.thread_index(thread)?;
    nonempty_body(body.to_owned()).map(drop)
}

pub fn update(root: &Path, thread: String, update: Update) -> Result<String> {
    let (artifact_id, _) = split_id(&thread)?;
    let dir = artifact(root, artifact_id)?;
    let _lock = lock(root, true)?;
    let m = read_meta(&dir, artifact_id)?;
    let mut threads = Threads::read(&dir, artifact_id)?;
    let action = match update {
        Update::Reply { body, resolve } => {
            let target = &threads.live[threads.thread_index(&thread)?];
            let body = nonempty_body(body)?;
            if resolve && target.intent == Some(Intent::Ask) {
                ensure!(
                    body.chars().count() <= 600,
                    "answer exceeds 600 characters; fix: shorten the reply to [Artifact question]"
                );
            }
            let should_resolve = resolve && !target.resolved;
            let reply = append(
                root,
                &dir,
                &m,
                &mut threads,
                Action::Reply {
                    thread: thread.clone(),
                    body,
                    legacy_resolve: false,
                },
            )?;
            if should_resolve {
                // Commit the reply first. Both records are under the same store
                // lock; if the second write fails, keep the answer and give its ID.
                append(root, &dir, &m, &mut threads, Action::Resolve { thread: thread.clone() })
                    .with_context(|| format!("reply {reply} was saved without resolving; fix: run {} comment resolve -- {}", ade_invocation(root), shell_arg(&thread)))?;
            }
            return Ok(reply);
        }
        Update::Resolve => Action::Resolve { thread },
        Update::Reopen => {
            if threads.live[threads.thread_index(&thread)?].resolved_by_legacy_reply {
                // Materialize the r1 resolution before reopening, so an older
                // reader will see a valid Resolve → Reopen sequence.
                append(
                    root,
                    &dir,
                    &m,
                    &mut threads,
                    Action::Resolve {
                        thread: thread.clone(),
                    },
                )?;
            }
            Action::Reopen { thread }
        }
        Update::Delete => Action::Delete { thread },
    };
    append(root, &dir, &m, &mut threads, action)
}

#[derive(Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum ClaimState {
    Claimed,
    Sent,
    Delivered,
}

#[derive(Clone, Copy, clap::ValueEnum, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum DeliveryRoute {
    HcSend,
    NoticeFile,
}

#[derive(Deserialize, Serialize)]
pub struct Recipient {
    address: String,
    machine: Option<String>,
    created_ms: u64,
}

#[derive(Deserialize, Serialize)]
struct Claim {
    // Pulled by the original recipient. This closes push delivery, not the thread.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    acknowledged: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    recipient: Option<Recipient>,
    state: ClaimState,
    token: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    route: Option<DeliveryRoute>,
    // An active lease uses the file's mtime. Keep that timestamp separately
    // once a receipt would otherwise replace the file and reset the mtime.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    claimed_ms: Option<u64>,
}

fn read_claim(path: &Path) -> Result<Option<(Claim, SystemTime)>> {
    let mut file = match File::open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    let mut raw = Vec::new();
    file.read_to_end(&mut raw)?;
    // The original CLI kept empty claim files and wrote no receipts.
    let claim = if raw.is_empty() {
        Claim {
            acknowledged: false,
            state: ClaimState::Claimed,
            recipient: None,
            token: None,
            route: None,
            claimed_ms: None,
        }
    } else {
        serde_json::from_slice(&raw).context("invalid delivery claim")?
    };
    Ok(Some((claim, file.metadata()?.modified()?)))
}

fn unix_ms(time: SystemTime) -> u64 {
    u64::try_from(
        time.duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis(),
    )
    .unwrap_or(u64::MAX)
}

#[derive(Clone, Copy, Default, Serialize, Deserialize)]
struct DeliveryComment {
    exists: bool,
    resolved: bool,
    outdated: bool,
}

#[derive(Serialize, Deserialize)]
pub struct DeliveryStatus {
    state: String,
    token: Option<String>,
    claimed_ms: Option<u64>,
    age_ms: Option<u64>,
    route: Option<DeliveryRoute>,
    comment: DeliveryComment,
}

pub fn delivery_status(root: &Path, id: &str) -> Result<DeliveryStatus> {
    let (artifact_id, suffix) = split_id(id)?;
    let dir = artifact(root, artifact_id)?;
    // Normal readers may create a missing lock file or repair a block map.
    // Status only opens an existing lock and inspects revisions in memory.
    let _lock = match File::open(root.join(LOCK)) {
        Ok(file) => {
            file.lock_shared()?;
            Some(file)
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => None,
        Err(e) => return Err(e.into()),
    };
    if !dir.try_exists()? && regular_file(&root.join(".local/deleted").join(artifact_id)) {
        return Ok(DeliveryStatus::empty("unclaimed", DeliveryComment::default()));
    }
    let m = read_meta(&dir, artifact_id)?;
    let mut threads = Threads::read(&dir, artifact_id)?;
    let comment = match threads.message(id) {
        Ok((thread, _)) => {
            if let Some(comment) = decision::delivery_comment(&dir, &m, &threads, thread)? {
                if thread.id == id && thread.decide.as_ref().is_some_and(|d| d.via_agent) {
                    return Ok(DeliveryStatus::empty("delivered", comment));
                }
                comment
            } else {
                let resolved = thread.resolved;
                let outdated = if thread.anchor.is_some() {
                    let (_, doc, _) =
                        inspect_revision(&revision_path(&dir, &m), Some(&m.report_sha256), false)?;
                    threads.restore_row_keys(&dir, &doc, m.row.version);
                    threads.message(id)?.0.locate(&doc, m.row.version).is_none()
                } else {
                    false
                };
                DeliveryComment {
                    exists: true,
                    resolved,
                    outdated,
                }
            }
        }
        Err(unknown) => {
            // A deleted thread's add/reply records still exist, unlike an
            // arbitrary ID or a non-message record such as resolve/delete.
            let path = dir.join("comments").join(format!("{suffix}.json"));
            let record = match read_json::<Record>(&path) {
                Ok(record) => record,
                Err(e)
                    if e.downcast_ref::<io::Error>()
                        .is_some_and(|io| io.kind() == io::ErrorKind::NotFound) =>
                {
                    return Err(unknown);
                }
                Err(e) => return Err(e),
            };
            if record.id != id
                || !matches!(record.action, Action::Add { .. } | Action::Reply { .. })
            {
                return Err(unknown);
            }
            DeliveryComment::default()
        }
    };
    Ok(receipt(root, id, comment)?.0)
}

impl DeliveryStatus {
    fn empty(state: &str, comment: DeliveryComment) -> Self {
        Self {
            state: state.into(),
            token: None,
            claimed_ms: None,
            age_ms: None,
            route: None,
            comment,
        }
    }
}

fn receipt(
    root: &Path,
    id: &str,
    mut comment: DeliveryComment,
) -> Result<(DeliveryStatus, Option<Recipient>)> {
    let Some((claim, modified)) = read_claim(&root.join(".local/claims").join(id))? else {
        return Ok((DeliveryStatus::empty("unclaimed", comment), None));
    };
    comment.resolved |= claim.acknowledged;
    if claim.acknowledged && claim.claimed_ms.is_none() {
        return Ok((DeliveryStatus::empty("delivered", comment), claim.recipient));
    }
    let (state, claimed_ms) = match claim.state {
        ClaimState::Claimed => ("claimed", unix_ms(modified)),
        ClaimState::Sent => (
            "sent",
            claim.claimed_ms.unwrap_or_else(|| unix_ms(modified)),
        ),
        ClaimState::Delivered => (
            "delivered",
            claim.claimed_ms.unwrap_or_else(|| unix_ms(modified)),
        ),
    };
    Ok((
        DeliveryStatus {
            state: state.into(),
            token: claim.token,
            claimed_ms: Some(claimed_ms),
            age_ms: Some(unix_ms(SystemTime::now()).saturating_sub(claimed_ms)),
            route: claim.route,
            comment,
        },
        claim.recipient,
    ))
}

fn with_delivery<T>(
    root: &Path,
    id: &str,
    acquiring: bool,
    edit: impl FnOnce(&Path) -> Result<T>,
) -> Result<T> {
    let (artifact_id, _) = split_id(id)?;
    let dir = artifact(root, artifact_id)?;
    let _lock = lock(root, true)?;
    let meta = read_meta(&dir, artifact_id)?;
    let threads = Threads::read(&dir, artifact_id)?;
    let (thread, _) = threads.message(id)?;
    // A stale delivery journal must not obtain (or take over) a closed answer.
    // Ordinary comments keep their existing reply/receipt lifecycle.
    if acquiring && let Some(status) = decision::delivery_comment(&dir, &meta, &threads, thread)? {
        ensure!(!status.resolved, "comment already sent: {id}");
    }
    edit(&root.join(".local/claims").join(id))
}

pub fn claim(
    root: &Path,
    id: &str,
    route: Option<DeliveryRoute>,
    recipient: Option<Recipient>,
    expected_token: Option<&str>,
) -> Result<String> {
    if let Some(r) = &recipient {
        ensure!(!r.address.trim().is_empty(), "invalid --recipient address");
    }
    with_delivery(root, id, true, |path| {
        let current = read_claim(path)?;
        if let Some(expected) = expected_token {
            ensure!(
                current.as_ref().and_then(|(c, _)| c.token.as_deref()) == Some(expected),
                "comment claim token no longer matches: {id}"
            );
        }
        if let Some((claim, modified)) = current {
            ensure!(
                claim.state == ClaimState::Claimed,
                "comment already sent: {id}"
            );
            let age = modified.elapsed();
            ensure!(
                age.is_ok_and(|age| age > std::time::Duration::from_secs(60)),
                "comment already claimed: {id}"
            );
        }
        let token = unique_id()?;
        fs::create_dir_all(path.parent().unwrap())?;
        write_json(
            path,
            &Claim {
                acknowledged: false,
                state: ClaimState::Claimed,
                token: Some(token.clone()),
                recipient,
                route,
                claimed_ms: None,
            },
        )?;
        Ok(token)
    })
}

pub enum DeliveryUpdate {
    Refresh,
    Release,
    Sent,
    Delivered,
}

pub fn update_delivery(
    root: &Path,
    id: &str,
    token: Option<&str>,
    update: DeliveryUpdate,
) -> Result<()> {
    let renewing = matches!(update, DeliveryUpdate::Refresh);
    with_delivery(root, id, renewing, |path| {
        let (mut claim, modified) =
            read_claim(path)?.with_context(|| format!("comment has no claim: {id}"))?;
        // An expired holder cannot alter its successor's active claim.
        if matches!(update, DeliveryUpdate::Release | DeliveryUpdate::Refresh) {
            ensure!(token.is_some(), "--token is required");
        }
        if let Some(token) = token {
            ensure!(
                claim.token.as_deref() == Some(token),
                "comment claim token no longer matches: {id}"
            );
        }
        let next = match update {
            DeliveryUpdate::Refresh => {
                ensure!(
                    claim.state == ClaimState::Claimed,
                    "comment already sent: {id}"
                );
                return write_json(path, &claim);
            }
            DeliveryUpdate::Release => {
                ensure!(
                    claim.state == ClaimState::Claimed,
                    "comment already sent: {id}"
                );
                return Ok(fs::remove_file(path)?);
            }
            DeliveryUpdate::Sent if claim.state == ClaimState::Delivered => return Ok(()),
            DeliveryUpdate::Sent => ClaimState::Sent,
            DeliveryUpdate::Delivered => {
                ensure!(claim.state != ClaimState::Claimed, "comment not sent: {id}");
                ClaimState::Delivered
            }
        };
        if next != claim.state {
            claim.claimed_ms.get_or_insert_with(|| unix_ms(modified));
            claim.state = next;
            write_json(path, &claim)?;
        }
        Ok(())
    })
}

fn agent_message(
    dir: &Path,
    doc: &Document,
    thread: &Thread,
    message: (&str, &str, Option<decision::Actionable>),
    m: &Meta,
    ade: &str,
    alternate_recipient: bool,
) -> String {
    use std::fmt::Write as _;
    let (comment_id, body, action) = message;
    let intent = (thread.id == comment_id).then_some(thread.intent).flatten();
    let kind = match intent {
        Some(Intent::Ask) => "question",
        Some(Intent::Switch) => "change",
        None if thread.decide.is_some() => "decision",
        None if thread.anchor.is_some() => "pin",
        None => "feedback",
    };
    let mut out = String::new();
    let artifact = &m.row.id;
    let artifact_arg = shell_arg(artifact);
    if alternate_recipient {
        let author = m
            .row
            .author
            .name
            .as_deref()
            .or(m.row.author.address.as_deref())
            .unwrap_or("Original agent");
        writeln!(
            out,
            "Author: {} (ended)",
            author.split_whitespace().collect::<Vec<_>>().join(" ")
        )
        .unwrap();
    }
    writeln!(
        out,
        "[Artifact {kind}] {} (v{}) · {artifact}",
        m.row.title, m.row.version
    )
    .unwrap();
    writeln!(out, "Comment: {comment_id}").unwrap();
    if let Some(action) = action {
        decision::agent_message(&mut out, action, thread, ade);
        return out;
    }
    let entry = thread.entry.as_ref().and_then(|id| {
        let entry = log::target(dir, artifact, id).ok()?;
        match &entry {
            log::Entry::Choice {
                what, pick, over, ..
            } => {
                let alternatives = over
                    .iter()
                    .map(|alt| format!("{:?}", alt.name))
                    .collect::<Vec<_>>()
                    .join(", ");
                writeln!(
                    out,
                    "About: choice {id} · {what:?} → picked {pick:?} over {alternatives}"
                )
                .unwrap();
            }
            log::Entry::Qa { q, .. } => writeln!(out, "About: qa {id} · {q:?}").unwrap(),
            log::Entry::Version { .. } => writeln!(out, "About: version {id}").unwrap(),
            log::Entry::Hide { .. } => unreachable!("hide is not a target"),
        }
        Some(entry)
    });
    if intent == Some(Intent::Ask) {
        writeln!(out, "{body}\nAnswer in the reply, conclusion first, at most 600 characters. Do not change the report.\nReply: {ade} comment reply --resolve --body '<your answer>' -- {}", shell_arg(&thread.id)).unwrap();
        return out;
    }
    if let Some(anchor) = &thread.anchor {
        if let Some(current) = thread.locate(doc, m.row.version) {
            if let Some((_, label, source)) = wire::head_anchor(doc, &current.block) {
                writeln!(out, "Header: {label} ({})", current.block).unwrap();
                if let Some(quote) = &current.quote {
                    writeln!(out, "At: {quote:?}").unwrap();
                }
                let draft = shell_path(&m.source_path);
                writeln!(
                    out,
                    "{body}\nWhen this only asks a question, answer in the reply and change nothing. Otherwise update this header line in the draft and republish."
                )
                .unwrap();
                writeln!(out, "Source:\n{source}\nEnd of source.").unwrap();
                writeln!(
                    out,
                    "Draft: {}\nPublish: {ade} publish --id={artifact_arg} -- {draft}\nNew draft: {}",
                    m.source_path.display(),
                    recovery_fix(ade, &m.row.id)
                )
                .unwrap();
                writeln!(
                    out,
                    "Reply: {ade} comment reply --body '<your reply>' -- {}",
                    shell_arg(&thread.id)
                )
                .unwrap();
                return out;
            }
            let mut inline = None;
            write!(out, "Block: {}", current.block).unwrap();
            if let Some(row) = current.row {
                write!(out, " · row {row}").unwrap();
            }
            out.push('\n');
            if let Some(block) = doc.blocks().find(|b| b.id == current.block) {
                if let Some(heading) = &block.heading {
                    writeln!(out, "Under: {heading}").unwrap();
                }
                if let Some(quote) = &current.quote {
                    writeln!(out, "At: {quote:?}").unwrap();
                }
                if block.source.len() <= INLINE_BLOCK {
                    inline = Some(block.source.trim_end_matches(['\r', '\n']));
                } else if current.quote.is_none() {
                    let prose = wire::prose_view(block);
                    let text = prose
                        .as_ref()
                        .map_or(block.source.as_str(), |b| b.md.as_ref());
                    let end = text.char_indices().nth(140).map_or(text.len(), |(i, _)| i);
                    let continuation = if end < text.len() { "…" } else { "" };
                    writeln!(out, "Block starts: {:?}{continuation}", &text[..end]).unwrap();
                }
            }
            let block = shell_arg(&current.block);
            let version = shell_arg(&m.row.version.to_string());
            writeln!(out, "{body}\nChange only this block.").unwrap();
            if let Some(source) = inline {
                writeln!(out, "Source:\n{source}\nEnd of source.").unwrap();
            } else {
                writeln!(out, "Read: {ade} read --block {block} -- {artifact_arg}").unwrap();
            }
            writeln!(out, "Patch: {ade} patch --block {block} --version {version} --reply-to {} --reply '<what changed>' -- {artifact_arg} '-'", shell_arg(&thread.id)).unwrap();
            return out;
        } else {
            writeln!(out, "Outdated block: {}", anchor.block).unwrap();
            if let Some(quote) = &anchor.quote {
                writeln!(out, "At: {quote:?}").unwrap();
            }
            writeln!(
                out,
                "{body}\nThe anchor no longer resolves; confirm the target before editing.\nOutline: {ade} outline -- {artifact_arg}\nNew draft: {}",
                recovery_fix(ade, &m.row.id)
            )
            .unwrap();
        }
    } else {
        let draft = shell_path(&m.source_path);
        writeln!(out, "{body}").unwrap();
        if intent == Some(Intent::Switch) {
            out.push_str("Redo what this choice decided, then publish.\n");
        } else if thread.entry.is_some() {
            out.push_str("When this only asks a question, answer in the reply and change nothing. Otherwise handle it as feedback.\n");
        }
        writeln!(out, "Outline: {ade} outline -- {artifact_arg}\nDraft: {}\nPublish: {ade} publish --id={artifact_arg} -- {draft}\nNew draft: {}", m.source_path.display(), recovery_fix(ade, &m.row.id)).unwrap();
        if intent == Some(Intent::Switch)
            && let Some(log::Entry::Choice {
                what, pick, over, ..
            }) = entry
            && let Some(other) = over
                .iter()
                .find(|alt| switch_body(&what, &alt.name) == body)
        {
            writeln!(out, "Log: {ade} log choice {artifact_arg} --what {} --pick {} --over {} --why '<reason>'",
                shell_arg(&what), shell_arg(&other.name), shell_arg(&format!("{pick}: <why it lost>"))).unwrap();
        }
    }
    writeln!(
        out,
        "Reply: {ade} comment reply --body '<what changed>' -- {}",
        shell_arg(&thread.id)
    )
    .unwrap();
    out
}

pub fn for_agent(root: &Path, id: &str, alternate_recipient: bool) -> Result<String> {
    let (artifact_id, _) = split_id(id)?;
    let dir = artifact(root, artifact_id)?;
    let _lock = lock(root, false)?;
    let m = read_meta(&dir, artifact_id)?;
    let mut threads = Threads::read(&dir, artifact_id)?;
    let (doc, _) = read_revision(&revision_path(&dir, &m), Some(&m.report_sha256))?;
    threads.restore_row_keys(&dir, &doc, m.row.version);
    let (thread, body) = threads.message(id)?;
    let selection = decision::Selection::read(&dir, &doc, m.row.version, &threads)?;
    Ok(agent_message(
        &dir,
        &doc,
        thread,
        (id, body, selection.action(thread)),
        &m,
        &ade_invocation(root),
        alternate_recipient,
    ))
}

pub fn list_for_agent(root: &Path, id: &str, open: bool) -> Result<String> {
    let dir = artifact(root, id)?;
    let _lock = lock(root, false)?;
    let m = read_meta(&dir, id)?;
    let mut threads = Threads::read(&dir, id)?;
    let (doc, _) = read_revision(&revision_path(&dir, &m), Some(&m.report_sha256))?;
    threads.restore_row_keys(&dir, &doc, m.row.version);
    let mut out = String::new();
    let ade = ade_invocation(root);
    let selection = decision::Selection::read(&dir, &doc, m.row.version, &threads)?;
    for thread in &threads.live {
        let action = selection.action(thread);
        let closed = thread.resolved || matches!(action, Some(decision::Actionable::Closed));
        if open
            && (closed
                || (matches!(thread.kind, Kind::Highlight)
                    && thread.body.is_empty()
                    && thread.replies.is_empty()))
        {
            continue;
        }
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str(&thread.id);
        if closed {
            out.push_str(" · resolved");
        }
        let outdated = if action.is_some() {
            selection.status(thread).outdated
        } else {
            thread.anchor.is_some() && thread.locate(&doc, m.row.version).is_none()
        };
        if outdated {
            out.push_str(" · outdated");
        }
        out.push('\n');
        out.push_str(&agent_message(
            &dir,
            &doc,
            thread,
            (&thread.id, &thread.body, action),
            &m,
            &ade,
            false,
        ));
        for reply in &thread.replies {
            use std::fmt::Write as _;
            writeln!(out, "Reply {}: {}", reply.id, reply.body).unwrap();
        }
    }
    Ok(out)
}
