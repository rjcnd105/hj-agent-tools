use crate::{
    model::{BlockData, Document},
    overview, report, wire,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub const VERSION: u32 = 2;
pub const FILE: &str = "face.json";
// The cache lifecycle is independent of the public face wire schema. Bump this
// for interpretation changes before regenerating the locked face goldens.
const PROJECTION: u32 = 2;

#[derive(Deserialize, Serialize)]
pub struct CachedFace {
    projection: u32,
    #[serde(flatten)]
    face: Face,
}

impl CachedFace {
    pub fn new(doc: &Document) -> Self {
        Self {
            projection: PROJECTION,
            face: Face::from_document(doc),
        }
    }

    pub fn current(self) -> Option<Face> {
        (self.projection == PROJECTION && self.face.face == VERSION && self.face.has_content())
            .then_some(self.face)
    }
}

#[derive(Deserialize, Serialize)]
pub struct Face {
    pub face: u32,
    status_label: String,
    title: String,
    verdict: String,
    ask: Option<String>,
    block: Option<Value>,
    #[serde(rename = "as")]
    mode: Option<String>,
    lead: Option<String>,
}

impl Face {
    pub fn header(status: &str, title: &str, verdict: &str, ask: Option<&str>) -> Self {
        let title = plain(title);
        let verdict = plain(verdict);
        let lead = report::first_sentence(if verdict.trim().is_empty() {
            &title
        } else {
            &verdict
        })
        .trim()
        .to_owned();
        Self {
            face: VERSION,
            status_label: wire::status_label(status).into(),
            title,
            verdict,
            ask: ask.map(plain),
            block: None,
            mode: None,
            lead: (!lead.is_empty()).then(|| clip_lead(lead)),
        }
    }

    fn has_content(&self) -> bool {
        self.block.is_some() || self.lead.as_deref().is_some_and(|s| !s.trim().is_empty())
    }

    pub fn from_document(doc: &Document) -> Self {
        let h = &doc.header;
        let mut face = Self::header(
            &h.status,
            &h.title,
            &h.verdict,
            (h.ask != "none").then_some(h.ask.as_str()),
        );
        let sections = doc.sections.iter().filter(|s| s.level == 2);
        // Use the viewer's projection rules, in document order. Rank is only a fold order.
        if let Some((b, mode)) = sections
            .clone()
            .flat_map(|s| &s.blocks)
            .find_map(|b| overview::projection_mode(b).map(|mode| (b, mode)))
        {
            face.block = Some(clip(wire::block_for_face(b)));
            face.mode = Some(mode.into());
            face.lead = None;
        } else if let Some(lead) = sections
            .into_iter()
            .next()
            .and_then(report::section_lead)
            .and_then(|raw| nonblank(plain(&raw)))
            .or_else(|| fallback_lead(doc))
        {
            face.lead = Some(clip_lead(lead));
        }
        face
    }
}

fn plain(raw: &str) -> String {
    wire::inline_text(&wire::Text::parse(raw).into_string())
}

fn nonblank(s: String) -> Option<String> {
    (!s.trim().is_empty()).then_some(s)
}

fn clip_lead(mut text: String) -> String {
    // Clip after removing formatting so the limit does not cut a Markdown delimiter.
    let mut chars = text.char_indices();
    if let Some((end, _)) = chars.nth(139)
        && chars.next().is_some()
    {
        text.truncate(end);
        text.push('…');
    }
    text
}

fn fallback_lead(doc: &Document) -> Option<String> {
    let table = doc.blocks().find_map(|b| {
        let BlockData::Table { table, .. } = &b.data else {
            return None;
        };
        let row = table.rows.first()?;
        let cells = row
            .cells
            .iter()
            .map(|c| wire::plain_label(c).into_string())
            .collect::<Vec<_>>();
        cells
            .iter()
            .any(|s| !s.trim().is_empty())
            .then(|| cells.join(" · "))
    });
    let prose = || {
        doc.blocks().filter_map(|b| match &b.data {
            BlockData::Prose { markdown } => Some(markdown.trim()),
            _ => None,
        })
    };
    table
        .or_else(|| {
            prose().find_map(|md| {
                let mut lines = md
                    .split(['\n', '\r'])
                    .filter(|line| !line.trim().is_empty());
                let item = report::list_item(lines.next()?)?;
                let text = std::iter::once(item)
                    .chain(lines.take_while(|line| report::list_item(line).is_none()))
                    .map(str::trim)
                    .collect::<Vec<_>>()
                    .join(" ");
                nonblank(plain(&text))
            })
        })
        .or_else(|| {
            prose().find_map(|md| {
                if report::fence(md).is_some() {
                    return None;
                }
                let text = md
                    .lines()
                    .map(|line| line.trim_start().trim_start_matches(['>', '#']).trim())
                    .collect::<Vec<_>>()
                    .join(" ");
                nonblank(plain(report::first_sentence(&text)))
            })
        })
}

fn array(value: &mut Value) -> &mut Vec<Value> {
    value.as_array_mut().expect("schema 1 block array")
}

fn clip(mut block: Value) -> Value {
    match block["kind"].as_str().expect("schema 1 block kind") {
        "stats" => array(&mut block["rows"]).truncate(2),
        "trace" => {
            let rows = array(&mut block["rows"]);
            if rows.iter().any(|r| r["bad"] == true) {
                rows.retain(|r| r["bad"] == true);
            }
            rows.truncate(2);
            block["phases"] = json!([]);
        }
        "compare" => {
            array(&mut block["cols"]).truncate(3);
            let rows = array(&mut block["rows"]);
            // Schema 1 already puts the picked row first.
            rows.truncate(1);
            if let Some(row) = rows.first_mut() {
                array(&mut row["cells"]).truncate(3);
            }
        }
        "decision" => {
            array(&mut block["opts"]).truncate(3);
            block["defer"] = Value::Null;
        }
        "states" => {
            for k in ["head", "rows", "state_cols"] {
                block[k] = json!([]);
            }
            for g in array(&mut block["band"]["groups"]) {
                g["items"] = json!([]);
            }
        }
        "form" => {
            array(&mut block["fields"]).truncate(2);
        }
        _ => unreachable!("only overview blocks can be projected into a face"),
    }
    if let Some(title) = block["title"].as_str() {
        block["title"] = json!(plain(title));
    }
    strip_text_fields(&mut block);
    block
}

fn strip_text_fields(value: &mut Value) {
    match value {
        Value::Object(obj) => {
            if let Some(t) = obj.get_mut("t") {
                *t = json!(wire::inline_text(t.as_str().expect("schema 1 text")));
                for k in ["md", "marks", "tag"] {
                    obj.remove(k);
                }
            }
            for child in obj.values_mut() {
                strip_text_fields(child);
            }
        }
        Value::Array(array) => array.iter_mut().for_each(strip_text_fields),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make(body: &str) -> Value {
        let source = format!(
            "# **Cache** changes query time\n> Latency fell: 90ms -> !30ms.\nstatus: needs-decision\nask: Review [the plan](https://example.com) · `5 minutes`\nrisk: none\ngaps: none\n\n## The first section wins\n{body}\n"
        );
        let (doc, ds) = report::parse(&source);
        assert!(
            !ds.iter().any(|d| d.level == report::Level::Error),
            "{ds:?}"
        );
        serde_json::to_value(Face::from_document(&doc)).unwrap()
    }

    #[test]
    fn face_uses_the_first_projection_not_the_highest_rank() {
        let f = make(
            "::stats title=\"**Numbers**\"\n!**Hot** | 12ms | See `p->field` (예시)\nCold | 22ms\nHidden | 9ms\n::\n\n## This decision has rank one\n::decision\nWhat do we do?\n- A | Keep it\n::",
        );
        assert_eq!(f["title"], "Cache changes query time");
        assert_eq!(f["verdict"], "Latency fell: 90ms → 30ms.");
        assert_eq!(f["ask"], "Review the plan · 5 minutes");
        assert_eq!(f["block"]["kind"], "stats");
        assert_eq!(f["block"]["title"], "Numbers");
        assert_eq!(f["block"]["rows"].as_array().unwrap().len(), 2);
        assert_eq!(f["block"]["rows"][0]["label"], json!({"t":"Hot","m":"!"}));
        assert_eq!(f["block"]["rows"][0]["note"], json!({"t":"See p->field"}));
    }

    #[test]
    fn trace_face_clips_bottlenecks_or_uses_the_first_two_rows() {
        for (rows, expected) in [
            (
                "14:00 @A | Normal\n!14:01 @A | One\n!14:02 @B | Two\n!14:03 @B | Three",
                ["14:01", "14:02"],
            ),
            (
                "14:00 @A | Normal\n14:01 @A | One\n14:02 @B | Two",
                ["14:00", "14:01"],
            ),
        ] {
            let f = make(&format!("::trace\npath: A -> B\n~ Measured\n{rows}\n::"));
            assert_eq!(f["as"], "bad");
            let b = &f["block"];
            assert_eq!(b["phases"], json!([]));
            assert_eq!(b["path"]["nodes"][1]["name"], "B");
            assert_eq!(
                b["rows"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|r| r["time"].as_str().unwrap())
                    .collect::<Vec<_>>(),
                expected
            );
        }
    }

    #[test]
    fn choice_faces_keep_the_pick_and_limit_visible_options() {
        let f = make(
            "::compare pick=B\n| Option | P1 | P2 | P3 | P4 |\n|---|---|---|---|---|\n| A | 1 | 2 | 3 | 4 |\n| B | 5 | 6 | 7 | 8 |\n::",
        );
        let b = &f["block"];
        assert_eq!(b["cols"].as_array().unwrap().len(), 3);
        assert_eq!(b["rows"].as_array().unwrap().len(), 1);
        assert_eq!(b["rows"][0]["name"]["t"], "B");
        assert_eq!(b["rows"][0]["cells"].as_array().unwrap().len(), 3);
        let f = make(
            "::decision pick=B defer=\"Tomorrow: wait\"\nWhat should be approved?\n- A | First\n- B | Second\n- C | Third\n- D | Fourth\n::",
        );
        let b = &f["block"];
        assert_eq!(b["opts"].as_array().unwrap().len(), 3);
        assert_eq!(b["opts"][1]["pick"], true);
        assert!(b["defer"].is_null());
    }
}
