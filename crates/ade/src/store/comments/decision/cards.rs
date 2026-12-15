use super::*;

#[derive(Serialize, Deserialize)]
pub struct Card {
    v: u8,
    pub(super) key: String,
    owner: String,
    pub(super) kind: String,
    category: String,
    pub(super) state: String,
    pub(super) rev: String,
    pub(super) question: String,
    context: Option<String>,
    pub(super) options: Vec<Value>,
    recommend: Option<Value>,
    while_pending: String,
    proceed_with: Option<String>,
    defer: Option<Value>,
    reason: Option<String>,
    importance: Option<u8>,
    source: Value,
    recipient: Option<Value>,
    report: Value,
    url: Option<String>,
    artifact: Option<String>,
    created_ms: u64,
    pub(super) updated_ms: u64,
    pub(super) answer: Option<Answer>,
    linked: Vec<String>,
}

#[derive(Serialize, Deserialize)]
pub(super) struct Answer {
    choice: Option<String>,
    text: Option<String>,
    at_ms: i64,
    by: String,
    delivery_id: Option<String>,
    delivery: Option<Delivery>,
}

#[derive(Serialize, Deserialize)]
struct Delivery {
    #[serde(flatten)]
    status: DeliveryStatus,
    recipient: Option<Recipient>,
}

impl Delivery {
    fn new(comment: DeliveryComment, via_agent: bool) -> Self {
        Self {
            status: DeliveryStatus::empty(
                if via_agent { "delivered" } else { "unclaimed" },
                comment,
            ),
            recipient: None,
        }
    }
}

impl Card {
    fn new(row: &Row, block: &Block, question: String, rev: String) -> Self {
        let author = &row.author;
        let kind = block.data.kind();
        let key = if kind == "form" { "form" } else { &block.id };
        Self {
            v: 1, key: format!("ade:{}:{key}", row.id), owner: "ade".into(), kind: kind.into(),
            category: "decision".into(), state: "open".into(), rev, question, context: None,
            options: vec![], recommend: None, while_pending: "hold".into(), proceed_with: None,
            defer: None, reason: None, importance: None,
            source: json!({"run":null, "slice":null, "project_root":author.cwd, "parent":null, "from":author.name}),
            recipient: author.key().map(|_| json!({"address":author.address, "machine":author.machine, "created_ms":author.created_ms, "name":author.name})),
            report: json!({"id":row.id, "block":block.id, "title":row.title, "version":row.version}),
            url: None, artifact: None, created_ms: row.published_ms, updated_ms: row.published_ms,
            answer: None, linked: vec![],
        }
    }

    pub(super) fn delivery_id(&self) -> Option<&str> {
        self.answer.as_ref()?.delivery_id.as_deref()
    }

    pub(super) fn result(&self, already: bool) -> Value {
        json!({"state":self.state, "already":already, "delivery_id":self.delivery_id(), "answer":self.answer})
    }

    // Receipts change independently of the report and never belong in its cache.
    pub(super) fn refresh_delivery(&mut self, root: &Path) -> Result<()> {
        if let Some(Answer {
            delivery: Some(delivery),
            delivery_id: Some(id),
            ..
        }) = &mut self.answer
            && delivery.status.state == "unclaimed"
        {
            split_id(id)?;
            (delivery.status, delivery.recipient) = receipt(root, id, delivery.status.comment)?;
        }
        Ok(())
    }

    fn apply(&mut self, thread: &Thread, choice: Option<usize>, status: DeliveryComment) {
        let d = thread.decide.as_deref();
        let via_agent = d.is_some_and(|d| d.via_agent);
        let dismissed = d.is_some_and(|d| d.dismissed);
        self.state = if dismissed {
            "dismissed"
        } else if status.resolved {
            "done"
        } else {
            "answered"
        }
        .into();
        self.updated_ms = self.updated_ms.max(thread.updated_ms as u64);
        self.answer = Some(Answer {
            choice: choice.map(|i| i.to_string()),
            text: d.and_then(|d| d.text.clone()),
            at_ms: thread.created_ms,
            by: "human".into(),
            delivery_id: Some(thread.id.clone()),
            delivery: match d {
                None => None,
                Some(_) if dismissed => None,
                Some(_) => Some(Delivery::new(status, via_agent)),
            },
        });
    }
}

pub(super) fn derive(
    row: &Row,
    doc: &Document,
    selection: &Selection,
    form: Option<&form::FormState>,
) -> Result<Vec<Card>> {
    let mut cards = Vec::new();
    let mut form = form;
    for block in doc.blocks() {
        match &block.data {
            BlockData::Decision {
                question,
                rows,
                picked_row,
                defer,
                ..
            } => {
                let question = wire::cell_text(question);
                let labels: Vec<_> = rows.iter().map(|r| wire::cell_text(&r.option)).collect();
                let rev = digest(&serde_json::to_vec(&(&question, &labels))?)[..16].to_owned();
                let mut card = Card::new(row, block, question, rev);
                card.options = rows.iter().enumerate().map(|(i,r)| json!({
                    "id":i.to_string(), "label":labels[i], "summary":wire::cell_text(&r.consequence),
                    "gain":r.gain.as_ref().map(wire::cell_text), "cost":r.cost.as_ref().map(wire::cell_text),
                    "next":r.next.as_ref().map(wire::cell_text), "revert":r.revert.as_ref().map(wire::cell_text),
                })).collect();
                card.recommend = picked_row.map(|i| json!({"id":i.to_string(), "why":null}));
                card.defer = defer
                    .as_ref()
                    .map(|d| json!({"when":d.when,"what":wire::cell_text(&d.what)}));
                if let Some(&(thread, choice)) = selection.pins.get(block.id.as_str()) {
                    card.apply(thread, choice, selection.status(thread));
                }
                cards.push(card);
            }
            BlockData::Form { .. } => {
                let Some(state) = form.take() else { continue };
                let question = format!("응답할 항목 {}개", form::collect_fields(doc).len());
                let mut card = Card::new(row, block, question, state.schema_hash.clone());
                card.updated_ms = card.updated_ms.max(state.updated_ms as u64);
                if let Some(at_ms) = state.submitted_ms {
                    let feedback = selection.feedback;
                    let status = feedback.map(|t| selection.status(t));
                    card.state = if status.is_some_and(|s| s.resolved) {
                        "done"
                    } else {
                        "answered"
                    }
                    .into();
                    if let Some(t) = feedback {
                        card.updated_ms = card.updated_ms.max(t.updated_ms as u64);
                    }
                    card.answer = Some(Answer {
                        choice: None,
                        text: None,
                        at_ms,
                        by: "human".into(),
                        delivery_id: feedback.map(|t| t.id.clone()),
                        delivery: status.map(|s| Delivery::new(s, false)),
                    });
                }
                cards.push(card);
            }
            _ => {}
        }
    }
    Ok(cards)
}
