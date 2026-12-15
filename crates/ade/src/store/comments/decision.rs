//! An answer is a Pin. Its Add record alone commits the decision, including
//! replacement and delivery suppression; Resolve records are for older readers.
use super::*;
use serde_json::{Value, json};

mod cards;
mod inbox;
mod selection;
pub use cards::Card;
pub use inbox::list;
pub(super) use selection::{Actionable, Selection};

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Decide {
    ask_sha: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    original_recipient: Option<String>,
    // Persist the label, not its current ordinal. Options can be reordered.
    choice: Option<String>,
    text: Option<String>,
    pub(super) replaces: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) displaced: Vec<String>,
    #[serde(default)]
    dismissed: bool,
    #[serde(default)]
    pub(super) via_agent: bool,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub(super) struct Submission {
    schema: String,
    answers_sha: String,
}

impl Submission {
    fn from_state(state: &form::FormState) -> Result<Self> {
        Ok(Self {
            schema: state.schema_hash.clone(),
            answers_sha: digest(&serde_json::to_vec(&state.answers)?),
        })
    }
}

impl Threads {
    fn submission(&self, stamp: &Submission) -> Option<&Thread> {
        self.live
            .iter()
            .rev()
            .find(|t| t.form.is_some())
            .filter(|t| t.form.as_ref() == Some(stamp))
    }
}

pub enum Response {
    Answer {
        choice: Option<String>,
        text: Option<String>,
        replace: Option<String>,
        via_agent: bool,
    },
    Dismiss,
}

struct Report {
    dir: PathBuf,
    meta: Meta,
    doc: Document,
    threads: Threads,
    form: Option<form::FormState>,
}

impl Report {
    // Caller holds the store lock across this read and any subsequent append.
    fn load(root: &Path, id: &str) -> Result<Self> {
        let dir = artifact(root, id)?;
        let meta = read_meta(&dir, id)?;
        let (doc, _) = read_revision(&revision_path(&dir, &meta), Some(&meta.report_sha256))?;
        let threads = Threads::read(&dir, id)?;
        let form = form::view_state(&dir, &doc);
        Ok(Self {
            dir,
            meta,
            doc,
            threads,
            form,
        })
    }

    fn selection(&self) -> Result<Selection<'_>> {
        Selection::new(
            &self.dir,
            &self.doc,
            self.meta.row.version,
            &self.threads,
            self.form.as_ref(),
        )
    }

    fn cards(&self) -> Result<Vec<Card>> {
        cards::derive(
            &self.meta.row,
            &self.doc,
            &self.selection()?,
            self.form.as_ref(),
        )
    }

    fn card(&self, key: &str) -> Result<Card> {
        self.cards()?
            .into_iter()
            .find(|card| card.key == format!("ade:{key}"))
            .with_context(|| format!("stale decision: no current card for {key}"))
    }

    fn write(&mut self, root: &Path, action: Action) -> Result<String> {
        append(root, &self.dir, &self.meta, &mut self.threads, action)
    }
}

pub fn view(
    root: &Path,
    row: &Row,
    doc: &Document,
    threads: &Threads,
    form: Option<&form::FormState>,
) -> Result<Vec<Card>> {
    let dir = artifact(root, &row.id)?;
    let selection = Selection::new(&dir, doc, row.version, threads, form)?;
    let mut cards = cards::derive(row, doc, &selection, form)?;
    for card in &mut cards {
        card.refresh_delivery(root)?;
    }
    Ok(cards)
}

fn parse_key(key: &str) -> Result<(&str, &str)> {
    key.strip_prefix("ade:")
        .unwrap_or(key)
        .split_once(':')
        .context("expected <artifact>:<block>")
}

pub(super) fn delivery_comment(
    dir: &Path,
    meta: &Meta,
    threads: &Threads,
    thread: &Thread,
) -> Result<Option<DeliveryComment>> {
    if !thread.may_be_answer() {
        return Ok(None);
    }
    let (_, doc, _) =
        inspect_revision(&revision_path(dir, meta), Some(&meta.report_sha256), false)?;
    let selection = Selection::read(dir, &doc, meta.row.version, threads)?;
    Ok(selection
        .is_answer(thread)
        .then(|| selection.status(thread)))
}

