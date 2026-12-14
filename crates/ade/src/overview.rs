use crate::{model::*, report, wire::Text};
use serde::Serialize;

#[derive(Serialize)]
pub struct Overview {
    pub todo: Option<String>,
    pub sections: Vec<OverviewSection>,
}
#[derive(Serialize)]
pub struct OverviewSection {
    pub section: String,
    pub show: Vec<Projection>,
    pub lead: Option<Text>,
    pub folded: Vec<String>,
    pub rank: usize,
}
#[derive(Serialize)]
pub struct Projection {
    pub block: String,
    #[serde(rename = "as")]
    pub mode: &'static str,
}

fn anomaly(b: &Block) -> bool {
    let marked = |cell: &Cell| cell.marks.iter().any(|m| m.mark == Mark::Anomaly);
    match &b.data {
        BlockData::Trace { rows, path, .. } => {
            // A marked value raises fold priority without designating a bottleneck row.
            rows.iter()
                .any(|r| r.anomaly || marked(&r.text) || marked(&r.datum))
                || path
                    .as_ref()
                    .is_some_and(|p| p.nodes.iter().any(|n| n.anomaly))
        }
        BlockData::Figure { .. } | BlockData::Image { .. } => false,
        BlockData::Prose { markdown } if report::fence(markdown).is_some() => false,
        _ => marked(&report::cell(&b.source)),
    }
}

pub fn projection_mode(b: &Block) -> Option<&'static str> {
    match b.data {
        BlockData::Stats { .. } | BlockData::Decision { .. } | BlockData::Form { .. } => {
            Some("full")
        }
        BlockData::Trace { .. } => Some("bad"),
        BlockData::Compare { .. } => Some("pick"),
        BlockData::States { .. } => Some("band"),
        _ => None,
    }
}

pub fn section_id(i: usize) -> String {
    format!("s{}", i + 1)
}

pub fn build(doc: &Document) -> Overview {
    let sections = doc
        .sections
        .iter()
        .enumerate()
        .filter(|(_, s)| s.level == 2);
    let pair = sections.clone().any(|(_, s)| {
        s.blocks.iter().any(|b| match &b.data {
            BlockData::States { .. } => true,
            BlockData::Stats { rows, .. } => rows.len() <= 3,
            _ => false,
        })
    });
    let todo = pair
        .then(|| {
            sections
                .clone()
                .flat_map(|(_, s)| &s.blocks)
                .find(|b| matches!(b.data, BlockData::Todo { .. }))
        })
        .flatten()
        .map(|b| b.id.clone());
    let mut rank = Vec::new();
    let mut overview = Vec::new();
    for (i, s) in sections {
        let mut show = vec![];
        let mut folded = vec![];
        // Fold priority follows the section's content, including blocks shown only as a lead.
        let priority = if doc.header.status == "needs-decision"
            && s.blocks
                .iter()
                .any(|b| matches!(b.data, BlockData::Decision { .. }))
        {
            0
        } else if s.blocks.iter().any(anomaly) {
            1
        } else {
            2
        };
        for b in &s.blocks {
            let fold = match &b.data {
                BlockData::Stats { .. } | BlockData::Decision { .. } | BlockData::Form { .. } => {
                    None
                }
                BlockData::States { .. }
                | BlockData::Table { .. }
                | BlockData::RichTable(_) => Some("표 접힘".into()),
                BlockData::Trace { rows, .. } => {
                    let n = rows.iter().filter(|r| !r.anomaly).count();
                    (n > 0).then(|| format!("{n}행 접힘"))
                }
                BlockData::Compare {
                    table, picked_row, ..
                } => {
                    let n = table.rows.len().saturating_sub(1);
                    (picked_row.is_some() && n > 0).then(|| format!("다른 안 {n}개 접힘"))
                }
                BlockData::Todo { rows, open } => (todo.as_ref() != Some(&b.id)).then(|| {
                    if *open > 0 {
                        format!("{}건 · 담당·기한 미정 {open} · 접힘", rows.len())
                    } else {
                        format!("{}건 접힘", rows.len())
                    }
                }),
                BlockData::Prose { .. } => Some("글 접힘".into()),
                BlockData::Image { .. } | BlockData::Figure { .. } => Some("그림 접힘".into()),
            };
            if let Some(mode) = projection_mode(b) {
                show.push(Projection {
                    block: b.id.clone(),
                    mode,
                });
            }
            if let Some(fold) = fold.filter(|f| !folded.contains(f)) {
                folded.push(fold);
            }
        }
        let lead = report::section_lead(s).map(|mut s| {
            if let Some((end, _)) = s.char_indices().nth(140) {
                s.truncate(end);
                s.pop();
                s.push('…');
            }
            Text::parse(&s)
        });
        rank.push((priority, overview.len()));
        overview.push(OverviewSection {
            section: section_id(i),
            show,
            lead,
            folded,
            rank: 0,
        });
    }
    // The mod owns actual pane geometry. Rank is the CLI's fold order, not a pixel estimate.
    rank.sort_unstable();
    for (i, (_, section)) in rank.into_iter().enumerate() {
        overview[section].rank = i + 1;
    }
    Overview {
        todo,
        sections: overview,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rank_includes_marked_prose_and_tables_without_projecting_them() {
        let doc = |status| {
            let source = format!(
                "# Test overview fold order\n> The priority follows the content.\nstatus: {status}\nask: none\nrisk: none\ngaps: none\n\n## Neutral stats come first\n::stats\nJobs | 12\n::\n\n## Prose shows a spike\nA latency of !800ms was observed with ``p. field -> x``. More follows.\n\n## A plain table disagrees\n| Jobs | Latency |\n|---|---|\n| B | !90ms |\n\n## A code block quotes syntax\n```rs\n!quoted -> unchanged\n```\n\n## An option needs approval\n::decision\nApprove it?\n- Yes | Continue\n- No | Stop\n::\n"
            );
            let (doc, diagnostics) = report::parse(&source);
            assert!(!diagnostics.iter().any(|d| d.level == report::Level::Error));
            doc
        };
        for (status, ranks) in [
            ("partial", [3, 1, 2, 4, 5]),
            ("needs-decision", [4, 2, 3, 5, 1]),
        ] {
            let overview = build(&doc(status));
            assert_eq!(
                overview.sections.iter().map(|s| s.rank).collect::<Vec<_>>(),
                ranks
            );
            let lead = serde_json::to_value(&overview.sections[1].lead).unwrap();
            assert_eq!(
                lead["t"],
                "A latency of 800ms was observed with ``p. field -> x``."
            );
            for s in &overview.sections[1..4] {
                assert!(s.show.is_empty());
            }
        }
    }
}
