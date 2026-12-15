//! Select once by question, then by answer identity. A matching row alone is
//! not authority to deliver or execute an older message.
use super::*;

pub(in crate::store::comments) enum Actionable<'a> {
    Closed,
    Pin(&'a Block, Option<usize>),
    Submission,
}

#[derive(Default)]
pub(in crate::store::comments) struct Selection<'a> {
    pub(super) pins: HashMap<&'a str, (&'a Thread, Option<usize>)>,
    pub(super) feedback: Option<&'a Thread>,
    // Includes answers whose option has disappeared. The next Add for that
    // question permanently retires these IDs even if the option returns.
    pub(super) prior: HashMap<&'a str, Vec<String>>,
    targets: HashMap<&'a str, &'a Block>,
    // Legacy syntax is only a hint. A confirmed non-decision row remains a
    // normal Pin; unavailable original revisions stay blocked, never executed.
    legacy: HashSet<&'a str>,
}

impl Thread {
    fn legacy_choice(&self) -> Option<&str> {
        self.anchor.as_ref()?.row?;
        let label = self.body.strip_prefix("이 안으로 결정합니다: ")?;
        (self.kind == Kind::Pin
            && self
                .row_key
                .as_ref()
                .is_none_or(|key| key.first().is_some_and(|s| s == label)))
        .then_some(label)
    }

    pub(super) fn may_be_answer(&self) -> bool {
        self.decide.is_some() || self.form.is_some() || self.legacy_choice().is_some()
    }
}

impl<'a> Selection<'a> {
    pub(super) fn new(
        dir: &Path,
        doc: &'a Document,
        version: u64,
        threads: &'a Threads,
        form: Option<&form::FormState>,
    ) -> Result<Self> {
        let mut selected = Self::default();
        if let Some(state) = form.filter(|s| s.submitted_ms.is_some()) {
            selected.feedback = threads.submission(&Submission::from_state(state)?);
        }
        let mut originals = HashMap::new();
        // Live threads retain Add sequence order. Supersession survives Delete.
        for thread in &threads.live {
            if threads.superseded.contains(&thread.id) {
                if thread.decide.is_none() {
                    selected.legacy.insert(&thread.id);
                }
                continue;
            }
            let Some(anchor) = &thread.anchor else {
                continue;
            };
            let (ask_sha, label) = if let Some(d) = &thread.decide {
                (d.ask_sha.clone(), d.choice.as_deref())
            } else if let Some(label) = thread.legacy_choice() {
                let original = if thread.version == version {
                    doc
                } else {
                    let stored = originals.entry(thread.version).or_insert_with(|| {
                        let path = dir.join("v").join(thread.version.to_string());
                        inspect_revision(&path, None, false)
                            .ok()
                            .map(|(_, doc, _)| doc)
                    });
                    let Some(stored) = stored else {
                        selected.legacy.insert(&thread.id);
                        continue;
                    };
                    stored
                };
                let Ok(block) = find_block(original, &anchor.block) else {
                    selected.legacy.insert(&thread.id);
                    continue;
                };
                let BlockData::Decision { question, rows, .. } = &block.data else {
                    continue;
                };
                if !anchor
                    .row
                    .and_then(|i| rows.get(i))
                    .is_some_and(|r| wire::cell_text(&r.option) == label)
                {
                    continue;
                }
                selected.legacy.insert(&thread.id);
                (digest(wire::cell_text(question).as_bytes()), Some(label))
            } else {
                continue;
            };
            let Some(block) = same_question(doc, anchor, &ask_sha) else {
                continue;
            };
            selected
                .prior
                .entry(&block.id)
                .or_default()
                .push(thread.id.clone());
            let choice = if let Some(label) = label {
                let Some(index) = option_index(block, anchor, label) else {
                    continue;
                };
                Some(index)
            } else {
                None
            };
            selected.pins.insert(&block.id, (thread, choice));
            selected.targets.insert(&thread.id, block);
        }
        Ok(selected)
    }

    pub(in crate::store::comments) fn read(
        dir: &Path,
        doc: &'a Document,
        version: u64,
        threads: &'a Threads,
    ) -> Result<Self> {
        let form = form::view_state(dir, doc);
        Self::new(dir, doc, version, threads, form.as_ref())
    }

    fn current(&self, thread: &Thread) -> Option<Actionable<'a>> {
        if thread.form.is_some() {
            return self
                .feedback
                .filter(|t| t.id == thread.id)
                .map(|_| Actionable::Submission);
        }
        let block = self.targets.get(thread.id.as_str())?;
        let (winner, choice) = self.pins.get(block.id.as_str())?;
        (winner.id == thread.id).then_some(Actionable::Pin(block, *choice))
    }

    pub(super) fn is_answer(&self, thread: &Thread) -> bool {
        thread.decide.is_some() || thread.form.is_some() || self.legacy.contains(thread.id.as_str())
    }

    pub(in crate::store::comments) fn action(&self, thread: &Thread) -> Option<Actionable<'a>> {
        if !self.is_answer(thread) {
            return None;
        }
        let closed = thread.resolved
            || thread
                .decide
                .as_ref()
                .is_some_and(|d| d.dismissed || d.via_agent);
        Some(
            self.current(thread)
                .filter(|_| !closed)
                .unwrap_or(Actionable::Closed),
        )
    }

    pub(in crate::store::comments) fn status(&self, thread: &Thread) -> DeliveryComment {
        DeliveryComment {
            exists: true,
            resolved: matches!(self.action(thread), Some(Actionable::Closed)),
            outdated: self.current(thread).is_none(),
        }
    }
}

fn same_question<'a>(doc: &'a Document, anchor: &Anchor, ask_sha: &str) -> Option<&'a Block> {
    let matches = |block: &Block| {
        matches!(&block.data, BlockData::Decision { question, .. }
        if digest(wire::cell_text(question).as_bytes()) == ask_sha)
    };
    if let Some(block) = doc.blocks().find(|b| b.id == anchor.block) {
        return matches(block).then_some(block);
    }
    let mut candidates = doc.blocks().filter(|b| matches(b));
    let unique = candidates.next()?;
    candidates.next().is_none().then_some(unique)
}

fn option_index(block: &Block, anchor: &Anchor, label: &str) -> Option<usize> {
    let BlockData::Decision { rows, .. } = &block.data else {
        return None;
    };
    if block.id == anchor.block
        && let Some(index) = anchor.row
        && rows
            .get(index)
            .is_some_and(|r| wire::cell_text(&r.option) == label)
    {
        return Some(index);
    }
    // patch preserves the block ID even when option rows move.
    let mut hits = rows
        .iter()
        .enumerate()
        .filter(|(_, r)| wire::cell_text(&r.option) == label);
    let (index, _) = hits.next()?;
    hits.next().is_none().then_some(index)
}