pub fn get(root: &Path, key: &str, ack: bool) -> Result<Card> {
    let (id, block) = parse_key(key)?;
    // Resolve the calling terminal outside the store lock. No identity is a read-only get.
    let reader = ack.then(author).and_then(|a| a.key());
    let _lock = lock(root, reader.is_some())?;
    let report = Report::load(root, id)?;
    let mut card = report.card(&format!("{id}:{block}"))?;
    if let Some(reader) = reader
        && report.meta.row.author.key().as_ref() == Some(&reader)
        && card.kind == "decision"
        && card.state == "answered"
        && let Some(id) = card.delivery_id()
    {
        let thread = report.threads.message(id)?.0;
        if let Some(d) = &thread.decide {
            // Older records have no author stamp. Never infer their recipient across revisions.
            let original = d
                .original_recipient
                .as_ref()
                .map_or(thread.version == report.meta.row.version, |key| {
                    key == &reader
                });
            if original {
                acknowledge(root, id, &report.meta.row.author)?;
            }
        }
    }
    card.refresh_delivery(root)?;
    Ok(card)
}

// Caller holds the exclusive store lock from selecting the answer through this write.
fn acknowledge(root: &Path, id: &str, owner: &Author) -> Result<()> {
    let path = root.join(".local/claims").join(id);
    let mut claim = match read_claim(&path)? {
        Some((mut claim, modified)) => {
            if claim.state == ClaimState::Delivered {
                return Ok(());
            }
            // A push may already be reserved for a human-selected alternate.
            let Some(r) = &claim.recipient else {
                return Ok(());
            };
            let target = Author {
                address: Some(r.address.clone()),
                machine: r.machine.clone(),
                created_ms: Some(r.created_ms),
                ..Author::default()
            };
            if target.key() != owner.key() {
                return Ok(());
            }
            claim.claimed_ms.get_or_insert_with(|| unix_ms(modified));
            claim
        }
        None => Claim {
            state: ClaimState::Delivered,
            acknowledged: true,
            token: None,
            route: None,
            claimed_ms: None,
            recipient: Some(Recipient {
                address: owner.address.clone().context("missing recipient address")?,
                machine: owner.machine.clone(),
                created_ms: owner.created_ms.context("missing recipient timestamp")?,
            }),
        },
    };
    claim.state = ClaimState::Delivered;
    claim.acknowledged = true;
    fs::create_dir_all(path.parent().unwrap())?;
    write_json(&path, &claim)
}

pub fn answer(root: &Path, key: &str, rev: &str, response: Response) -> Result<Value> {
    let (id, block) = parse_key(key)?;
    let key = format!("{id}:{block}");
    let _lock = lock(root, true)?;
    let mut report = Report::load(root, id)?;
    let mut card = report.card(&key)?;
    ensure!(card.rev == rev, "stale decision: reload {key}");
    ensure!(card.kind == "decision", "use fill for a form");
    let dismissed = matches!(response, Response::Dismiss);
    let (choice, text, replaces, via_agent) = match response {
        Response::Answer {
            choice,
            text,
            replace,
            via_agent,
        } => {
            let text = text.map(|t| t.trim().to_owned()).filter(|t| !t.is_empty());
            ensure!(
                choice.is_some() || text.is_some(),
                "provide --choice or --text"
            );
            (choice, text, replace, via_agent)
        }
        Response::Dismiss => (None, None, None, false),
    };
    if let Some(prior) = &replaces {
        ensure!(
            card.delivery_id() == Some(prior.as_str()),
            "stale decision: --replace must match the current delivery_id"
        );
    } else if card.answer.is_some() {
        card.refresh_delivery(root)?;
        return Ok(card.result(true));
    }
    let row = choice
        .as_ref()
        .map(|id| {
            card.options
                .iter()
                .position(|o| o["id"] == *id)
                .context("unknown decision choice")
        })
        .transpose()?;
    let mut anchor = Anchor {
        block: block.into(),
        row,
        quote: None,
        range: None,
    };
    let row_key = prepare_anchor(&report.doc, &mut anchor)?;
    let label = row_key.as_ref().map(|cells| cells[0].clone());
    let mut body = match &label {
        Some(label) => format!("이 안으로 결정합니다: {label}"),
        None if dismissed => "이 결정을 제외합니다.".into(),
        None => String::new(),
    };
    if let Some(note) = &text {
        if !body.is_empty() {
            body.push('\n');
        }
        body.push_str(note);
    }
    let mut displaced = report.selection()?.prior.remove(block).unwrap_or_default();
    displaced.retain(|id| Some(id) != replaces.as_ref());
    let decide = Decide {
        displaced: displaced.clone(),
        ask_sha: digest(card.question.as_bytes()),
        original_recipient: report.meta.row.author.key(),
        choice: label,
        text,
        replaces: replaces.clone(),
        via_agent,
        dismissed,
    };
    let new_id = report.write(
        root,
        Action::Add {
            kind: Kind::Pin,
            version: report.meta.row.version,
            body,
            anchor: Some(anchor),
            row_key,
            decide: Some(Box::new(decide)),
            form: None,
            entry: None,
            intent: None,
        },
    )?;
    for thread in replaces
        .into_iter()
        .chain(displaced)
        .chain((dismissed || via_agent).then_some(new_id))
    {
        if !report.threads.message(&thread)?.0.resolved {
            report.write(root, Action::Resolve { thread })?;
        }
    }
    Ok(report.card(&key)?.result(false))
}

