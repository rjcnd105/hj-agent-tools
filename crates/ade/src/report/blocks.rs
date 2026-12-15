use super::*;

const ROW_FIX: &str = "use one | separator between fields";
const PATH_FIX: &str = "path: A -> B; B -x C";

pub fn cell(raw: &str) -> Cell {
    let raw = raw.trim();
    cell_with_literals(raw, inline_code_ranges(raw))
}

pub fn cell_with_literals(raw: &str, code_ranges: Vec<std::ops::Range<usize>>) -> Cell {
    let mut hits: Vec<(usize, usize, usize, Mark, Option<&str>)> = Vec::new();

    // 1. Scan `:mark[...]{tone}` strictly per non-code segment so backticks like
    //    `` `:mark[` :mark[정상] `` can never swallow a real mark after the code span.
    let mut cursor = 0;
    let mut segments = Vec::new();
    for r in &code_ranges {
        if r.start > cursor {
            segments.push((cursor, r.start));
        }
        cursor = cursor.max(r.end);
    }
    if cursor < raw.len() {
        segments.push((cursor, raw.len()));
    }
    let mark_re = re!(r":mark\[([^\]]+)\](?:\{([a-zA-Z가-힣!+?_-]+)\})?");
    for (seg_start, seg_end) in segments {
        for m in mark_re.captures_iter(&raw[seg_start..seg_end]) {
            let whole = m.get(0).unwrap();
            let inner = m.get(1).unwrap().as_str();
            let tone = m.get(2).map(|t| t.as_str()).unwrap_or("hl");
            let mark = match tone {
                "warn" | "anomaly" | "!" => Mark::Anomaly,
                "ok" | "good" | "+" => Mark::Good,
                "unknown" | "?" => Mark::Unknown,
                "est" | "inferred" | "추정" => Mark::Inferred,
                "example" | "예시" => Mark::Example,
                _ => Mark::Highlight,
            };
            hits.push((
                seg_start + whole.start(),
                seg_start + whole.end(),
                seg_start + whole.end(),
                mark,
                Some(inner),
            ));
        }
    }

    // 2. Scan existing ADE `!`/`+`/`?` and `(추정)`/`(예시)` tokens across `raw`,
    //    allowing `!` immediately before an inline code span (e.g. !`a -> b`).
    for m in re!(r"(?:^|\s)([!+?])[^\s|()]+|\((추정|예시)\)").captures_iter(raw) {
        let whole = m.get(0).unwrap();
        let (mark, start, remove_end) = if let Some(s) = m.get(1) {
            if s.as_str() == "!" && raw[s.end()..].starts_with('[') {
                continue;
            }
            (
                match s.as_str() {
                    "!" => Mark::Anomaly,
                    "+" => Mark::Good,
                    _ => Mark::Unknown,
                },
                s.start(),
                s.end(),
            )
        } else if let Some(tag) = m.get(2) {
            (
                if tag.as_str() == "추정" {
                    Mark::Inferred
                } else {
                    Mark::Example
                },
                whole.start(),
                whole.end(),
            )
        } else {
            continue;
        };
        let next_code = code_ranges.partition_point(|r| r.end <= start);
        if code_ranges
            .get(next_code)
            .is_some_and(|r| r.contains(&start))
        {
            continue;
        }
        hits.push((start, remove_end, whole.end(), mark, None));
    }

    hits.sort_by_key(|h| (h.0, std::cmp::Reverse(h.4.is_some())));
    let mut marks = Vec::new();
    let mut text = String::new();
    let mut out_end = 0usize;
    let mut byte_pos = 0usize;
    let mut utf16_pos = 0usize;
    let mut advance_utf16 = |target: usize| -> usize {
        if target > byte_pos {
            utf16_pos += raw[byte_pos..target].encode_utf16().count();
            byte_pos = target;
        }
        utf16_pos
    };

    for (start, remove_end, whole_end, mark, replacement) in hits {
        if start < out_end {
            continue;
        }
        text.push_str(&raw[out_end..start]);
        if let Some(inner) = replacement {
            text.push_str(inner);
        }
        out_end = remove_end;
        let u_start = advance_utf16(start);
        let u_end = advance_utf16(whole_end);
        marks.push(MarkSpan {
            mark,
            range: Range {
                start: u_start,
                end: u_end,
            },
        });
    }
    text.push_str(&raw[out_end..]);
    let text = text.trim().to_owned();
    let quantity = quantity(&text);
    Cell {
        raw: raw.into(),
        text,
        marks,
        code_ranges,
        quantity,
        state: None,
    }
}

