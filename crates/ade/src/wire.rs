use crate::{
    media,
    model::*,
    overview,
    report::{self, Diagnostic, Level},
    store::{
        Author, Row,
        comments::{Pin, Thread},
        form::FormState,
    },
};
use serde::Serialize;
use serde_json::{Value, json};
use std::{borrow::Cow, path::Path, sync::LazyLock};

#[derive(Serialize)]
pub struct View {
    schema: u8,
    id: String,
    version: u64,
    published_ms: u64,
    author: Author,
    head: Head,
    overview: overview::Overview,
    sections: Vec<SectionWire>,
    pub pins: Vec<Pin>,
    pub feedback: Vec<Thread>,
    pub history: Vec<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub form: Option<FormState>,
    warnings: Vec<Warning>,
}
#[derive(Serialize)]
struct Head {
    title: Text,
    #[serde(skip_serializing_if = "Option::is_none")]
    goal: Option<Text>,
    status: String,
    status_label: &'static str,
    verdict: Text,
    ask: Option<Text>,
    risk: Option<Text>,
    gaps: Vec<Text>,
}
#[derive(Serialize)]
struct SectionWire {
    id: String,
    title: Option<Text>,
    level: u8,
    blocks: Vec<BlockWire>,
}
#[derive(Serialize)]
struct BlockWire {
    id: String,
    kind: &'static str,
    title: Option<String>,
    ln: [usize; 2],
    #[serde(flatten)]
    data: Value,
}
#[derive(Serialize)]
struct Warning {
    ln: usize,
    code: &'static str,
    msg: String,
}

#[derive(Serialize)]
pub struct Text {
    t: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    md: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    m: Option<&'static str>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    marks: Vec<(usize, usize, &'static str)>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tag: Option<&'static str>,
}
fn marker(m: Mark) -> &'static str {
    match m {
        Mark::Anomaly => "!",
        Mark::Good => "+",
        Mark::Unknown => "?",
        Mark::Inferred => "추정",
        Mark::Example => "예시",
        Mark::Highlight => "hl",
    }
}
fn utf16(s: &str) -> usize {
    s.encode_utf16().count()
}
fn byte(s: &str, i: usize) -> usize {
    let mut units = 0;
    for (b, ch) in s.char_indices() {
        if i <= units {
            return b;
        }
        units += ch.len_utf16();
    }
    s.len()
}

impl Text {
    pub fn parse(raw: &str) -> Self {
        Self::cell(&report::cell(raw))
    }
    pub fn into_string(self) -> String {
        self.t
    }
    fn cell(c: &Cell) -> Self {
        static MD: LazyLock<regex::Regex> = LazyLock::new(|| {
            regex::Regex::new(r"\*\*[^*]+\*\*|\*[^*\s][^*]*\*|\[[^\]]+\]\([^)]+\)").unwrap()
        });
        let (t, m, marks, tag) = clean(c, false);
        Self {
            md: (!c.code_ranges.is_empty() || MD.is_match(&t)).then_some(true),
            t,
            m,
            marks,
            tag,
        }
    }
    fn opt(c: &Cell) -> Option<Self> {
        (!c.raw.is_empty()).then(|| Self::cell(c))
    }
}

pub fn inline_text(value: &str) -> String {
    use markdown::mdast::Node;

    fn append(node: &Node, plain: &mut String) {
        if let Some(children) = node.children() {
            for child in children {
                append(child, plain);
            }
            return;
        }
        match node {
            Node::Text(text) => plain.push_str(&text.value),
            Node::InlineCode(code) => plain.push_str(&code.value),
            Node::Image(image) => plain.push_str(&image.alt),
            Node::Html(html) => plain.push_str(&html.value),
            Node::Break(_) => plain.push(' '),
            _ => {}
        }
    }

    let Ok(ast) = markdown::to_mdast(value, &report::inline_markdown_options()) else {
        return value.to_owned();
    };
    let mut plain = String::with_capacity(value.len());
    append(&ast, &mut plain);
    plain
}