pub fn deliver_form(root: &Path, id: &str) -> Result<Value> {
    let _lock = lock(root, true)?;
    let mut report = Report::load(root, id)?;
    let state = report
        .form
        .as_ref()
        .filter(|s| s.submitted_ms.is_some())
        .context("form has not been submitted")?;
    let stamp = Submission::from_state(state)?;
    if let Some(thread) = report.threads.submission(&stamp) {
        return Ok(json!({"already": true, "delivery_id": thread.id}));
    }
    let mut body = String::from("[투표/폼 응답]");
    for (name, field) in form::collect_fields(&report.doc) {
        if let Some(answer) = state.answers.get(name) {
            body.push_str(&format!(
                "\n- {}: {}",
                wire::cell_text(&field.label),
                answer.display_value()
            ));
        }
    }
    let delivery_id = report.write(
        root,
        Action::Add {
            kind: Kind::Feedback,
            version: report.meta.row.version,
            body,
            anchor: None,
            row_key: None,
            decide: None,
            form: Some(stamp),
            entry: None,
            intent: None,
        },
    )?;
    Ok(json!({"already": false, "delivery_id": delivery_id}))
}

pub(super) fn agent_message(out: &mut String, action: Actionable, thread: &Thread, ade: &str) {
    use std::fmt::Write as _;
    if matches!(action, Actionable::Closed) {
        out.push_str("현재 유효한 미처리 답변이 아닙니다. 실행하지 마세요.\n");
        return;
    }
    writeln!(
        out,
        "Decision: {} · 이미 처리한 ID면 무시하세요.",
        thread.id
    )
    .unwrap();
    if let Some(old) = thread
        .decide
        .as_ref()
        .and_then(|d| d.replaces.as_ref().or_else(|| d.displaced.last()))
    {
        writeln!(out, "이전 결정 {old}를 대체합니다.").unwrap();
    }
    if let Actionable::Pin(block, index) = action {
        let BlockData::Decision { question, rows, .. } = &block.data else {
            unreachable!()
        };
        writeln!(out, "질문: {}", wire::cell_text(question)).unwrap();
        if let Some(i) = index {
            let row = &rows[i];
            writeln!(
                out,
                "선택: {} · {}",
                wire::cell_text(&row.option),
                wire::cell_text(&row.consequence)
            )
            .unwrap();
            for (label, cell) in [("선택 후", &row.next), ("감수", &row.cost)] {
                if let Some(c) = cell {
                    writeln!(out, "{label}: {}", wire::cell_text(c)).unwrap();
                }
            }
        }
        if let Some(note) = thread.decide.as_ref().and_then(|d| d.text.as_ref()) {
            writeln!(
                out,
                "{}: {note}",
                if index.is_some() {
                    "메모"
                } else {
                    "직접 답변"
                }
            )
            .unwrap();
        }
    } else {
        writeln!(out, "{}", thread.body).unwrap();
    }
    writeln!(out, "사용자가 내린 결정에 따라 작업하세요. 보고서 문구 수정 요청이 아닙니다.\nReply: {ade} comment reply --resolve --body '<처리 결과>' -- {}", shell_arg(&thread.id)).unwrap();
}