fn duration(s: &str) -> Option<f64> {
    let s: String = s
        .replace("시간", "h")
        .replace('분', "m")
        .replace('초', "s")
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    let m = re!(r"^(?:(\d+(?:\.\d+)?)d)?(?:(\d+(?:\.\d+)?)h)?(?:(\d+(?:\.\d+)?)m)?(?:(\d+(?:\.\d+)?)s)?(?:(\d+(?:\.\d+)?)ms)?$").captures(&s)?;
    if s.is_empty() {
        return None;
    }
    let n = [86400., 3600., 60., 1., 0.001]
        .into_iter()
        .enumerate()
        .map(|(i, factor)| {
            m.get(i + 1)
                .and_then(|x| x.as_str().parse::<f64>().ok())
                .unwrap_or_default()
                * factor
        })
        .sum::<f64>();
    n.is_finite().then_some(n)
}
fn quantity(s: &str) -> Option<Quantity> {
    let s = s
        .trim_matches(['*', '`'])
        .trim_start_matches(['~', '약'])
        .trim()
        .replace(',', "");
    let q = |unit: &str, value: f64| {
        value.is_finite().then(|| Quantity {
            unit: unit.to_owned(),
            value,
        })
    };
    if let Some(days) = match s.as_str() {
        "반나절" => Some(0.5),
        "하루" => Some(1.),
        "이틀" => Some(2.),
        "사흘" => Some(3.),
        "나흘" => Some(4.),
        _ => None,
    } {
        return q("seconds", days * 86400.);
    }
    if let Some(sec) = duration(&s) {
        return q("seconds", sec);
    }
    let m = re!(r"^(-?\d+(?:\.\d+)?)\s*([A-Za-z가-힣/%]*)$").captures(&s)?;
    let value = m[1].parse::<f64>().ok()?;
    match &m[2] {
        "일" => q("seconds", value * 86400.),
        "주" => q("seconds", value * 604800.),
        "개월" | "달" => q("seconds", value * 2592000.),
        _ => q(&m[2], value),
    }
}

fn stats_series(values: &str) -> Vec<Cell> {
    let code = inline_code_ranges(values);
    let mut series = Vec::new();
    let mut start = 0;
    for (at, arrow) in values.match_indices("->") {
        let next = code.partition_point(|r| r.end <= at);
        if code.get(next).is_some_and(|r| r.contains(&at)) {
            continue;
        }
        series.push(cell(&values[start..at]));
        start = at + arrow.len();
    }
    series.push(cell(&values[start..]));
    series
}

fn split_cells(t: &str, table: bool) -> Vec<String> {
    let s = t.trim().strip_prefix('|').unwrap_or(t.trim());
    let mut out = vec![];
    let mut cell = String::new();
    let mut escaped = false;
    for c in s.chars() {
        match (escaped, c) {
            (true, '|') => {
                cell.push('|');
                escaped = false;
            }
            (true, _) => {
                cell.push('\\');
                cell.push(c);
                escaped = false;
            }
            (false, '\\') => escaped = true,
            (false, '|') => {
                out.push(cell.trim().to_owned());
                cell.clear();
            }
            (false, _) => cell.push(c),
        }
    }
    if escaped {
        cell.push('\\');
    }
    if !(table && s.ends_with('|') && cell.is_empty() && !out.is_empty()) {
        out.push(cell.trim().into());
    }
    out
}
fn part(cs: &[String], i: usize) -> &str {
    cs.get(i).map_or("", String::as_str)
}
fn sep(cols: &[String]) -> bool {
    cols.iter().all(|c| re!(r"^:?-+:?$").is_match(c))
}
pub(super) fn separator(t: &str) -> bool {
    sep(&split_cells(t, true))
}