type Marks = Vec<(usize, usize, &'static str)>;
fn clean(c: &Cell, prose: bool) -> (String, Option<&'static str>, Marks, Option<&'static str>) {
    let mut t = String::new();
    let mut m = None;
    let mut tag = None;
    let mut marks = vec![];
    let mut at = 0;
    // Normalize ordinary text as it is emitted so mark offsets index the final
    // string. Copy literal byte ranges unchanged, even if a mark splits a span.
    let append = |out: &mut String, mut start: usize, end: usize| {
        let plain = |out: &mut String, s: &str| {
            if s.contains("->") {
                out.push_str(&s.replace("->", "→"));
            } else {
                out.push_str(s);
            }
        };
        let next_code = c.code_ranges.partition_point(|r| r.end <= start);
        for range in c.code_ranges[next_code..]
            .iter()
            .take_while(|r| r.start < end)
        {
            let literal_start = range.start.max(start);
            let literal_end = range.end.min(end);
            plain(out, &c.raw[start..literal_start]);
            out.push_str(&c.raw[literal_start..literal_end]);
            start = literal_end;
        }
        plain(out, &c.raw[start..end]);
    };
    for span in &c.marks {
        let a = byte(&c.raw, span.range.start);
        let z = byte(&c.raw, span.range.end);
        if a < at || a >= z {
            continue;
        }
        append(&mut t, at, a);
        if c.raw[a..z].starts_with(":mark[")
            && let Some(close_rel) = c.raw[a + 6..z].find(']')
        {
            let start = utf16(&t);
            let inner_start = a + 6;
            let inner_end = inner_start + close_rel;
            append(&mut t, inner_start, inner_end);
            if utf16(&t) > start {
                marks.push((start, utf16(&t), marker(span.mark)));
            }
        } else if matches!(span.mark, Mark::Inferred | Mark::Example) {
            if prose {
                let lead = t.trim_end();
                let start = lead
                    .char_indices()
                    .rev()
                    .find(|&(i, ch)| {
                        matches!(ch, '.' | '!' | '?')
                            && lead[i + 1..].starts_with(char::is_whitespace)
                    })
                    .map_or(0, |(i, _)| i + 1);
                let before = &lead[..start];
                let sentence = &lead[start..];
                if !sentence.trim().is_empty() {
                    marks.push((
                        utf16(before)
                            + utf16(&sentence[..sentence.len() - sentence.trim_start().len()]),
                        utf16(lead),
                        marker(span.mark),
                    ));
                }
                t.push_str(&c.raw[a..z]);
            } else {
                tag = Some(marker(span.mark));
            }
        } else {
            let start = utf16(&t);
            let value = c.raw[a + 1..z].trim_start();
            append(&mut t, z - value.len(), z);
            if a == 0 && !prose {
                m = Some(marker(span.mark));
            } else if !value.is_empty() {
                marks.push((start, utf16(&t), marker(span.mark)));
            }
        }
        at = z;
    }
    append(&mut t, at, c.raw.len());
    if !prose {
        t.truncate(t.trim_end().len());
    }
    (t, m, marks, tag)
}

#[derive(Serialize)]
pub struct ProseView<'a> {
    sub: &'static str,
    pub md: Cow<'a, str>,
    marks: Marks,
}

/// Header fields that readers can select, pin, and highlight directly in the
/// overview. Offsets use UTF-16 code units against the exact wire text
/// rendered by `Head` (`Text::parse(...)`).
pub fn head_anchor(doc: &Document, id: &str) -> Option<(String, &'static str, String)> {
    match id {
        "head:verdict" if !doc.header.verdict.is_empty() => Some((
            Text::parse(&doc.header.verdict).into_string(),
            "결론",
            format!("> {}", doc.header.verdict),
        )),
        "head:goal" if !doc.header.goal.is_empty() && doc.header.goal != "none" => Some((
            Text::parse(&doc.header.goal).into_string(),
            "목표",
            format!("goal: {}", doc.header.goal),
        )),
        "head:ask" if !doc.header.ask.is_empty() && doc.header.ask != "none" => Some((
            Text::parse(&doc.header.ask).into_string(),
            "할 일",
            format!("ask: {}", doc.header.ask),
        )),
        "head:risk" if !doc.header.risk.is_empty() && doc.header.risk != "none" => Some((
            Text::parse(&doc.header.risk).into_string(),
            "결론이 달라질 수 있는 조건",
            format!("risk: {}", doc.header.risk),
        )),
        _ => None,
    }
}

/// Both the TextView and its pins use this projection and its UTF-16 offsets.
pub fn prose_view(block: &Block) -> Option<ProseView<'_>> {
    match &block.data {
        BlockData::Prose { markdown } => Some(prose(markdown, false)),
        BlockData::Table { markdown, .. } => Some(prose(markdown, true)),
        _ => None,
    }
}

