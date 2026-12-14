use crate::model::*;
use std::collections::{BTreeMap, BTreeSet, HashMap};

mod blocks;
pub mod formula;
mod korean;
mod lint;
pub mod table;
mod text;
pub mod tidy;
pub use blocks::{cell, cell_with_literals, state_transition};
pub use lint::{first_sentence, section_lead};
pub use table::recalculate_source;
pub use tidy::tidy;

macro_rules! re {
    ($s:literal) => {{
        static RE: std::sync::LazyLock<regex::Regex> =
            std::sync::LazyLock::new(|| regex::Regex::new($s).unwrap());
        &*RE
    }};
}
use re;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Error,
    Warn,
}

#[derive(Debug)]
pub struct Diagnostic {
    pub line: usize,
    pub level: Level,
    pub code: &'static str,
    pub message: String,
    pub fix: String,
}

impl std::fmt::Display for Diagnostic {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let level = if self.level == Level::Error {
            "error"
        } else {
            "warn"
        };
        write!(
            f,
            "{}: {level}: {}: {} | fix: {}",
            self.line,
            self.code,
            self.message.replace(['\r', '\n'], " "),
            self.fix.replace('\n', "\\n")
        )
    }
}

#[derive(Default)]
struct Gate(Vec<Diagnostic>);
impl Gate {
    fn error(
        &mut self,
        line: usize,
        code: &'static str,
        message: impl Into<String>,
        fix: impl Into<String>,
    ) {
        self.0.push(Diagnostic {
            line,
            level: Level::Error,
            code,
            message: message.into(),
            fix: fix.into(),
        });
    }
    fn warn(
        &mut self,
        line: usize,
        code: &'static str,
        message: impl Into<String>,
        fix: impl Into<String>,
    ) {
        self.0.push(Diagnostic {
            line,
            level: Level::Warn,
            code,
            message: message.into(),
            fix: fix.into(),
        });
    }
}

#[derive(Clone, Copy)]
struct Line<'a> {
    text: &'a str,
    n: usize,
    byte: usize,
    utf16: usize,
}

fn lines(source: &str) -> Vec<Line<'_>> {
    let mut start = 0;
    let mut utf16 = 0;
    let mut lines = Vec::new();
    let mut bytes = source.bytes().enumerate().peekable();
    while let Some((i, b)) = bytes.next() {
        if b != b'\n' && b != b'\r' {
            continue;
        }
        let text = &source[start..i];
        lines.push(Line {
            text,
            n: lines.len() + 1,
            byte: start,
            utf16,
        });
        let crlf = b == b'\r' && bytes.peek().is_some_and(|&(_, c)| c == b'\n');
        if crlf {
            bytes.next();
        }
        let sep = if crlf { 2 } else { 1 };
        start = i + sep;
        utf16 += text.encode_utf16().count() + sep;
    }
    lines.push(Line {
        text: &source[start..],
        n: lines.len() + 1,
        byte: start,
        utf16,
    });
    lines
}

fn heading(s: &str) -> Option<&str> {
    s.strip_prefix("## ")
        .filter(|s| !s.starts_with(char::is_whitespace) && !s.is_empty())
        .map(str::trim)
}
fn source_heading(title: &str) -> bool {
    title.split_whitespace().next() == Some("출처")
}
fn directive(s: &str) -> Option<(&str, &str)> {
    let tail = s.strip_prefix("::")?;
    if tail.is_empty() || tail.starts_with(char::is_whitespace) {
        return None;
    }
    Some(tail.split_at(tail.find(char::is_whitespace).unwrap_or(tail.len())))
}
const VERDICT_LIMIT: usize = 140;
const GOAL_LIMIT: usize = 90;
/// Advice to the author of a new revision. A published report can predate it.
const AUTHORING: [&str; 3] = ["goal-missing", "goal-long", "inner-label"];
const STATUSES: [&str; 5] = ["done", "partial", "blocked", "needs-decision", "info"];
const HEADER: [(&str, &str); 6] = [
    (
        "goal:",
        "goal: <what this work was to make better, and why that was needed>, or goal: none when the material does not say",
    ),
    ("> ", "> <finding and next step>"),
    ("status:", "status: partial"),
    ("ask:", "ask: <action> (<effort>), or ask: none"),
    (
        "risk:",
        "risk: <what could overturn the verdict>, or risk: none",
    ),
    ("gaps:", "gaps: none"),
];

