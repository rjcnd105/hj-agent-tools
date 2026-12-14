use super::*;
use crate::wire::plain_label;
use std::borrow::Cow;

pub(super) fn plain(s: &str) -> String {
    plain_with_marks(s, false)
}

pub(super) fn legacy_verdict_len(s: &str) -> usize {
    plain_with_marks(s, true).chars().count()
}

fn plain_with_marks(s: &str, spaced_marks: bool) -> String {
    let s = if s.contains(":mark[") {
        Cow::Owned(
            re!(r":mark\[([^\]]+)\](?:\{[a-zA-Z가-힣!+?_-]+\})?")
                .replace_all(s, "$1")
                .into_owned(),
        )
    } else {
        Cow::Borrowed(s)
    };
    let s = if s.contains(['`', '*']) {
        Cow::Owned(s.replace(['`', '*'], ""))
    } else {
        s
    };
    // A fresh CLI process need not compile the mark patterns for unmarked text.
    let s = if s.contains(['!', '+', '?']) {
        let marks = if spaced_marks {
            re!(r"(^|[\s(→>])[!+?]\s*([\d\pL(])")
        } else {
            re!(r"(^|[\s(→>])[!+?]([\d\pL(])")
        };
        marks.replace_all(&s, "$1$2")
    } else {
        Cow::Borrowed(s.as_ref())
    };
    let s = if s.contains('(') {
        re!(r"\((추정|예시)\)").replace_all(&s, "")
    } else {
        Cow::Borrowed(s.as_ref())
    };
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub fn first_sentence(s: &str) -> &str {
    let code = inline_code_ranges(s);
    let mut chars = s.char_indices().peekable();
    while let Some((i, ch)) = chars.next() {
        if matches!(ch, '.' | '?' | '!') && chars.peek().is_some_and(|(_, c)| c.is_whitespace()) {
            let next_code = code.partition_point(|r| r.end <= i);
            if !code.get(next_code).is_some_and(|r| r.contains(&i)) {
                return &s[..i + 1];
            }
        }
    }
    s
}

pub(super) fn text(s: &str, line: usize, paragraph: bool, gate: &mut Gate) {
    let text = plain(s);
    let mut remaining = text.as_str();
    let mut count = 0;
    while !remaining.is_empty() {
        let sentence = first_sentence(remaining);
        count += 1;
        let n = sentence.split_whitespace().count();
        if n > 25 {
            gate.warn(
                line,
                "long-sentence",
                format!("sentence has {n} words (over 25)"),
                "split the sentence at the first cause/effect join",
            );
        }
        remaining = remaining[sentence.len()..].trim_start();
    }
    if paragraph && count > 3 {
        gate.warn(
            line,
            "long-paragraph",
            format!("paragraph has {count} sentences (over 3)"),
            "keep the three that carry a number or a cause; move details under ## 부록",
        );
    }
}

/// Numbers the work gave its own parts (S15, r1, D3, #0f31b5). They carry no
/// meaning to a reader who did not see the work, so each one is reported once.
pub(super) fn inner_labels(s: &str, line: usize, seen: &mut BTreeSet<String>, gate: &mut Gate) {
    // Names of the same shape that readers know from outside the work.
    const KNOWN: &str = "S3 R2 A4 P0 P1 P2 P3 Q1 Q2 Q3 Q4 M1 M2 M3 M4 M5";
    for m in re!(r"#[0-9a-f]{6,}|[A-Zr]\d{1,3}").find_iter(s) {
        let before = s[..m.start()].chars().next_back();
        let after = s[m.end()..].chars().next();
        let joined = |c: Option<char>| c.is_some_and(|c| c.is_ascii_alphanumeric() || c == '_');
        // `카드 작업(S15)` and `S15(카드 작업)` both say what it is.
        let explained = after == Some('(') || (before == Some('(') && after == Some(')'));
        let label = m.as_str();
        if joined(before)
            || joined(after)
            || matches!(before, Some('-' | '/' | '.' | '#'))
            || explained
            || KNOWN.split(' ').any(|known| known == label)
            || !seen.insert(label.into())
        {
            continue;
        }
        gate.warn(
            line,
            "inner-label",
            format!("only those who did the work know {label:?}"),
            "say what it is in words (S15 → 보고서 카드 작업, r1 → 첫 번째 구현)",
        );
    }
}

pub(super) fn document(
    doc: &Document,
    fields: &HashMap<&str, usize>,
    body_line: usize,
    gate: &mut Gate,
) {
    let status = doc.header.status.as_str();
    let closed = matches!(status, "done" | "info");
    if closed && fields.contains_key("ask:") && doc.header.ask != "none" {
        gate.error(
            fields["status:"],
            "done-open",
            format!("status: {status} requires ask: none"),
            "status: partial, or ask: none once no action is needed",
        );
    }
    let mut marks = 0;
    let mut seen = HashMap::new();
    let mut seen_form_fields: HashMap<&str, usize> = HashMap::new();
    for (i, (section, block)) in doc
        .sections
        .iter()
        .flat_map(|s| s.blocks.iter().map(move |b| (s, b)))
        .enumerate()
    {
        if let BlockData::Form { fields } = &block.data {
            for f in fields {
                if let Some(prev_line) = seen_form_fields.insert(f.name.as_str(), f.line) {
                    gate.error(
                        f.line,
                        "duplicate-field",
                        format!("form field `{}` is already defined at line {prev_line}", f.name),
                        "give every ::form field across the document a unique name",
                    );
                }
            }
        }
        if let BlockData::Todo { rows, .. } = &block.data {
            if closed {
                if let Some(row) = rows
                    .iter()
                    .find(|r| r.owner.raw.is_empty() || r.due.raw.is_empty())
                {
                    gate.error(
                        row.line,
                        "done-open",
                        format!("status: {status} cannot leave a todo owner or due date open"),
                        "status: partial, or fill the fields when the material gives them",
                    );
                }
            }
        }
        if matches!(block.data, BlockData::Figure { .. }) {
            continue;
        }
        let directive = !matches!(
            block.data,
            BlockData::Prose { .. } | BlockData::Table { .. } | BlockData::Image { .. }
        );
        let mut n = 0;
        for l in lines(&block.source) {
            let t = l.text;
            if directive
                && (l.n == 1
                    || t.trim_start().starts_with("path:")
                    || t.trim_start().starts_with('~'))
                && t.trim() != "::"
            {
                // A diagram node can still be the only anomaly even though path labels do not enter number lint.
                if l.n > 1 && t.trim_start().starts_with("path:") {
                    n += anomaly_count(t);
                }
                continue;
            }
            n += anomaly_count(t);
            if section.level != 2 {
                continue;
            }
            for m in re!(
                r"(\d[\d,]*(?:\.\d+)?)\s?(만\s?행|ms|%p|%|분|건|초|행|개|주|시간|배|일|GB|MB|명|회)"
            )
            .captures_iter(t)
            {
                let number = &m[1];
                let unit = &m[2];
                // Small integer counts often describe unrelated sets.
                if number.len() == 1 && matches!(unit, "개" | "건" | "행" | "명" | "회") {
                    continue;
                }
                let m = m.get(0).unwrap();
                if t[..m.start()].ends_with(|c: char| {
                    c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | ',' | '/')
                }) || !after_unit(&t[m.end()..])
                {
                    continue;
                }
                let tok: String = m.as_str().chars().filter(|c| !c.is_whitespace()).collect();
                let line = block.line + l.n - 1;
                if let Some((j, from)) = seen.insert(tok.clone(), (i, line)) {
                    if j != i {
                        gate.warn(
                            line,
                            "dup-number",
                            format!("{tok:?} is also stated at line {from}"),
                            "state the number in one block and refer to it in words elsewhere",
                        );
                    }
                }
            }
        }
        marks += n;
        if directive && n > 2 {
            gate.warn(
                block.line,
                "many-marks",
                format!("::{} has {n} anomaly marks (over 2)", block.data.kind()),
                "reserve ! for what an expert would not predict",
            );
        }
    }
    if marks == 0 {
        gate.warn(
            body_line,
            "no-mark",
            "no anomaly is marked in the body",
            "add ! only if there is an unexpected result",
        );
    }
    check_derived_numbers(doc, fields.get("> ").copied().unwrap_or(1), gate);
}