fn prose(md: &str, tabular: bool) -> ProseView<'_> {
    let sub = report::prose_kind(md, tabular);
    if sub == "code" {
        return ProseView {
            sub,
            md: Cow::Borrowed(md),
            marks: vec![],
        };
    }
    let mut clean_md = String::new();
    let mut marks = vec![];
    let md = md.replace("\r\n", "\n").replace('\r', "\n");
    let code_ranges = report::inline_code_ranges(&md);
    let mut line_start = 0;
    let mut offset = 0;
    for line in md.split_inclusive('\n') {
        let l = line.strip_suffix('\n').unwrap_or(line);
        let trimmed = l.trim_start();
        // Do not reinterpret a Markdown list bullet as an ADE good mark.
        let start = l.len() - trimmed.len() + if trimmed.starts_with("+ ") { 2 } else { 0 };
        let end = l.trim_end().len().max(start);
        let before = &l[..start];
        clean_md.push_str(before);
        offset += utf16(before);
        let a = line_start + start;
        let z = line_start + end;
        // A Markdown code span can cross lines; intersect those ranges with this line.
        let next_code = code_ranges.partition_point(|r| r.end <= a);
        let literals = code_ranges[next_code..]
            .iter()
            .take_while(|r| r.start < z)
            .map(|r| r.start.max(a) - a..r.end.min(z) - a)
            .collect();
        let c = report::cell_with_literals(&l[start..end], literals);
        let (t, _, spans, _) = clean(&c, true);
        clean_md.push_str(&t);
        let after = &line[end..];
        clean_md.push_str(after);
        marks.extend(
            spans
                .into_iter()
                .map(|(a, z, m)| (a + offset, z + offset, m)),
        );
        offset += utf16(&t) + utf16(after);
        line_start += line.len();
    }
    ProseView {
        sub,
        md: Cow::Owned(clean_md),
        marks,
    }
}

fn bars(cells: &[Cell]) -> Option<Vec<f64>> {
    if cells.len() < 2 {
        return None;
    }
    let first = cells.first()?.quantity.as_ref()?;
    let values = cells
        .iter()
        .map(|c| {
            c.quantity
                .as_ref()
                .filter(|q| q.unit == first.unit && q.value >= 0.)
                .map(|q| q.value)
        })
        .collect::<Option<Vec<_>>>()?;
    let max = values.iter().copied().fold(0., f64::max);
    Some(values.into_iter().map(|v| ratio(v, max)).collect())
}
fn ratio(n: f64, denom: f64) -> f64 {
    if denom > 0. {
        (n / denom).clamp(0., 1.)
    } else {
        0.
    }
}

fn duration(ms: i64) -> String {
    let s = (ms as f64 / 1000.).round() as i64;
    let (d, h, m, s) = (s / 86400, s % 86400 / 3600, s % 3600 / 60, s % 60);
    if d > 0 {
        if h > 0 {
            format!("{d}일 {h}시간")
        } else {
            format!("{d}일")
        }
    } else if h > 0 {
        if m > 0 {
            format!("{h}시간 {m}분")
        } else {
            format!("{h}시간")
        }
    } else if m > 0 {
        if s > 0 && m < 10 {
            format!("{m}분 {s}초")
        } else {
            format!("{m}분")
        }
    } else {
        format!("{s}초")
    }
}
fn phases(rows: &[TraceRow], phases: &[Phase]) -> (Vec<Value>, Option<String>) {
    let mut intervals = Vec::new();
    for (i, p) in phases.iter().enumerate() {
        let end = phases.get(i + 1).map_or(rows.len(), |q| q.start);
        let mut own = rows[p.start..end].iter().filter(|r| r.ms.is_some());
        let Some(from) = own.next() else {
            continue;
        };
        let to = rows[end..]
            .iter()
            .find(|r| r.ms.is_some())
            .or_else(|| own.next_back())
            .unwrap_or(from);
        intervals.push((p, end, from, to, to.ms.unwrap() - from.ms.unwrap()));
    }
    let Some((_, _, a, _, _)) = intervals.first() else {
        return (vec![], None);
    };
    let span = intervals.last().unwrap().3.ms.unwrap() - a.ms.unwrap();
    if span <= 0 {
        return (vec![], None);
    }
    let longest = intervals
        .iter()
        .enumerate()
        .max_by_key(|(i, p)| (p.4, std::cmp::Reverse(*i)))
        .unwrap()
        .0;
    let values = intervals.into_iter().enumerate().map(|(i, (p, end, from, to, len))| json!({
        "name": p.name, "rows": [p.start, end], "dur": duration(len), "share": ratio(len as f64, span as f64),
        "from": from.time, "to": to.time, "longest": longest == i
    })).collect();
    (values, Some(duration(span)))
}

fn stats_value(c: &Cell) -> (String, Option<&'static str>) {
    let text = Text::cell(c);
    (inline_text(&text.t), text.m)
}