fn parse_header(
    lines: &[Line<'_>],
    visit: &mut impl FnMut(text::Segment<'_>, &mut Gate),
    gate: &mut Gate,
) -> (Header, usize, HashMap<&'static str, usize>) {
    let mut header = Header::default();
    let first = lines
        .iter()
        .position(|l| !l.text.trim().is_empty())
        .unwrap_or(lines.len() - 1);
    let mut p = first;
    if let Some(title) = lines[p]
        .text
        .strip_prefix("# ")
        .filter(|t| !t.trim().is_empty())
    {
        header.title = title.trim().into();
        text::inline(&header.title, p + 1, |node| visit(node, gate));
        p += 1;
    } else {
        gate.error(
            p + 1,
            "header-missing",
            "the first line must be the title",
            "# <finding>",
        );
    }
    let mut seen = HashMap::new();
    let mut expected = 0;
    while p < lines.len() {
        let l = lines[p];
        if l.text.trim().is_empty() {
            p += 1;
            continue;
        }
        let Some((i, &(prefix, fix))) = HEADER
            .iter()
            .enumerate()
            .find(|(_, (prefix, _))| l.text.starts_with(prefix))
        else {
            break;
        };
        if seen.contains_key(prefix) {
            let field = prefix.trim_end();
            gate.error(
                l.n,
                "header-order",
                format!("duplicate {field} header field"),
                format!("remove the second {field} field and any continuation lines"),
            );
            p += 1;
            if let Some(continuation) = match prefix {
                "> " => Some("> "),
                "gaps:" => Some("- "),
                _ => None,
            } {
                while lines
                    .get(p)
                    .is_some_and(|line| line.text.starts_with(continuation))
                {
                    p += 1;
                }
            }
            continue;
        }
        if i < expected {
            gate.error(
                l.n,
                "header-order",
                format!("{prefix} is out of order"),
                "goal: → > verdict → status: → ask: → risk: → gaps:",
            );
        }
        expected = expected.max(i + 1);
        seen.insert(prefix, l.n);
        p += 1;
        let value = l.text[prefix.len()..].trim();
        match prefix {
            "> " => {
                let mut verdict = vec![value];
                while let Some(v) = lines.get(p).and_then(|l| l.text.strip_prefix("> ")) {
                    verdict.push(v.trim());
                    p += 1;
                }
                text::inline(&verdict.join("\n"), l.n, |node| visit(node, gate));
                header.verdict = verdict.join(" ").trim().into();
                if header.verdict.is_empty() {
                    gate.error(l.n, "header-missing", "verdict is empty", fix);
                }
                let n = lint::plain(&header.verdict).chars().count();
                if n > VERDICT_LIMIT {
                    gate.error(
                        l.n,
                        "verdict-long",
                        format!("verdict is {n} characters (limit {VERDICT_LIMIT})"),
                        "keep the outcome and next step; move the details into the body",
                    );
                }
                lint::text(&header.verdict, l.n, false, gate);
            }
            "status:" => {
                header.status = value.into();
                if !STATUSES.contains(&value) {
                    gate.error(
                        l.n,
                        "header-status",
                        format!("unknown status {value:?}"),
                        format!("choose one status: {}", STATUSES.join(", ")),
                    );
                }
            }
            "goal:" | "ask:" | "risk:" => {
                if value.is_empty() {
                    gate.error(l.n, "header-missing", format!("{prefix} is empty"), fix);
                }
                if prefix == "goal:" {
                    header.goal = value.into();
                    let n = lint::plain(value).chars().count();
                    if n > GOAL_LIMIT {
                        gate.warn(
                            l.n,
                            "goal-long",
                            format!("goal is {n} characters (limit {GOAL_LIMIT})"),
                            "keep what was to get better and why; the result belongs in the verdict",
                        );
                    }
                } else if prefix == "ask:" {
                    header.ask = value.into();
                    let n = crate::wire::plain_label(&cell(value))
                        .into_string()
                        .chars()
                        .count();
                    if n > 36 {
                        gate.warn(
                            l.n,
                            "ask-long",
                            format!("ask is {n} characters (limit 36)"),
                            "name one action and its effort: ask: 캐시 키 되돌리기 승인 (5분)",
                        );
                    }
                } else {
                    header.risk = value.into();
                }
                text::inline(value, l.n, |node| visit(node, gate));
                lint::text(value, l.n, false, gate);
            }
            _ => {
                let from = p;
                while let Some(item) = lines
                    .get(p)
                    .and_then(|l| l.text.strip_prefix("- "))
                    .filter(|v| !v.trim().is_empty())
                {
                    text::inline(item, p + 1, |node| visit(node, gate));
                    lint::text(item, p + 1, false, gate);
                    header.gaps.push(item.trim().into());
                    p += 1;
                }
                if !matches!(value, "" | "none") || (value == "none") == (p > from) {
                    gate.error(
                        l.n,
                        "gaps-syntax",
                        "gaps: takes either none or a list on the following lines",
                        "gaps:\n- <what the material does not settle>",
                    );
                }
                if p - from > 3 {
                    gate.error(
                        from + 4,
                        "gaps-many",
                        format!("gaps has {} items (at most 3)", p - from),
                        "keep at most three gaps that could change the verdict",
                    );
                }
            }
        }
    }
    for (prefix, fix) in HEADER {
        if prefix == "goal:" && !seen.contains_key(prefix) {
            gate.warn(
                first + 2,
                "goal-missing",
                "the report does not say what the work was for",
                fix,
            );
        } else if !seen.contains_key(prefix) {
            gate.error(
                p.min(lines.len() - 1) + 1,
                "header-missing",
                format!("header has no {prefix:?} line"),
                fix,
            );
        }
    }
    (header, p, seen)
}

const KINDS: &str = "stats, trace, compare, decision, states, todo, figure, table, form, asset";
fn attr_keys(kind: &str) -> Option<&'static [&'static str]> {
    Some(match kind {
        "stats" => &["title", "axis"],
        "trace" | "states" | "todo" => &["title"],
        "compare" => &["title", "pick"],
        "decision" => &["title", "pick", "defer"],
        "figure" => &["title", "lang", "alt"],
        "table" => &["title", "header-columns"],
        "form" => &["title", "submit"],
        "asset" => &["id", "type"],
        _ => return None,
    })
}
fn attrs(
    mut input: &str,
    allowed: &[&str],
    line: usize,
    gate: &mut Gate,
) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    while !input.trim().is_empty() {
        let Some(m) = re!(r#"^\s*([a-z][a-z0-9_-]*)=(?:"([^"]*)"|([^\s"]+))"#).captures(input)
        else {
            gate.error(
                line,
                "attr",
                "malformed key=value attribute",
                "quote the value: title=\"short label\"",
            );
            break;
        };
        let k = &m[1];
        if !allowed.contains(&k) {
            gate.error(
                line,
                "attr",
                format!("unknown attribute {k:?}"),
                format!("allowed keys: {}", allowed.join(", ")),
            );
        }
        out.insert(
            k.into(),
            m.get(2).or_else(|| m.get(3)).unwrap().as_str().into(),
        );
        input = &input[m.get(0).unwrap().end()..];
    }
    out
}

fn make_block(
    source: &str,
    ls: &[Line<'_>],
    section: &Section,
    attrs: BTreeMap<String, String>,
    data: BlockData,
) -> Block {
    let a = ls[0];
    let z = ls[ls.len() - 1];
    let bytes = a.byte..z.byte + z.text.len();
    Block {
        id: String::new(),
        line: a.n,
        heading: section.title.clone(),
        range: Range {
            start: a.utf16,
            end: z.utf16 + z.text.encode_utf16().count(),
        },
        source: source[bytes.clone()].into(),
        bytes,
        attrs,
        data,
    }
}

/// A `name:` header line. The verdict's `> ` is an ordinary quote in the body.
fn field(s: &str) -> bool {
    HEADER
        .iter()
        .any(|(k, _)| k.ends_with(':') && s.starts_with(k))
}
fn body_control(s: &str) -> bool {
    heading(s).is_some() || directive(s).is_some() || s.trim() == "::" || field(s)
}
/// Find inline code spans by matching backtick runs of equal length. A shorter
/// run inside a span is literal; an escaped opening tick cannot start a span.
pub fn inline_code_ranges(s: &str) -> Vec<std::ops::Range<usize>> {
    let bytes = s.as_bytes();
    let mut runs = Vec::new();
    let mut end = 0;
    while let Some(i) = bytes[end..].iter().position(|&b| b == b'`') {
        let start = end + i;
        end = start + bytes[start..].iter().take_while(|&&b| b == b'`').count();
        runs.push(start..end);
    }
    let mut i = 0;
    let mut spans = Vec::new();
    while let Some(open) = runs.get(i) {
        let escaped = bytes[..open.start]
            .iter()
            .rev()
            .take_while(|&&b| b == b'\\')
            .count()
            % 2
            == 1;
        let start = open.start + usize::from(escaped);
        let width = open.end - start;
        i += 1;
        if width > 0 {
            if let Some(next) = runs[i..].iter().position(|r| r.len() == width) {
                i += next;
                spans.push(start..runs[i].end);
                i += 1;
            }
        }
    }
    spans
}

pub fn inline_markdown_options() -> markdown::ParseOptions {
    use markdown::{Constructs, ParseOptions};

    // Report headers, leads, and cells already have their block boundaries.
    ParseOptions {
        constructs: Constructs {
            block_quote: false,
            code_fenced: false,
            code_indented: false,
            definition: false,
            gfm_footnote_definition: false,
            gfm_label_start_footnote: false,
            gfm_table: false,
            gfm_task_list_item: false,
            heading_atx: false,
            heading_setext: false,
            html_flow: false,
            list_item: false,
            thematic_break: false,
            ..Constructs::gfm()
        },
        ..ParseOptions::default()
    }
}

pub fn fence(s: &str) -> Option<(char, usize, &str)> {
    let s = s.trim_start();
    let ch = s.chars().next()?;
    if !matches!(ch, '`' | '~') {
        return None;
    }
    let n = s.chars().take_while(|&c| c == ch).count();
    (n >= 3).then(|| (ch, n, &s[n..]))
}
fn image(s: &str) -> Option<regex::Captures<'_>> {
    re!(r#"^!\[([^\]]*)\]\((?:<([^>]+)>|([^\s)]+))(?:\s+"[^"]*")?\)\s*$"#).captures(s)
}
pub fn image_target(s: &str) -> Option<&str> {
    let m = image(s)?;
    Some(m.get(2).or_else(|| m.get(3))?.as_str())
}
fn table_line(s: &str) -> bool {
    s.trim_start().starts_with('|')
}
fn table_start(ls: &[Line<'_>]) -> bool {
    table_line(ls[0].text)
        || ls
            .get(1)
            .is_some_and(|l| ls[0].text.contains('|') && blocks::separator(l.text))
}
pub fn prose_kind(md: &str, tabular: bool) -> &'static str {
    let first = md.trim_start();
    if tabular {
        "table"
    } else if fence(first).is_some() {
        "code"
    } else if first.starts_with('>') {
        "quote"
    } else if first.starts_with('#') {
        "h"
    } else if list_item(first).is_some() {
        "list"
    } else {
        "p"
    }
}
pub fn list_item(s: &str) -> Option<&str> {
    let mark = re!(r"^\s*(?:[-*+] |\d+[.)] )").find(s)?;
    Some(&s[mark.end()..])
}

fn special(ls: &[Line<'_>]) -> bool {
    let s = ls[0].text;
    body_control(s)
        || fence(s).is_some()
        || image(s).is_some()
        || table_start(ls)
        || list_item(s).is_some()
        || re!(r"^\s*(?:>|#{1,6} )").is_match(s)
}

fn prose(source: &str, ls: &[Line<'_>], section: &Section, gate: &mut Gate) -> (Block, usize) {
    let first = ls[0].text;
    let mut end = 1;
    let data = if let Some((ch, n, _)) = fence(first) {
        while end < ls.len() {
            let close = fence(ls[end].text)
                .is_some_and(|(c, len, rest)| c == ch && len >= n && rest.trim().is_empty());
            end += 1;
            if close {
                break;
            }
        }
        BlockData::Prose {
            markdown: String::new(),
        }
    } else if let Some(m) = image(first) {
        BlockData::Image {
            alt: m[1].into(),
            path: None,
        }
    } else if table_start(ls) {
        while end < ls.len() && !body_control(ls[end].text) && ls[end].text.contains('|') {
            end += 1;
        }
        let table = blocks::table(&ls[..end], first, gate);
        BlockData::Table {
            markdown: String::new(),
            table,
        }
    } else {
        let list = list_item(first).is_some();
        let paragraph = !special(ls);
        while end < ls.len() && !ls[end].text.trim().is_empty() && !body_control(ls[end].text) {
            let l = ls[end].text;
            if (list && (list_item(l).is_some() || !special(&ls[end..])))
                || (first.starts_with("> ") && l.starts_with("> "))
                || (paragraph && !special(&ls[end..]))
            {
                end += 1;
            } else {
                break;
            }
        }
        if section.level == 2 {
            if list {
                for l in &ls[..end] {
                    if let Some(item) = list_item(l.text) {
                        lint::text(item, l.n, false, gate);
                    }
                }
            } else if paragraph {
                lint::text(
                    &ls[..end]
                        .iter()
                        .map(|l| l.text.trim())
                        .collect::<Vec<_>>()
                        .join(" "),
                    ls[0].n,
                    true,
                    gate,
                );
            }
        }
        BlockData::Prose {
            markdown: String::new(),
        }
    };
    let mut block = make_block(source, &ls[..end], section, BTreeMap::new(), data);
    match &mut block.data {
        BlockData::Prose { markdown } | BlockData::Table { markdown, .. } => {
            *markdown = block.source.clone()
        }
        _ => {}
    }
    (block, end)
}

pub fn parse(source: &str) -> (Document, Vec<Diagnostic>) {
    parse_with_text(source, |_| {})
}

fn parse_with_text(
    source: &str,
    mut observe: impl FnMut(&text::Segment<'_>),
) -> (Document, Vec<Diagnostic>) {
    let lines = lines(source);
    let mut gate = Gate::default();
    let mut korean = korean::Lint::default();
    let mut labels = BTreeSet::new();
    let mut visit = |node: text::Segment<'_>, gate: &mut Gate| {
        observe(&node);
        if let Some(raw) = node.raw {
            korean.check(raw, *node.lines.start(), gate);
            lint::inner_labels(raw, *node.lines.start(), &mut labels, gate);
        }
    };
    let (header, mut p, fields) = parse_header(&lines, &mut visit, &mut gate);
    let body_line = (p + 1).min(lines.len());
    let mut sections = vec![Section {
        title: None,
        line: body_line,
        byte: 0,
        level: 2,
        blocks: vec![],
    }];
    let mut count = 0;
    let mut inline_assets: BTreeMap<String, InlineAsset> = BTreeMap::new();
    while p < lines.len() {
        let l = lines[p];
        if l.text.trim().is_empty() {
            p += 1;
            continue;
        }
        if let Some(title) = heading(l.text) {
            let level = if source_heading(title)
                || title == "부록"
                || title.starts_with("부록 ")
                || title.starts_with("부록:")
                || title.starts_with("부록—")
                || title.starts_with("부록-")
            {
                3
            } else {
                2
            };
            if level == 2 {
                count += 1;
                if count == 6 {
                    gate.error(
                        l.n,
                        "sections-many",
                        "more than five finding sections",
                        "merge two sections or move details under ## 부록",
                    );
                }
                if lint::plain(title).split_whitespace().count() <= 2 {
                    gate.warn(
                        l.n,
                        "topic-heading",
                        "heading reads as a topic, not a finding",
                        "## <what happened and what changed>",
                    );
                }
            }
            sections.push(Section {
                title: Some(title.into()),
                line: l.n,
                byte: l.byte,
                level,
                blocks: vec![],
            });
            p += 1;
            continue;
        }
        if l.text.trim() == "::" {
            gate.error(
                l.n,
                "block-unopened",
                "\"::\" closes a block, but no block is open",
                "delete the stray :: line",
            );
            p += 1;
            continue;
        }
        if field(l.text) {
            gate.error(
                l.n,
                "header-order",
                "header field occurs in the body",
                "move it above the first ## heading",
            );
            p += 1;
            continue;
        }
        let section = sections.last_mut().unwrap();
        if let Some((kind, tail)) = directive(l.text) {
            let mut j = p + 1;
            let mut nested = false;
            while j < lines.len() {
                let next = lines[j];
                if next.text.trim() == "::" {
                    break;
                }
                if !matches!(kind, "figure" | "asset") {
                    if heading(next.text).is_some() {
                        break;
                    }
                    if directive(next.text).is_some() {
                        nested = true;
                        gate.error(
                            next.n,
                            "block-nested",
                            format!("blocks cannot nest inside ::{kind}"),
                            "close the open block with :: before starting another",
                        );
                        break;
                    }
                }
                j += 1;
            }
            let closed = lines.get(j).is_some_and(|line| line.text.trim() == "::");
            if !closed {
                if !nested {
                    gate.error(
                        l.n,
                        "block-unclosed",
                        format!("::{kind} is not closed"),
                        "add a line with only :: after the last row",
                    );
                }
                // Without a closing fence we do not know where the block body ends.
                // Skip its row checks rather than emitting follow-on errors.
                p = j;
                continue;
            }
            let end = j + 1;
            if kind == "asset" {
                let a = attrs(tail, attr_keys("asset").unwrap(), l.n, &mut gate);
                let id = a.get("id").map(String::as_str).unwrap_or("");
                let asset_type = a.get("type").map(String::as_str).unwrap_or("svg");
                if !re!(r"^[a-z0-9][a-z0-9._-]*$").is_match(id) {
                    gate.error(
                        l.n,
                        "bad-asset",
                        format!("invalid ::asset id `{id}`"),
                        "::asset id=chart-1 type=svg",
                    );
                } else if asset_type != "svg" {
                    gate.error(
                        l.n,
                        "bad-asset",
                        format!("unsupported inline ::asset type `{asset_type}`"),
                        "use type=svg for inline assets, or pass --asset id=path to ade publish",
                    );
                } else if inline_assets.contains_key(id) {
                    gate.error(
                        l.n,
                        "duplicate-id",
                        format!("duplicate ::asset id `{id}`"),
                        "give each ::asset block a unique id",
                    );
                } else {
                    inline_assets.insert(
                        id.to_owned(),
                        InlineAsset {
                            id: id.to_owned(),
                            kind: asset_type.to_owned(),
                            content: lines[p + 1..j]
                                .iter()
                                .map(|line| line.text)
                                .collect::<Vec<_>>()
                                .join("\n"),
                            line: l.n,
                        },
                    );
                }
            } else if let Some(keys) = attr_keys(kind) {
                let a = attrs(tail, keys, l.n, &mut gate);
                let data = blocks::parse(kind, &a, &lines[p + 1..j], l.n, &mut gate);
                section
                    .blocks
                    .push(make_block(source, &lines[p..end], section, a, data));
            } else {
                gate.error(
                    l.n,
                    "kind-unknown",
                    format!("unknown block kind {kind:?}"),
                    format!("use one of {KINDS}"),
                );
            }
            p = end;
        } else {
            let (block, n) = prose(source, &lines[p..], section, &mut gate);
            section.blocks.push(block);
            p += n;
        }
    }
    if sections.first().is_some_and(|s| s.blocks.is_empty()) {
        sections.remove(0);
    }
    let document = Document {
        header,
        sections,
        assets: inline_assets,
    };
    text::body(&document, source, |node| visit(node, &mut gate));
    lint::document(&document, &fields, body_line, &mut gate);
    gate.0.sort_by_key(|d| d.line);
    (document, gate.0)
}

pub fn parse_published(source: &str) -> (Document, Vec<Diagnostic>) {
    let (doc, mut diagnostics) = parse(source);
    diagnostics.retain(|d| !AUTHORING.contains(&d.code));
    // Published reports can predate these rules. Keep the new projection and
    // surface the new diagnostics without making an eligible revision unreadable.
    for d in &mut diagnostics {
        if d.code == "state-mark"
            || (d.code == "verdict-long"
                && lint::legacy_verdict_len(&doc.header.verdict) <= VERDICT_LIMIT)
        {
            d.level = Level::Warn;
        }
    }
    (doc, diagnostics)
}

pub fn patch_diagnostics(start: usize, replacement: &str, diagnostics: &mut [Diagnostic]) {
    let end = start + lines(replacement).len();
    for d in diagnostics.iter_mut() {
        if (start..end).contains(&d.line) {
            d.line = d.line - start + 1;
        } else {
            // Whole-report checks (e.g. a changed total in the verdict) can point
            // outside the replacement. Keep the original location as context.
            d.message
                .push_str(&format!(" (report line {}, outside replacement)", d.line));
            d.line = 1;
        }
    }
    diagnostics.sort_by_key(|d| d.line);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn derived_counts_warn_only_for_the_named_population() {
        let input = |verdict| {
            format!(
                "# 확인 수를 표로 검증한다\n> {verdict}\nstatus: info\nask: none\nrisk: none\ngaps: none\n\n## 결과 세부 항목을 확인함\n::states\n| 항목 | 판정 |\n|---|---|\n| A | 유지 |\n| B | 변경 |\n| C | 유지 |\n::\n"
            )
        };
        for (verdict, contradicts) in [
            ("유지 3개로 파악했다.", true),
            ("유지 2개로 파악했다.", false),
            ("전체 3개로 파악했다.", false),
        ] {
            let (_, ds) = parse(&input(verdict));
            assert!(!ds.iter().any(|d| d.level == Level::Error));
            assert_eq!(
                ds.iter()
                    .any(|d| d.code == "derived-number" && d.level == Level::Warn && d.line == 2),
                contradicts,
                "{verdict}: {ds:?}"
            );
        }
    }

    #[test]
    fn korean_style_warnings_lie_in_text_nodes_and_outside_code_nodes() {
        use std::{fs, path::Path};
        fn check(dir: &Path, files: &mut usize) {
            for entry in fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    check(&path, files);
                } else if path.extension().is_some_and(|ext| ext == "md") {
                    *files += 1;
                    let source = fs::read_to_string(&path).unwrap();
                    let (mut text, mut code) = (Vec::new(), Vec::new());
                    let (_, diagnostics) = parse_with_text(&source, |node| {
                        if node.raw.is_some() {
                            text.push(node.lines.clone());
                        } else {
                            code.push(node.lines.clone());
                        }
                    });
                    for d in diagnostics.iter().filter(|d| d.code.starts_with("ko-")) {
                        assert!(
                            text.iter().any(|range| range.contains(&d.line)),
                            "{}: {d}",
                            path.display()
                        );
                        assert!(
                            !code.iter().any(|range| range.contains(&d.line)),
                            "{}: {d}",
                            path.display()
                        );
                    }
                }
            }
        }
        let mut files = 0;
        check(
            &Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures"),
            &mut files,
        );
        assert!(files >= 38);
    }

    #[test]
    fn markdown_fences_do_not_create_directives_or_sections() {
        let input = "# Code example is kept as prose\n> Example only.\nstatus: info\nask: none\nrisk: none\ngaps: none\n\n```md\n## Not an ADE section\n::todo\n```\n";
        let (doc, ds) = parse(input);
        assert!(!ds.iter().any(|d| d.level == Level::Error));
        assert_eq!(doc.sections.len(), 1);
        assert!(matches!(
            doc.sections[0].blocks[0].data,
            BlockData::Prose { .. }
        ));
    }
}