pub(super) fn table(ls: &[Line<'_>], context: &str, gate: &mut Gate) -> Table {
    let context = if context.starts_with("::") {
        context
    } else {
        "Markdown table"
    };
    const FIX: &str = "| Item | Result |\n|---|---|\n| Example | 확인 |";
    if ls.len() < 2 {
        gate.error(
            ls.first().map_or(1, |l| l.n),
            "table",
            format!("{context}: expected a header and separator row"),
            FIX,
        );
        return Table::default();
    }
    let heads = split_cells(ls[0].text, true);
    let separator = split_cells(ls[1].text, true);
    if !sep(&separator) || heads.len() != separator.len() {
        gate.error(
            ls[1].n,
            "table",
            format!("{context}: separator must have {} columns", heads.len()),
            FIX,
        );
        return Table::default();
    }
    let rows = ls[2..]
        .iter()
        .filter_map(|l| {
            let cells = split_cells(l.text, true);
            if cells.len() != heads.len() {
                gate.error(
                    l.n,
                    "table",
                    format!(
                        "{context}: row has {} cells, header has {}",
                        cells.len(),
                        heads.len()
                    ),
                    ROW_FIX,
                );
                return None;
            }
            Some(TableRow {
                cells: cells.iter().map(|v| cell(v)).collect(),
                line: l.n,
            })
        })
        .collect();
    Table {
        header_line: ls[0].n,
        headers: heads.iter().map(|v| cell(v)).collect(),
        rows,
    }
}

pub(super) fn parse(
    kind: &str,
    a: &BTreeMap<String, String>,
    body: &[Line<'_>],
    line: usize,
    gate: &mut Gate,
) -> BlockData {
    let rows: Vec<_> = body
        .iter()
        .copied()
        .filter(|l| !l.text.trim().is_empty())
        .collect();
    if rows.is_empty() && kind != "figure" {
        gate.error(
            line,
            "block-empty",
            format!("::{kind} has no rows"),
            "add rows or remove the block",
        );
    }
    let attr = |s: &str| a.get(s).map_or("", String::as_str);
    match kind {
        "stats" => {
            let axis: Vec<_> = a
                .get("axis")
                .map(|s| s.split([',', '|']).map(|s| s.trim().into()).collect())
                .unwrap_or_default();
            let rows = rows
                .iter()
                .map(|l| {
                    let c = split_cells(l.text, false);
                    let (label, values) = (part(&c, 0), part(&c, 1));
                    let series = stats_series(values);
                    if label.is_empty() || series.iter().any(|v| v.raw.is_empty()) {
                        gate.error(
                            l.n,
                            "row",
                            "stats row needs a label and value(s)",
                            "Metric | 12ms -> !30ms -> +13ms",
                        );
                    } else if !axis.is_empty() && series.len() > 1 && series.len() > axis.len() {
                        gate.error(
                            l.n,
                            "row",
                            "stats row has more values than axis labels",
                            "axis=\"before, during, after\"",
                        );
                    }
                    StatRow {
                        label: cell(label),
                        series,
                        note: cell(part(&c, 2)),
                        line: l.n,
                    }
                })
                .collect();
            BlockData::Stats { axis, rows }
        }
        "trace" => trace(&rows, line, gate),
        "compare" => {
            let mut table = if rows.is_empty() {
                Table::default()
            } else {
                table(&rows, "::compare", gate)
            };
            for row in &mut table.rows {
                for c in &mut row.cells {
                    if let Some(t) = c.raw.strip_prefix("**").and_then(|t| t.strip_suffix("**")) {
                        *c = cell(t);
                    }
                }
            }
            let picked_row = pick(
                a,
                table.rows.iter().map(|r| r.cells[0].raw.as_str()),
                line,
                gate,
            );
            let numeric_max = table
                .headers
                .iter()
                .enumerate()
                .map(|(i, c)| {
                    if i == 0 || c.text == "결정" {
                        return None;
                    }
                    let mut qs = table.rows.iter().map(|r| r.cells[i].quantity.as_ref());
                    let first = qs.next()??;
                    qs.try_fold(first.value, |max, q| {
                        let q = q?;
                        (q.unit == first.unit).then_some(max.max(q.value))
                    })
                })
                .collect();
            BlockData::Compare {
                table,
                picked_row,
                numeric_max,
            }
        }
        "decision" => {
            let mut question = Cell::default();
            let mut question_line = line;
            let mut options: Vec<DecisionRow> = Vec::new();
            let strip_label = |s: &str, labels: &[&str]| -> String {
                let s = s.trim();
                for label in labels {
                    if let Some(rest) = s.strip_prefix(label) {
                        return rest.trim().into();
                    }
                }
                s.into()
            };
            for l in rows {
                let indented = l.text.starts_with([' ', '\t']);
                let t = l.text.trim();
                if !indented && let Some(v) = t.strip_prefix("- ") {
                    let c = split_cells(v, true);
                    if c.len() != 2 || c.iter().any(String::is_empty) {
                        gate.error(
                            l.n,
                            "row",
                            "malformed decision option",
                            "- Option A | Consequence A",
                        );
                    } else {
                        options.push(DecisionRow {
                            option: cell(&c[0]),
                            consequence: cell(&c[1]),
                            gain: None,
                            cost: None,
                            next: None,
                            revert: None,
                            line: l.n,
                        });
                    }
                } else if !options.is_empty()
                    && (t.starts_with("+ ")
                        || t.starts_with("! ")
                        || t.starts_with("> ")
                        || t.starts_with("~ ")
                        || (indented && t.starts_with("- ")))
                {
                    let last = options.last_mut().unwrap();
                    if let Some(v) = t.strip_prefix("+ ") {
                        let clean = strip_label(v, &["효과:", "좋아짐:", "좋아지는 점:", "이점:"]);
                        if !clean.is_empty() {
                            last.gain = Some(cell(&clean));
                        }
                    } else if let Some(v) = t.strip_prefix("! ").or_else(|| t.strip_prefix("- ")) {
                        let clean = strip_label(v, &["감수:", "감수할 점:", "비용·위험:", "비용:", "위험:"]);
                        if !clean.is_empty() {
                            last.cost = Some(cell(&clean));
                        }
                    } else if let Some(v) = t.strip_prefix("> ") {
                        let clean = strip_label(v, &["선택 후:", "선택 시:", "다음:", "다음 작업:", "실행:"]);
                        if !clean.is_empty() {
                            last.next = Some(cell(&clean));
                        }
                    } else if let Some(v) = t.strip_prefix("~ ") {
                        let clean = strip_label(v, &["되돌림:", "복구:", "롤백:"]);
                        if !clean.is_empty() {
                            last.revert = Some(cell(&clean));
                        }
                    }
                } else if !question.raw.is_empty() || !options.is_empty() {
                    gate.error(
                        l.n,
                        "row",
                        "decision needs one question before the options",
                        "Which option should we choose?",
                    );
                } else {
                    question = cell(t);
                    question_line = l.n;
                }
            }
            if question.raw.is_empty() {
                gate.error(
                    line,
                    "row",
                    "decision has no question line",
                    "Which option should we choose?",
                );
            }
            let picked_row = pick(a, options.iter().map(|o| o.option.raw.as_str()), line, gate);
            let defer = a.get("defer").filter(|s| !s.is_empty()).map(|s| {
                let (when, what) = s.split_once(':').unwrap_or(("", s));
                Defer {
                    when: when.trim().into(),
                    what: cell(what),
                }
            });
            BlockData::Decision {
                question,
                question_line,
                rows: options,
                picked_row,
                defer,
            }
        }
        "states" => {
            let table = if let Some(l) = rows.iter().find(|l| !l.text.trim_start().starts_with('|'))
            {
                gate.error(
                    l.n,
                    "states-not-table",
                    "::states must contain a Markdown table",
                    "| Item | 결과 |\n|---|---|\n| Example | 완료 |",
                );
                Table::default()
            } else if rows.is_empty() {
                Table::default()
            } else {
                table(&rows, "::states", gate)
            };
            matrix(table, line, gate)
        }
        "todo" => {
            let rows: Vec<_> = rows
                .iter()
                .map(|l| {
                    let c = split_cells(l.text, false);
                    if part(&c, 0).is_empty() {
                        gate.error(
                            l.n,
                            "row",
                            "todo row needs an action",
                            "Action | Owner | Due date",
                        );
                    }
                    TodoRow {
                        what: cell(part(&c, 0)),
                        owner: cell(part(&c, 1)),
                        due: cell(part(&c, 2)),
                        line: l.n,
                    }
                })
                .collect();
            let open = rows
                .iter()
                .filter(|r| r.owner.raw.is_empty() || r.due.raw.is_empty())
                .count();
            BlockData::Todo { rows, open }
        }
        "figure" => {
            let (lang, alt) = (attr("lang"), attr("alt"));
            if !matches!(lang, "mermaid" | "d2" | "typst" | "svg") {
                gate.error(
                    line,
                    "figure",
                    "figure needs a supported lang",
                    "lang=mermaid (or d2, typst, svg)",
                );
            }
            if alt.trim().is_empty() {
                gate.error(
                    line,
                    "figure",
                    "figure needs a one-line summary",
                    "alt=\"what the figure shows\"",
                );
            }
            BlockData::Figure {
                lang: lang.into(),
                alt: alt.into(),
                code: body.iter().map(|l| l.text).collect::<Vec<_>>().join("\n"),
                path: None,
            }
        }
        "table" => {
            let (table, _) = super::table::parse_rich_table(a, body, line, gate);
            BlockData::RichTable(table)
        }
        "form" => parse_form(&rows, line, gate),
        _ => unreachable!(),
    }
}

fn parse_form(rows: &[Line<'_>], line: usize, gate: &mut Gate) -> BlockData {
    let mut fields = Vec::new();
    let mut seen = BTreeSet::new();
    for l in rows {
        let c = split_cells(l.text, false);
        let head = part(&c, 0);
        let mut head_parts = head.split_whitespace();
        let kind_str = head_parts.next().unwrap_or("");
        let name = head_parts.next().unwrap_or("");
        let extra = head_parts.next();
        let kind = match kind_str {
            "choice" => FormFieldKind::Choice,
            "check" => FormFieldKind::Check,
            "field" => FormFieldKind::Field,
            _ => {
                gate.error(
                    l.n,
                    "bad-field",
                    format!("unknown ::form field type `{kind_str}`"),
                    "choice layout | 질문 | 안 A | 안 B",
                );
                continue;
            }
        };
        if name.is_empty() || extra.is_some() || !re!(r"^[a-z][a-z0-9_-]*$").is_match(name) {
            gate.error(
                l.n,
                "bad-field",
                format!("invalid ::form field name `{name}`"),
                "use lowercase letters, digits, '-' or '_' starting with a letter",
            );
            continue;
        }
        if !seen.insert(name.to_owned()) {
            gate.error(
                l.n,
                "bad-field",
                format!("duplicate ::form field name `{name}`"),
                "give every form field a unique name",
            );
            continue;
        }
        let label_raw = part(&c, 1);
        if label_raw.is_empty() {
            gate.error(
                l.n,
                "bad-field",
                format!("::form field `{name}` needs a prompt label"),
                "choice layout | 어떤 안이 좋은가요? | 안 A | 안 B",
            );
            continue;
        }
        let mut options = Vec::new();
        let mut placeholder = None;
        match kind {
            FormFieldKind::Choice => {
                for raw_opt in c.iter().skip(2).filter(|s| !s.is_empty()) {
                    options.push(parse_form_option(raw_opt));
                }
                if options.len() < 2 {
                    gate.error(
                        l.n,
                        "bad-field",
                        format!("choice field `{name}` needs at least two options"),
                        "choice layout | 질문 | A: 옵션 1 | B: 옵션 2",
                    );
                }
            }
            FormFieldKind::Check => {
                for raw_opt in c.iter().skip(2).filter(|s| !s.is_empty()) {
                    options.push(parse_form_option(raw_opt));
                }
            }
            FormFieldKind::Field => {
                let ph = part(&c, 2);
                if !ph.is_empty() {
                    placeholder = Some(ph.to_owned());
                }
            }
        }
        let mut opt_values = BTreeSet::new();
        for o in &options {
            if kind == FormFieldKind::Check && o.value.contains(',') {
                gate.error(
                    l.n,
                    "bad-field",
                    format!("checkbox option value `{}` in `{name}` cannot contain a comma", o.value),
                    "give the option an ASCII slug prefix: slug: label with comma",
                );
            }
            if !opt_values.insert(o.value.clone()) {
                gate.error(
                    l.n,
                    "bad-field",
                    format!("duplicate option value `{}` in field `{name}`", o.value),
                    "give each option a unique value or label",
                );
            }
        }
        fields.push(FormField {
            name: name.into(),
            kind,
            label: cell(label_raw),
            options,
            placeholder,
            line: l.n,
        });
    }
    if fields.is_empty() && !rows.is_empty() {
        gate.error(line, "bad-field", "::form has no valid fields", "choice pick | 질문 | A | B");
    }
    BlockData::Form { fields }
}

fn parse_form_option(raw: &str) -> FormOption {
    let (head, desc) = raw
        .split_once(" — ")
        .or_else(|| raw.split_once(" -- "))
        .map(|(h, d)| (h.trim(), Some(d.trim().to_owned()).filter(|s| !s.is_empty())))
        .unwrap_or((raw.trim(), None));
    let value = head
        .split_once(':')
        .map(|(slug, _)| slug.trim())
        .filter(|slug| !slug.is_empty() && slug.len() <= 24 && re!(r"^[A-Za-z0-9_-]+$").is_match(slug))
        .unwrap_or(head)
        .to_owned();
    FormOption {
        value,
        label: head.to_owned(),
        desc,
    }
}

fn pick<'a>(
    attrs: &BTreeMap<String, String>,
    mut names: impl Iterator<Item = &'a str>,
    line: usize,
    gate: &mut Gate,
) -> Option<usize> {
    let pick = attrs.get("pick")?;
    let found = names.position(|name| name == pick);
    if found.is_none() {
        gate.error(
            line,
            "pick-nomatch",
            "pick matches no option",
            "copy the option label exactly into pick=\"...\"",
        );
    }
    found
}

fn path(input: &str, line: usize, gate: &mut Gate) -> TracePath {
    let mut out = TracePath::default();
    for segment in input.split(';') {
        let mut end = 0;
        let mut parts = Vec::new();
        let mut edges = Vec::new();
        for m in re!(r"->|\s+-x\s+").find_iter(segment) {
            parts.push(&segment[end..m.start()]);
            edges.push(m.as_str().trim() == "-x");
            end = m.end();
        }
        parts.push(&segment[end..]);
        if edges.is_empty() {
            gate.error(line, "path-syntax", "path segment needs an edge", PATH_FIX);
            continue;
        }
        let mut ids = Vec::new();
        for name in parts {
            let name = name.trim();
            let anomaly = name.starts_with('!');
            let name = name.strip_prefix('!').unwrap_or(name).trim();
            if name.is_empty() {
                gate.error(line, "path-syntax", "empty node name", PATH_FIX);
                ids.push(None);
                continue;
            }
            let i = if let Some(i) = out.nodes.iter().position(|n| n.name == name) {
                out.nodes[i].anomaly |= anomaly;
                i
            } else {
                out.nodes.push(PathNode {
                    name: name.into(),
                    anomaly,
                    muted: true,
                });
                out.nodes.len() - 1
            };
            ids.push(Some(i));
        }
        for (pair, unused) in ids.windows(2).zip(edges) {
            if let [Some(from), Some(to)] = pair {
                out.edges.push(PathEdge {
                    from: *from,
                    to: *to,
                    unused,
                });
                if !unused {
                    out.nodes[*from].muted = false;
                    out.nodes[*to].muted = false;
                }
            }
        }
    }
    out
}
const DAY: i64 = 86_400_000;
fn timestamp(s: &str, day: &mut Option<i64>, prev: Option<i64>) -> Option<i64> {
    let clock = |m: &regex::Captures<'_>, from: usize| {
        (0..3)
            .zip([3_600_000i64, 60_000, 1_000])
            .map(|(j, factor)| {
                m.get(from + j)
                    .and_then(|x| x.as_str().parse::<i64>().ok())
                    .unwrap_or_default()
                    * factor
            })
            .sum::<i64>()
    };
    let midnight = |year, month, day| {
        jiff::civil::Date::new(year, month, day)
            .ok()?
            .at(0, 0, 0, 0)
            .in_tz("UTC")
            .ok()
            .map(|d| d.timestamp().as_millisecond())
    };
    let t = if let Some(m) =
        re!(r"^(\d{4})-(\d{1,2})-(\d{1,2})(?:[ T](\d{1,2}):(\d{2})(?::(\d{2}))?)?$").captures(s)
    {
        *day = Some(midnight(
            m[1].parse().ok()?,
            m[2].parse().ok()?,
            m[3].parse().ok()?,
        )?);
        (*day)? + clock(&m, 4)
    } else if let Some(m) =
        re!(r"^(\d{1,2})/(\d{1,2})(?:\s+(\d{1,2}):(\d{2})(?::(\d{2}))?)?$").captures(s)
    {
        *day = Some(midnight(2000, m[1].parse().ok()?, m[2].parse().ok()?)?);
        (*day)? + clock(&m, 3)
    } else if let Some(m) = re!(r"^(\d{1,2}):(\d{2})(?::(\d{2}))?$").captures(s) {
        if m[1].parse::<i64>().ok()? >= 24
            || m[2].parse::<i64>().ok()? >= 60
            || m.get(3)
                .is_some_and(|v| v.as_str().parse::<i64>().unwrap_or(60) >= 60)
        {
            return None;
        }
        let t = day.unwrap_or(0) + clock(&m, 1);
        if let Some(p) = prev.filter(|&p| p > t) {
            let delta = p.checked_sub(t)?;
            t.checked_add((1 + (delta - 1) / DAY).checked_mul(DAY)?)?
        } else {
            t
        }
    } else if let Some(offset) = s.strip_prefix("T+").or_else(|| s.strip_prefix('+')) {
        let v = duration(offset)? * 1000.;
        if v >= i64::MAX as f64 {
            return None;
        }
        v as i64
    } else {
        return None;
    };
    (!prev.is_some_and(|p| p > t)).then_some(t)
}

fn trace(input: &[Line<'_>], line: usize, gate: &mut Gate) -> BlockData {
    let mut diagram = None;
    let mut phases = Vec::new();
    let mut rows = Vec::new();
    let (mut day, mut prev) = (None, None);
    for (i, l) in input.iter().enumerate() {
        let t = l.text.trim();
        if let Some(p) = t.strip_prefix("path:") {
            if i != 0 {
                gate.error(
                    l.n,
                    "path-syntax",
                    "path: must occur once at the start of the trace",
                    PATH_FIX,
                );
            }
            diagram = Some(path(p.trim(), l.n, gate));
            continue;
        }
        if let Some(p) = t.strip_prefix('~').map(str::trim).filter(|p| !p.is_empty()) {
            phases.push(Phase {
                name: p.into(),
                start: rows.len(),
                line: l.n,
            });
            continue;
        }
        let c = split_cells(t, false);
        let lead = part(&c, 0);
        // The trace record prefix is structural, unlike inline cell marks.
        // Keep its grammar so timestamps, path node references, and row keys
        // in previously published trace blocks do not change on read.
        let anomaly = lead.starts_with('!');
        let lead = lead.strip_prefix('!').unwrap_or(lead).trim();
        let time = re!(r"^(\d{4}-\d{1,2}-\d{1,2}(?:[ T]\d{1,2}:\d{2}(?::\d{2})?)?|\d{1,2}/\d{1,2}(?:\s+\d{1,2}:\d{2}(?::\d{2})?)?|\d{1,2}:\d{2}(?::\d{2})?|T?\+\d[\w.]*)(?:\s|$)").captures(lead).map(|m| m.get(1).unwrap());
        let rest = time.map_or(lead, |time| lead[time.end()..].trim());
        let node = rest
            .strip_prefix('@')
            .map(str::trim)
            .filter(|n| !n.is_empty());
        let (text, datum) = if node.is_some() || (time.is_some() && rest.is_empty()) {
            (part(&c, 1), part(&c, 2))
        } else {
            (rest, part(&c, 1))
        };
        if text.is_empty() {
            gate.error(
                l.n,
                "row",
                "trace row has no text",
                "14:00 @A | What happened | Evidence",
            );
        }
        let ms = time.and_then(|t| timestamp(t.as_str(), &mut day, prev));
        if ms.is_some() {
            prev = ms;
        }
        lint::text(text, l.n, false, gate);
        rows.push(TraceRow {
            time: time.map(|t| t.as_str().into()),
            node: node.map(str::to_owned),
            text: cell(text),
            datum: cell(datum),
            anomaly,
            ms,
            line: l.n,
        });
    }
    let available = diagram
        .iter()
        .flat_map(|p| &p.nodes)
        .map(|node| node.name.as_str())
        .collect::<Vec<_>>();
    for r in &rows {
        if let Some(n) = &r.node
            && !available.contains(&n.as_str())
        {
            let names = if available.is_empty() {
                "(none)".to_owned()
            } else {
                available
                    .iter()
                    .map(|name| format!("{name:?}"))
                    .collect::<Vec<_>>()
                    .join(", ")
            };
            gate.error(
                r.line,
                "node-unknown",
                format!("@{n} has no matching node; names in path: {names}"),
                "use a listed node after @, or add the missing node to path:",
            );
        }
    }
    if rows.len() > 10 {
        gate.warn(
            line,
            "trace-long",
            "trace has more than 10 rows",
            "keep rows that carry a cause or number",
        );
    }
    if let Some(r) = rows.iter().find(|r| r.time.is_some() && r.ms.is_none()) {
        gate.warn(
            r.line,
            "time",
            "unreadable or backwards time; duration ignores it",
            "14:41 or 11/28 14:41",
        );
    }
    BlockData::Trace {
        path: diagram,
        rows,
        phases,
    }
}

pub(super) fn word(c: &Cell) -> &str {
    c.text.trim_matches(['`', '*']).trim()
}
const STATE_WORDS: [(State, &[&str]); 3] = [
    (
        State::Confirmed,
        &["됨", "예", "통과", "확인", "성공", "확인됨", "완료"],
    ),
    (
        State::Failed,
        &["안 됨", "안됨", "아니오", "실패", "불가", "실패함"],
    ),
    (State::Unverified, &["미확인"]),
];
const STATE_HEADERS: [&str; 4] = ["표시", "확인", "결과", "상태"];

fn state_word(text: &str) -> Option<State> {
    STATE_WORDS
        .iter()
        .find_map(|(state, words)| words.contains(&text).then_some(*state))
}

fn state_atom(raw: &str) -> Option<State> {
    if let Some(state) = state_word(raw) {
        return Some(state);
    }
    let mark = raw
        .chars()
        .next()
        .filter(|m| matches!(m, '!' | '+' | '?'))?;
    let value = &raw[1..];
    if value.is_empty() && mark == '!' {
        // Keep the rendering of published rows; the matrix gate rejects new ones.
        return Some(State::Failed);
    }
    let state = state_word(value);
    if state.is_none()
        && (value.starts_with('[') || value.contains("->") || !re!(r"^[^\s|()`]*$").is_match(value))
    {
        return None;
    }
    if mark == '?' && state != Some(State::Failed) {
        Some(State::Unverified)
    } else {
        state.or(Some(State::Confirmed))
    }
}

pub fn state_transition(raw: &str) -> Option<(&str, &str, State)> {
    let (before, after) = raw.split_once("->")?;
    let (before, after) = (before.trim(), after.trim());
    state_atom(before)?;
    Some((before, after, state_atom(after)?))
}

fn state(c: &Cell, head: &str) -> Option<State> {
    if let Some((_, _, final_state)) = state_transition(&c.raw) {
        return Some(final_state);
    }
    let atom = state_atom(&c.raw);
    if atom != Some(State::Failed)
        && ((head == "미확인" && !c.raw.is_empty())
            || (c.raw.is_empty() && STATE_HEADERS.contains(&head)))
    {
        Some(State::Unverified)
    } else {
        atom
    }
}
fn state_group(label: &str, state: State) -> StateGroup {
    StateGroup {
        label: label.into(),
        state,
        count: 0,
        unknown: 0,
        rows: vec![],
        unverified: BTreeMap::new(),
    }
}
fn matrix(mut table: Table, line: usize, gate: &mut Gate) -> BlockData {
    let heads: Vec<_> = table.headers.iter().map(word).collect();
    let mut state_cols = vec![false; heads.len()];
    let recognized = |s| s != "!" && (state_atom(s).is_some() || state_transition(s).is_some());
    for (i, &head) in heads.iter().enumerate().skip(1) {
        let mut total = 0;
        let mut known = 0;
        let mut bare = 0;
        for row in &table.rows {
            let text = row.cells[i].raw.as_str();
            if !text.is_empty() {
                total += 1;
                known += usize::from(recognized(text));
                bare += usize::from(text == "!");
            }
        }
        let notes = matches!(head, "비고" | "근거" | "메모");
        state_cols[i] = head == "미확인"
            || STATE_HEADERS.contains(&head)
            || (total > 0 && total == known + bare && (!notes || bare == 0));
        let reject_bare = state_cols[i] && bare > 0;
        let accepted = (!notes && known >= total.div_ceil(2) && known < total).then(|| {
            STATE_WORDS
                .iter()
                .flat_map(|(_, words)| words.iter().copied())
                .collect::<Vec<_>>()
                .join(", ")
        });
        if !reject_bare && accepted.is_none() {
            continue;
        }
        for row in &table.rows {
            let text = row.cells[i].raw.as_str();
            if reject_bare && text == "!" {
                gate.error(
                    row.line,
                    "state-mark",
                    format!("{head:?} cell has ! without a state"),
                    "write !실패 or !통과",
                );
            } else if let Some(words) = &accepted
                && !text.is_empty()
                && !recognized(text)
            {
                gate.warn(
                    row.line,
                    "state-word",
                    format!(
                        "{head:?} cell {text:?} is not a state word; accepted state words: {words}"
                    ),
                    "use a state word, or move the detail to a notes column",
                );
            }
        }
    }
    if let Some(i) = heads.iter().position(|h| *h == "판정")
        && !state_cols[i]
    {
        let mut labels: Vec<_> = table.rows.iter().map(|r| word(&r.cells[i])).collect();
        labels.sort_unstable();
        labels.dedup();
        if (1..=4).contains(&labels.len()) {
            let mut groups: Vec<StateGroup> = vec![];
            for (n, row) in table.rows.iter_mut().enumerate() {
                let label = word(&row.cells[i]);
                let label = if matches!(label, "" | "?") {
                    "미확인"
                } else {
                    label
                };
                let idx = groups
                    .iter()
                    .position(|g| g.label == label)
                    .unwrap_or_else(|| {
                        groups.push(state_group(label, State::Verdict));
                        groups.len() - 1
                    });
                row.cells[i].state = Some(State::Verdict);
                groups[idx].rows.push(n);
                groups[idx].count += 1;
            }
            return BlockData::States {
                table,
                state_cols,
                groups,
                all_ok: vec![],
            };
        }
    }
    let mut groups = [
        state_group("안 된 것", State::Failed),
        state_group("일부 미확인", State::Unverified),
        state_group("전부 확인됨", State::Confirmed),
    ];
    let mut any = false;
    for (index, row) in table.rows.iter_mut().enumerate() {
        let (mut fail, mut unknown) = (false, Vec::new());
        let mut named_checks = 0;
        for (i, c) in row
            .cells
            .iter_mut()
            .enumerate()
            .filter(|(i, _)| state_cols[*i])
        {
            c.state = state(c, heads[i]);
            any |= c.state.is_some();
            if c.state == Some(State::Failed) {
                fail = true;
            }
            if c.state == Some(State::Unverified) {
                let (token, description) = state_transition(&c.raw)
                    .map_or_else(|| (word(c), c.text.as_str()), |(_, to, _)| (to, to));
                if matches!(token, "" | "미확인" | "?") {
                    unknown.push(table.headers[i].text.clone());
                } else {
                    // `word` is for state tokens; descriptions retain both code delimiters.
                    let description = description.strip_prefix('?').unwrap_or(description);
                    unknown.push(description.into());
                    if heads[i] == "미확인" {
                        named_checks += re!(r"`[^`]*`")
                            .replace_all(description, "x")
                            .split([',', '·'])
                            .filter(|p| !p.trim().is_empty())
                            .count();
                    }
                }
            }
        }
        let g = &mut groups[if fail {
            0
        } else if unknown.is_empty() {
            2
        } else {
            1
        }];
        g.rows.push(index);
        g.count += 1;
        if g.state == State::Unverified {
            // A row's named checks describe what remains, not extra work on
            // top of the cells marking that row as unverified.
            g.unknown += if named_checks > 0 {
                named_checks
            } else {
                unknown.len()
            };
            g.unverified.insert(index, unknown);
        }
    }
    if !any && !table.headers.is_empty() {
        gate.warn(
            line,
            "states-no-state",
            "::states has no state cell",
            "write 완료 / 실패 / 미확인, or use a plain Markdown table",
        );
    }
    let all_ok = heads
        .iter()
        .enumerate()
        .filter(|&(i, h)| {
            state_cols[i]
                && *h != "미확인"
                && !table.rows.is_empty()
                && table
                    .rows
                    .iter()
                    .all(|row| row.cells[i].state == Some(State::Confirmed))
        })
        .map(|(i, _)| i)
        .collect();
    BlockData::States {
        table,
        state_cols,
        groups: groups.into_iter().collect(),
        all_ok,
    }
}