fn state_text(c: &Cell, i: usize) -> (Text, Option<&'static str>) {
    let mut t = Text::cell(c);
    if matches!(
        c.state,
        Some(State::Confirmed | State::Unverified | State::Failed)
    ) && let Some((before, after, state)) = report::state_transition(&c.raw)
    {
        fn label(s: &str) -> &str {
            if s.len() > 1 && s.starts_with(['!', '+', '?']) {
                &s[1..]
            } else {
                s
            }
        }
        t = Text {
            t: format!("{} → {}", label(before), label(after)),
            md: None,
            m: None,
            marks: vec![],
            tag: None,
        };
        let tone = match state {
            State::Confirmed => "gd",
            State::Unverified => "wn",
            State::Failed => "hi",
            State::Verdict => unreachable!("a transition has a concrete final state"),
        };
        return (t, Some(tone));
    }
    let tone = if i == 0 || c.state.is_none() {
        None
    } else if t.m == Some("!") || c.state == Some(State::Failed) {
        Some("hi")
    } else if t.m == Some("?") || c.state == Some(State::Unverified) {
        Some("wn")
    } else if t.m == Some("+") || c.state == Some(State::Confirmed) {
        Some("gd")
    } else {
        None
    };
    if tone == Some("wn") && matches!(t.t.as_str(), "" | "?") {
        t.t = "미확인".into();
    }
    (t, tone)
}

pub(crate) fn plain_label(cell: &Cell) -> Text {
    let mut text = Text::cell(cell);
    if text.md.take().is_some() {
        text.t = inline_text(&text.t);
        text.marks.clear();
    }
    text
}

fn states(table: &Table, state_cols: &[bool], groups: &[StateGroup], all_ok: &[usize]) -> Value {
    let mut group_for = vec![0; table.rows.len()];
    let group_labels: Vec<_> = groups
        .iter()
        .filter(|g| g.count > 0)
        .enumerate()
        .map(|(i, g)| {
            let items: Vec<_> = g
                .rows
                .iter()
                .map(|&n| {
                    group_for[n] = i;
                    let cells = &table.rows[n].cells;
                    let odd = cells.iter().skip(1).any(|c| {
                        c.marks
                            .iter()
                            .any(|m| m.range.start == 0 && m.mark == Mark::Anomaly)
                    });
                    let what: Vec<_> = g
                        .unverified
                        .get(&n)
                        .into_iter()
                        .flatten()
                        .map(|s| Text::parse(s))
                        .collect();
                    json!({"name": plain_label(&cells[0]), "odd": odd, "what": what})
                })
                .collect();
            let tone = match g.state {
                State::Confirmed => Some("gd"),
                State::Unverified => Some("wn"),
                State::Failed => Some("hi"),
                State::Verdict => None,
            };
            let unknown = (g.state == State::Unverified).then_some(g.unknown);
            json!({"label":g.label,"tone":tone,"count":g.count,"unknown":unknown,"items":items})
        })
        .collect();
    let rows: Vec<_> = table
        .rows
        .iter()
        .enumerate()
        .map(|(n, row)| {
            let cells: Vec<_> = row
                .cells
                .iter()
                .enumerate()
                .map(|(i, c)| {
                    let (t, tone) = state_text(c, i);
                    with(t, "tone", json!(tone))
                })
                .collect();
            json!({"group":group_for[n],"cells":cells})
        })
        .collect();
    let band_note = (!all_ok.is_empty()).then(|| {
        all_ok
            .iter()
            .map(|&column| {
                let h = plain_label(&table.headers[column]).into_string();
                let ends_in_consonant = h.chars().last().map(u32::from).is_some_and(|c| {
                    (0xac00..=0xd7a3).contains(&c) && !(c - 0xac00).is_multiple_of(28)
                });
                format!(
                    "{h}{} {}개 모두 됨",
                    if ends_in_consonant { "은" } else { "는" },
                    table.rows.len()
                )
            })
            .collect::<Vec<_>>()
            .join(" · ")
    });
    json!({"head":table.headers.iter().map(Text::cell).collect::<Vec<_>>(),"state_cols":state_cols,"rows":rows,
        "band":{"groups":group_labels,"note":band_note}})
}
fn with(t: Text, key: &str, value: Value) -> Value {
    let mut result = serde_json::to_value(t).expect("serializable text");
    result[key] = value;
    result
}

struct PictureSource<'a> {
    picture: &'a media::Picture,
    location: &'a Path,
    cache: Option<&'a Path>,
}