fn after_unit(text: &str) -> bool {
    // Korean particles/endings can attach to the unit. A Latin or numeric
    // continuation is still part of another token (e.g. 12msLabel).
    !text.starts_with(|c: char| c.is_alphanumeric() || c == '_')
        || re!(r"^\p{Hangul}").is_match(text)
}

fn anomaly_count(s: &str) -> usize {
    re!(r"`[^`]*`|(?:^|[\s(→>|])!([^\s\[])")
        .captures_iter(s)
        .filter(|m| m.get(1).is_some())
        .count()
}

// Compare only verdict claims explicitly tied to one rendered label. Do not compare every
// number with every band (two states blocks can describe different populations).
fn check_derived_numbers(doc: &Document, verdict_line: usize, gate: &mut Gate) {
    let compact = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut summaries: BTreeMap<String, Option<usize>> = BTreeMap::new();
    let mut record = |label: &str, count| {
        summaries
            .entry(compact(label))
            .and_modify(|n| {
                if *n != Some(count) {
                    *n = None;
                }
            })
            .or_insert(Some(count));
    };
    for b in doc
        .sections
        .iter()
        .filter(|s| s.level == 2)
        .flat_map(|s| &s.blocks)
    {
        if let BlockData::States {
            table,
            groups,
            all_ok,
            ..
        } = &b.data
        {
            for g in groups {
                record(&g.label, g.count);
                // Every group label counts rows; the extra label counts remaining checks.
                if g.state == State::Unverified {
                    record("남은 확인", g.unknown);
                }
            }
            for &column in all_ok {
                let label = plain_label(&table.headers[column]).into_string();
                record(&label, table.rows.len());
            }
        }
    }
    if summaries.is_empty() {
        return;
    }
    let verdict = compact(&plain_label(&cell(&doc.header.verdict)).into_string());
    for (label, count) in summaries {
        let Some(count) = count else {
            continue;
        };
        let pattern = format!(
            r"(?:^|[\s,·(:]){}(?:은|는|이|가)?\s*[:=]?\s*(\d[\d,]*)\s*(?:개|건|항목)",
            regex::escape(&label)
        );
        let Ok(pat) = regex::Regex::new(&pattern) else {
            continue;
        };
        for n in pat
            .captures_iter(&verdict)
            .filter(|c| after_unit(&verdict[c.get(0).unwrap().end()..]))
            .filter_map(|c| c[1].replace(',', "").parse::<usize>().ok())
        {
            if count != n {
                gate.warn(
                    verdict_line,
                    "derived-number",
                    format!("verdict says {label} {n} but the states summary derives {count}"),
                    "reconcile the verdict count with the table or name the distinct populations",
                );
            }
        }
    }
}

#[test]
fn plain_prose_keeps_the_same_normalization_with_and_without_marks() {
    assert_eq!(plain("  결과\t확인  "), "결과 확인");
    assert_eq!(plain("**결과** `확인`"), "결과 확인");
    assert_eq!(
        plain("->!7 +좋음 (!개선) ?없음? ![그림] (추정) (예시) +"),
        "->7 좋음 (개선) 없음? ![그림] +"
    );
    assert_eq!(plain("(예(추정)시)"), "(예시)");
}

pub fn section_lead(section: &Section) -> Option<String> {
    let BlockData::Prose { markdown } = &section.blocks.iter().find(|b| {
        matches!(&b.data, BlockData::Prose { markdown } if !markdown.trim().is_empty() && !super::special(&lines(markdown)))
    })?.data else { return None; };
    let s = markdown.split_whitespace().collect::<Vec<_>>().join(" ");
    Some(first_sentence(&s).to_owned())
}
