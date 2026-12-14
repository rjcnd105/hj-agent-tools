//! Source locations for report text, shared with the Markdown projection.
use super::{
    BlockData, Document, Section, Table, blocks, inline_markdown_options, prose_kind,
    source_heading,
};
use markdown::mdast::Node;
use std::ops::RangeInclusive;

pub(super) struct Segment<'a> {
    pub lines: RangeInclusive<usize>,
    // Block code has a source range but no text to inspect.
    pub raw: Option<&'a str>,
}

pub(super) fn inline(source: &str, line: usize, visit: impl FnMut(Segment<'_>)) {
    markdown(source, line, &inline_markdown_options(), visit);
}

fn markdown(
    source: &str,
    first: usize,
    options: &markdown::ParseOptions,
    mut visit: impl FnMut(Segment<'_>),
) {
    fn walk<'a>(node: &Node, source: &'a str, first: usize, visit: &mut impl FnMut(Segment<'a>)) {
        if let Some(p) = node.position() {
            let lines = (first + p.start.line - 1)..=(first + p.end.line - 1);
            match node {
                Node::Text(_) => visit(Segment {
                    raw: Some(&source[p.start.offset..p.end.offset]),
                    lines,
                }),
                Node::Code(_) => visit(Segment { raw: None, lines }),
                _ => {}
            }
        }
        // Link targets, definitions and code spans have no visible text children.
        if let Some(children) = node.children() {
            for child in children {
                walk(child, source, first, visit);
            }
        }
    }
    if !source.is_empty()
        && let Ok(root) = markdown::to_mdast(source, options)
    {
        walk(&root, source, first, &mut visit);
    }
}

pub(super) fn body(doc: &Document, source: &str, mut visit: impl FnMut(Segment<'_>)) {
    for Section {
        title,
        line,
        blocks,
        ..
    } in &doc.sections
    {
        if let Some(title) = title {
            if source_heading(title) {
                continue;
            }
            inline(title, *line, &mut visit);
        }
        let mut blocks = blocks.iter().peekable();
        while let Some(block) = blocks.next() {
            if let Some(title) = block.attrs.get("title") {
                inline(title, block.line, &mut visit);
            }
            match &block.data {
                BlockData::Prose { markdown: md } if prose_kind(md, false) == "code" => {
                    let len = super::lines(md).len();
                    visit(Segment {
                        raw: None,
                        lines: block.line..=block.line + len - 1,
                    });
                }
                BlockData::Prose { .. } => {
                    // Quote/list Markdown can span ADE's pinnable prose blocks. An ADE code
                    // block is a hard break: its closer must not open another Markdown fence.
                    let mut end = block.bytes.end;
                    while let Some(b) = blocks.next_if(|b| {
                        matches!(&b.data,
                        BlockData::Prose { markdown: md } if prose_kind(md, false) != "code")
                    }) {
                        end = b.bytes.end;
                    }
                    markdown(
                        &source[block.bytes.start..end],
                        block.line,
                        &markdown::ParseOptions::default(),
                        &mut visit,
                    );
                }
                BlockData::Table { table, .. } | BlockData::Compare { table, .. } => {
                    table_text(table, false, &mut visit)
                }
                BlockData::States { table, .. } => table_text(table, true, &mut visit),
                BlockData::Stats { rows, .. } => {
                    for row in rows {
                        for cell in std::iter::once(&row.label)
                            .chain(&row.series)
                            .chain([&row.note])
                        {
                            inline(&cell.raw, row.line, &mut visit);
                        }
                    }
                }
                BlockData::Trace { rows, phases, .. } => {
                    let mut text: Vec<_> = rows
                        .iter()
                        .flat_map(|r| {
                            [
                                (r.line, r.text.raw.as_str()),
                                (r.line, r.datum.raw.as_str()),
                            ]
                        })
                        .chain(phases.iter().map(|p| (p.line, p.name.as_str())))
                        .collect();
                    text.sort_by_key(|(line, _)| *line);
                    for (line, raw) in text {
                        inline(raw, line, &mut visit);
                    }
                }
                BlockData::Decision {
                    question,
                    question_line,
                    rows,
                    ..
                } => {
                    inline(&question.raw, *question_line, &mut visit);
                    for row in rows {
                        inline(&row.option.raw, row.line, &mut visit);
                        inline(&row.consequence.raw, row.line, &mut visit);
                        for extra in [&row.gain, &row.cost, &row.next, &row.revert]
                            .into_iter()
                            .flatten()
                        {
                            inline(&extra.raw, row.line, &mut visit);
                        }
                    }
                }
                BlockData::Todo { rows, .. } => {
                    for row in rows {
                        for cell in [&row.what, &row.owner, &row.due] {
                            inline(&cell.raw, row.line, &mut visit);
                        }
                    }
                }
                BlockData::RichTable(rt) => {
                    for row in rt.header_rows.iter().chain(&rt.rows) {
                        for cell in &row.cells {
                            if !cell.covered {
                                inline(&cell.cell.raw, row.line, &mut visit);
                            }
                        }
                    }
                    if let Some(cap) = &rt.caption {
                        inline(&cap.raw, block.line, &mut visit);
                    }
                }
                BlockData::Form { fields } => {
                    for f in fields {
                        inline(&f.label.raw, f.line, &mut visit);
                    }
                }
                BlockData::Image { .. } | BlockData::Figure { .. } => {}
            }
        }
    }
}

fn table_text(table: &Table, states: bool, mut visit: impl FnMut(Segment<'_>)) {
    for cell in &table.headers {
        inline(&cell.raw, table.header_line, &mut visit);
    }
    for row in &table.rows {
        for (head, cell) in table.headers.iter().zip(&row.cells) {
            if !states || blocks::word(head) != "미확인" {
                inline(&cell.raw, row.line, &mut visit);
            }
        }
    }
}