impl<'a> PictureSource<'a> {
    fn asset(&self, name: Option<&'a str>) -> Option<&'a str> {
        let name = name?;
        if self
            .cache
            .is_some_and(|c| media::cache(self.location, name, c).is_err())
        {
            return None;
        }
        Some(name)
    }
}

fn view_block(
    b: &Block,
    source: Option<PictureSource<'_>>,
    warnings: &mut Vec<Warning>,
) -> BlockWire {
    let picture = source.as_ref().map(|s| s.picture);
    let asset = || {
        let source = source.as_ref()?;
        source.asset(source.picture.name.as_deref())
    };
    let data = match &b.data {
        BlockData::Prose { .. } | BlockData::Table { .. } => json!(prose_view(b).unwrap()),
        BlockData::Image { alt, .. }
            if let Some(s) = &source
                && let Some(video) = &s.picture.video =>
        {
            let p = s.picture;
            let file = asset();
            let poster = s.asset(video.poster.as_deref());
            let preview = s.asset(video.preview.as_deref());
            if file.is_none() {
                warnings.push(Warning {
                    ln: b.line,
                    code: "image",
                    msg: if p.name.is_none() {
                        p.note.clone()
                    } else {
                        None
                    }
                    .unwrap_or_else(|| "video cache unavailable".into()),
                });
            } else if poster.is_none() || preview.is_none() {
                warnings.push(Warning {
                    ln: b.line,
                    code: "video-preview",
                    msg: p
                        .note
                        .clone()
                        .unwrap_or_else(|| "video preview cache unavailable".into()),
                });
            }
            json!({"src":poster,"alt":alt,"w":p.w,"h":p.h,
                   "video":{"file":file,"poster":poster,"preview":preview,"duration_ms":video.duration_ms}})
        }
        BlockData::Image { alt, .. } => {
            let src = asset();
            if let Some(p) = picture {
                if src.is_none() {
                    warnings.push(Warning {
                        ln: b.line,
                        code: "image",
                        msg: p
                            .note
                            .clone()
                            .unwrap_or_else(|| "image cache unavailable".into()),
                    });
                }
            }
            json!({"src": src, "alt": alt, "w": picture.map_or(0, |p| p.w), "h": picture.map_or(0, |p| p.h)})
        }
        BlockData::Stats { axis, rows } => {
            json!({"axis": (!axis.is_empty()).then_some(axis), "rows": rows.iter().map(|r| {
            let series: Vec<_> = r.series.iter().map(|v| {
                let (value, mark) = stats_value(v);
                if let Some(m) = mark { json!({"v": value, "m": m}) } else { json!({"v": value}) }
            }).collect();
            json!({"label": Text::cell(&r.label),"series":series,"bars":bars(&r.series),"note":Text::opt(&r.note)})
        }).collect::<Vec<_>>() })
        }
        BlockData::Trace {
            path,
            rows,
            phases: boundaries,
        } => {
            let path_wire = path.as_ref().map(|p| {
                let nodes: Vec<_> = p.nodes.iter().map(|n| {
                    let hits: Vec<_> = rows.iter().filter(|r| r.node.as_ref() == Some(&n.name)).collect();
                    let times: Vec<_> = hits.iter().filter_map(|r| Some((r.time.as_deref()?, r.anomaly))).collect();
                    json!({"name":n.name,"muted":n.muted,"bad":n.anomaly || hits.iter().any(|r| r.anomaly),"times":times})
                }).collect();
                let edges: Vec<_> = p.edges.iter().map(|e| (e.from, e.to, e.unused)).collect();
                json!({"nodes":nodes,"edges":edges})
            });
            let (phases, total) = phases(rows, boundaries);
            let rows: Vec<_> = rows.iter().map(|r| json!({
                "time": r.time, "node": path.as_ref().and_then(|p| p.nodes.iter().position(|n| r.node.as_ref() == Some(&n.name))),
                "text":Text::cell(&r.text), "datum":Text::opt(&r.datum), "bad":r.anomaly
            })).collect();
            json!({"path":path_wire,"phases":phases,"total":total,"rows":rows})
        }
        BlockData::Compare {
            table,
            picked_row,
            numeric_max,
        } => {
            let cols: Vec<_> = table.headers.iter().enumerate().skip(1).map(|(i, h)| json!({"head":Text::cell(h),"num":numeric_max[i].is_some(),"decision":h.text == "결정"})).collect();
            let mut rows = Vec::new();
            for i in compare_order(table, *picked_row) {
                let cells = &table.rows[i].cells;
                let values: Vec<_> = cells
                    .iter()
                    .enumerate()
                    .skip(1)
                    .map(|(k, c)| {
                        let t = Text::cell(c);
                        if table.headers[k].text == "결정" {
                            let chip = match t.t.as_str() {
                                "바로" => "now",
                                "다음 분기" => "later",
                                "안 함" => "no",
                                _ => "other",
                            };
                            with(t, "chip", json!(chip))
                        } else if let Some((max, n)) = numeric_max[k].zip(c.quantity.as_ref()) {
                            with(t, "bar", json!(ratio(n.value, max)))
                        } else {
                            json!(t)
                        }
                    })
                    .collect();
                rows.push(json!({"name":Text::cell(&cells[0]),"pick":picked_row == &Some(i),"cells":values}));
            }
            json!({"corner": table.headers.first().map(Text::cell).unwrap_or_else(|| Text::parse("")), "cols":cols,"rows":rows})
        }
        BlockData::Decision {
            question,
            rows,
            picked_row,
            defer,
            ..
        } => {
            let opts: Vec<Value> = rows
                .iter()
                .enumerate()
                .map(|(i, r)| {
                    let mut m = serde_json::Map::new();
                    m.insert("name".into(), json!(Text::cell(&r.option)));
                    m.insert("cons".into(), json!(Text::cell(&r.consequence)));
                    m.insert("pick".into(), json!(picked_row == &Some(i)));
                    if let Some(gain) = &r.gain {
                        m.insert("gain".into(), json!(Text::cell(gain)));
                    }
                    if let Some(cost) = &r.cost {
                        m.insert("cost".into(), json!(Text::cell(cost)));
                    }
                    if let Some(next) = &r.next {
                        m.insert("next".into(), json!(Text::cell(next)));
                    }
                    if let Some(revert) = &r.revert {
                        m.insert("revert".into(), json!(Text::cell(revert)));
                    }
                    Value::Object(m)
                })
                .collect();
            json!({"q":Text::cell(question),"opts":opts,
                "defer":defer.as_ref().map(|d| json!({"when":d.when,"what":Text::cell(&d.what)}))})
        }
        BlockData::States {
            table,
            state_cols,
            groups,
            all_ok,
        } => states(table, state_cols, groups, all_ok),
        BlockData::Todo { rows, open } => {
            json!({"rows": rows.iter().map(|r| json!({"what":Text::cell(&r.what),"owner":Text::opt(&r.owner),"due":Text::opt(&r.due)})).collect::<Vec<_>>(),"open":open})
        }
        BlockData::Figure {
            lang, alt, code, ..
        } => {
            let src = asset();
            let note = src.is_none().then(|| {
                picture
                    .and_then(|p| p.note.clone())
                    .unwrap_or_else(|| "figure cache unavailable".into())
            });
            if let Some(msg) = &note {
                warnings.push(Warning {
                    ln: b.line,
                    code: "figure-fallback",
                    msg: msg.clone(),
                });
            }
            json!({"lang":lang,"alt":alt,"src":src,"w":picture.map_or(0, |p| p.w),"h":picture.map_or(0, |p| p.h),"code":src.is_none().then_some(code),"note":note})
        }
        BlockData::RichTable(rt) => {
            let cols: Vec<_> = rt
                .columns
                .iter()
                .map(|c| {
                    json!({
                        "name": c.name,
                        "type": c.kind,
                        "decimals": c.decimals,
                        "unit": c.unit,
                        "align": c.align,
                        "formula": c.formula,
                    })
                })
                .collect();
            let encode_row = |r: &RichTableRow| {
                let cells: Vec<_> = r
                    .cells
                    .iter()
                    .map(|rc| {
                        json!({
                            "text": Text::cell(&rc.cell),
                            "colspan": rc.colspan,
                            "rowspan": rc.rowspan,
                            "covered": rc.covered,
                            "formula": rc.formula,
                        })
                    })
                    .collect();
                json!({
                    "name": r.name,
                    "formula": r.formula,
                    "sum": r.sum_style,
                    "cells": cells,
                })
            };
            let verified = rt
                .rows
                .iter()
                .flat_map(|r| &r.cells)
                .filter(|c| c.formula.is_some())
                .count();
            json!({
                "header_columns": rt.header_columns,
                "cols": cols,
                "head_rows": rt.header_rows.iter().map(encode_row).collect::<Vec<_>>(),
                "rows": rt.rows.iter().map(encode_row).collect::<Vec<_>>(),
                "caption": rt.caption.as_ref().map(Text::cell),
                "verified_formulas": verified,
            })
        }
        BlockData::Form { fields } => {
            json!({
                "submit": b.attrs.get("submit"),
                "fields": fields.iter().map(|f| json!({
                    "name": f.name,
                    "kind": f.kind,
                    "label": Text::cell(&f.label),
                    "options": f.options,
                    "placeholder": f.placeholder,
                })).collect::<Vec<_>>(),
            })
        }
    };
    let line_count = b
        .source
        .replace("\r\n", "\n")
        .bytes()
        .filter(|&c| matches!(c, b'\n' | b'\r'))
        .count();
    BlockWire {
        id: b.id.clone(),
        kind: if matches!(b.data, BlockData::Table { .. }) {
            "prose"
        } else {
            b.data.kind()
        },
        title: b.attrs.get("title").cloned(),
        ln: [b.line, b.line + line_count],
        data,
    }
}

fn compare_order(table: &Table, picked: Option<usize>) -> impl Iterator<Item = usize> {
    picked
        .into_iter()
        .chain((0..table.rows.len()).filter(move |i| picked != Some(*i)))
}

// Same order and text as the full-depth row arrays (decision uses `opts`).
// Keep cell boundaries. States use original source cells for pin identity,
// since a rendered value may be a derived label for an empty cell.
pub fn row_cells(block: &Block) -> Vec<Vec<String>> {
    let text = |c: &Cell| Text::cell(c).t;
    let cells = |r: &TableRow| r.cells.iter().map(text).collect();
    match &block.data {
        BlockData::Stats { rows, .. } => rows
            .iter()
            .map(|r| {
                std::iter::once(text(&r.label))
                    .chain(r.series.iter().map(|v| stats_value(v).0))
                    .chain(std::iter::once(text(&r.note)))
                    .collect()
            })
            .collect(),
        BlockData::Trace { rows, .. } => rows
            .iter()
            .map(|r| {
                vec![
                    r.time.clone().unwrap_or_default(),
                    r.node.clone().unwrap_or_default(),
                    text(&r.text),
                    text(&r.datum),
                ]
            })
            .collect(),
        BlockData::Compare {
            table, picked_row, ..
        } => compare_order(table, *picked_row)
            .map(|i| cells(&table.rows[i]))
            .collect(),
        BlockData::Decision { rows, .. } => rows
            .iter()
            .map(|r| vec![text(&r.option), text(&r.consequence)])
            .collect(),
        BlockData::States { table, .. } => table
            .rows
            .iter()
            .map(|r| {
                r.cells
                    .iter()
                    .enumerate()
                    .map(|(i, c)| state_text(c, i).0.t)
                    .collect()
            })
            .collect(),
        BlockData::Todo { rows, .. } => rows
            .iter()
            .map(|r| vec![text(&r.what), text(&r.owner), text(&r.due)])
            .collect(),
        BlockData::RichTable(rt) => rt
            .rows
            .iter()
            .map(|r| r.cells.iter().map(|rc| text(&rc.cell)).collect())
            .collect(),
        BlockData::Form { fields } => fields.iter().map(|f| vec![f.name.clone(), text(&f.label)]).collect(),
        _ => Vec::new(),
    }
}

pub fn block_for_face(b: &Block) -> Value {
    debug_assert!(overview::projection_mode(b).is_some());
    serde_json::to_value(view_block(b, None, &mut Vec::new())).expect("serializable report block")
}

pub fn status_label(status: &str) -> &'static str {
    match status {
        "done" => "완료",
        "partial" => "진행 중",
        "blocked" => "막힘",
        "needs-decision" => "결정 필요",
        _ => "설명",
    }
}

pub fn view(
    row: Row,
    doc: &Document,
    media: &media::Media,
    location: &Path,
    cache: Option<&Path>,
    diagnostics: Vec<Diagnostic>,
) -> View {
    let mut warnings: Vec<_> = diagnostics
        .into_iter()
        .filter(|d| d.level == Level::Warn)
        .map(|d| Warning {
            ln: d.line,
            code: d.code,
            msg: d.message,
        })
        .collect();
    let sections = doc
        .sections
        .iter()
        .enumerate()
        .map(|(i, s)| SectionWire {
            id: overview::section_id(i),
            title: s.title.as_deref().map(Text::parse),
            level: s.level,
            blocks: s
                .blocks
                .iter()
                .map(|b| {
                    let source = media.items.get(&b.id).map(|picture| PictureSource {
                        picture,
                        location,
                        cache,
                    });
                    view_block(b, source, &mut warnings)
                })
                .collect(),
        })
        .collect();
    warnings.sort_by_key(|w| w.ln);
    let opt = |s: &str| (s != "none").then(|| Text::parse(s));
    let head = Head {
        title: Text::parse(&doc.header.title),
        goal: opt(&doc.header.goal).filter(|_| !doc.header.goal.is_empty()),
        status: doc.header.status.clone(),
        status_label: status_label(&doc.header.status),
        verdict: Text::parse(&doc.header.verdict),
        ask: opt(&doc.header.ask),
        risk: opt(&doc.header.risk),
        gaps: doc.header.gaps.iter().map(|s| Text::parse(s)).collect(),
    };
    View {
        schema: 1,
        id: row.id,
        version: row.version,
        published_ms: row.published_ms,
        author: row.author,
        head,
        overview: overview::build(doc),
        sections,
        pins: vec![],
        feedback: vec![],
        history: vec![],
        form: None,
        warnings,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marks_require_a_value_without_intervening_space() {
        for mark in ['!', '+', '?'] {
            for gap in [" ", "\t", "\u{a0}"] {
                for left in ["", "Left "] {
                    let raw = format!("{left}{mark}{gap}Right");
                    let rendered = Text::parse(&raw);
                    assert_eq!(rendered.t, raw);
                    assert!(rendered.m.is_none() && rendered.marks.is_empty(), "{raw}");
                }
            }
            for raw in [
                format!("Left{mark}right"),
                format!("({mark}right)"),
                mark.to_string(),
            ] {
                let rendered = Text::parse(&raw);
                assert_eq!(rendered.t, raw);
                assert!(rendered.m.is_none() && rendered.marks.is_empty(), "{raw}");
            }
            let rendered = Text::parse(&format!("{mark}Right"));
            assert_eq!(rendered.t, "Right");
            assert_eq!(rendered.m.unwrap(), mark.to_string());
            let rendered = Text::parse(&format!("Left {mark}Right"));
            assert_eq!(rendered.t, "Left Right");
            let [(start, end, tag)] = rendered.marks.as_slice() else {
                panic!("expected one {mark} mark")
            };
            assert_eq!((*start, *end), (5, 10));
            assert_eq!(*tag, mark.to_string());
        }
    }

    #[test]
    fn scrolling_decision_option_keeps_its_literal_plus() {
        let src = include_str!("../tests/fixtures/final.ade.md");
        let (doc, _) = report::parse(src);
        let option = "연속 스크롤 + 절 건너뛰기 키";
        let actual = doc
            .blocks()
            .find_map(|b| match &b.data {
                BlockData::Decision { rows, .. } => rows.iter().find(|r| r.option.raw == option),
                _ => None,
            })
            .unwrap();
        assert_eq!(
            serde_json::to_value(Text::cell(&actual.option)).unwrap(),
            json!({"t": option})
        );
    }

    #[test]
    fn marks_index_rendered_utf16_and_prose_keeps_the_tag() {
        let t = serde_json::to_value(Text::parse("📌 79% -> !38% (추정)")).unwrap();
        assert_eq!(
            t,
            json!({"t":"📌 79% → 38%","marks":[[9,12,"!"]],"tag":"추정"})
        );
        let t = serde_json::to_value(Text::parse("+good")).unwrap();
        assert_eq!(t, json!({"t":"good","m":"+"}));
        let prose = json!(prose("📌 !peak (예시)", false));
        assert_eq!(
            prose,
            json!({"sub":"p","md":"📌 peak (예시)","marks":[[3,7,"!"],[0,7,"예시"]]})
        );
    }

    #[test]
    fn arrows_normalize_before_utf16_offsets_without_mutating_inline_code() {
        let raw = "📌 90ms -> !30ms. Use `p->field`.";
        let t = serde_json::to_value(Text::parse(raw)).unwrap();
        assert_eq!(
            t,
            json!({"t":"📌 90ms → 30ms. Use `p->field`.","md":true,"marks":[[10,15,"!"]]})
        );
        assert_eq!(
            json!(prose(raw, false)),
            json!({"sub":"p","md":t["t"],"marks":t["marks"]})
        );
        assert_eq!(
            prose("| `p->field` | !45ms -> 20ms |", true).md,
            "| `p->field` | 45ms → 20ms |"
        );
    }

    #[test]
    fn code_spans_with_nested_ticks_or_line_breaks_stay_literal() {
        let raw = "Use `` `p->field` !literal `` -> !next";
        let t = serde_json::to_value(Text::parse(raw)).unwrap();
        assert_eq!(t["t"], "Use `` `p->field` !literal `` → next");
        assert_eq!(t["marks"].as_array().unwrap().len(), 1);

        let raw = "Use `p->\n!field` -> !next";
        assert_eq!(
            json!(prose(raw, false)),
            json!({"sub":"p","md":"Use `p->\n!field` → next","marks":[[19,23,"!"]]})
        );
        let fenced = "```rust\np->field;\n```";
        assert_eq!(
            json!(prose(fenced, false)),
            json!({"sub":"code","md":fenced,"marks":[]})
        );
    }
}
