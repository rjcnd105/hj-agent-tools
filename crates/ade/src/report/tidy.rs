//! Deterministic Markdown normalizer (`ade tidy`), inspired by `pmd-compile/src/tidy.rs`.
//!
//! Safely cleans common Markdown authoring glitches without altering Markdown semantics:
//! - CRLF -> LF, trims stray trailing spaces while preserving 2-space hard breaks
//! - Preserves fenced code blocks, indented code blocks, `::figure`, and `::asset` verbatim
//! - Collapses 3+ consecutive blank lines into 1
//! - Normalizes `* ` / `+ ` bullets to `- ` (skipping thematic breaks like `* * *`)
//! - Collapses extra spaces after `#` headings (`##  제목` -> `## 제목`)
//! - Pads/aligns Markdown pipe table rows & separator columns (capped to prevent amplification)

use super::{directive, fence, re};

const MAX_TIDY_TABLE_COLS: usize = 64;
const MAX_TIDY_TABLE_CELLS: usize = 4096;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TidyNote {
    pub line: usize,
    pub kind: &'static str,
    pub message: String,
}

pub fn tidy(source: &str) -> (String, Vec<TidyNote>) {
    let normalized = source.replace("\r\n", "\n").replace('\r', "\n");
    let raw_lines: Vec<&str> = normalized.split('\n').collect();
    let mut out: Vec<String> = Vec::with_capacity(raw_lines.len());
    let mut notes: Vec<TidyNote> = Vec::new();

    let mut in_fence: Option<(char, usize)> = None;
    let mut in_raw_directive = false;
    let mut in_directive = false;
    let mut blank_run = 0usize;
    let mut last_nonblank_indented = false;
    // Precompute in O(N) whether the next non-blank line after index `i` is indented code.
    let mut next_nonblank_indented = vec![false; raw_lines.len()];
    let mut seen_next_indented = false;
    for idx in (0..raw_lines.len()).rev() {
        next_nonblank_indented[idx] = seen_next_indented;
        let l = raw_lines[idx];
        if !l.trim().is_empty() {
            seen_next_indented = l.starts_with("    ") || l.starts_with('\t');
        }
    }
    let mut i = 0;

    while i < raw_lines.len() {
        let line_no = i + 1;
        let line = raw_lines[i];

        // Preserve fenced code blocks verbatim.
        if let Some((fch, flen)) = in_fence {
            out.push(line.to_owned());
            if fence(line)
                .is_some_and(|(c, n, rest)| c == fch && n >= flen && rest.trim().is_empty())
            {
                in_fence = None;
            }
            blank_run = 0;
            i += 1;
            continue;
        }
        if !in_raw_directive && let Some((fch, flen, _)) = fence(line) {
            in_fence = Some((fch, flen));
            out.push(line.trim_end().to_owned());
            blank_run = 0;
            i += 1;
            continue;
        }

        // Preserve `::figure` / `::asset` verbatim bodies.
        if in_raw_directive {
            if line.trim() == "::" {
                in_raw_directive = false;
                in_directive = false;
                out.push("::".into());
            } else {
                out.push(line.to_owned());
            }
            blank_run = 0;
            i += 1;
            continue;
        }
        if !in_directive && let Some((kind, _)) = directive(line) {
            in_directive = true;
            in_raw_directive = matches!(kind, "figure" | "asset");
            out.push(line.trim_end().to_owned());
            blank_run = 0;
            i += 1;
            continue;
        }
        if in_directive && line.trim() == "::" {
            in_directive = false;
            out.push("::".into());
            blank_run = 0;
            i += 1;
            continue;
        }

        // Collapse multiple blank lines (keep at most one), EXCEPT inside indented code blocks.
        if line.trim().is_empty() {
            if !in_directive && last_nonblank_indented && next_nonblank_indented[i] {
                out.push(line.to_owned());
                i += 1;
                continue;
            }
            blank_run += 1;
            if blank_run == 1 {
                out.push(String::new());
            } else if blank_run == 2 {
                notes.push(TidyNote {
                    line: line_no,
                    kind: "blank-lines",
                    message: "collapsed consecutive blank lines".into(),
                });
            }
            i += 1;
            continue;
        }
        blank_run = 0;
        last_nonblank_indented = !in_directive && (line.starts_with("    ") || line.starts_with('\t'));

        // Leave 4-space / tab indented code blocks untouched outside directives.
        if !in_directive && (line.starts_with("    ") || line.starts_with('\t')) {
            out.push(line.to_owned());
            i += 1;
            continue;
        }

        // Normalize Markdown pipe tables as a contiguous block.
        if line.trim_start().starts_with('|')
            && i + 1 < raw_lines.len()
            && is_pipe_sep_candidate(raw_lines[i + 1])
        {
            let start = i;
            let mut end = i + 2;
            while end < raw_lines.len() && raw_lines[end].trim_start().starts_with('|') {
                end += 1;
            }
            let fixed = tidy_table(&raw_lines[start..end], start + 1, &mut notes);
            out.extend(fixed);
            i = end;
            continue;
        }

        // Trim stray trailing spaces while preserving intentional 2-space Markdown hard breaks.
        let mut cleaned = if line.ends_with("  ") {
            let trimmed = line.trim_end();
            let preserved = format!("{trimmed}  ");
            if preserved.len() != line.len() {
                notes.push(TidyNote {
                    line: line_no,
                    kind: "trailing-space",
                    message: "normalized trailing hard-break spaces to two spaces".into(),
                });
            }
            preserved
        } else {
            let trimmed = line.trim_end().to_owned();
            if trimmed.len() != line.len() {
                notes.push(TidyNote {
                    line: line_no,
                    kind: "trailing-space",
                    message: "trimmed trailing whitespace".into(),
                });
            }
            trimmed
        };

        if !in_directive {
            // Normalize heading spacing: `##  Foo` -> `## Foo`.
            if let Some(m) = re!(r"^(#{1,6})\s{2,}(.+)$").captures(&cleaned) {
                cleaned = format!("{} {}", &m[1], m[2].trim());
                notes.push(TidyNote {
                    line: line_no,
                    kind: "heading-space",
                    message: "normalized spacing after heading marker".into(),
                });
            }
            // Normalize `* ` / `+ ` bullets to `- `, skipping thematic breaks (`* * *`).
            if !is_thematic_break(&cleaned)
                && let Some(m) = re!(r"^(\s{0,3})[*+] (.+)$").captures(&cleaned)
            {
                cleaned = format!("{}- {}", &m[1], &m[2]);
                notes.push(TidyNote {
                    line: line_no,
                    kind: "list-marker",
                    message: "normalized list marker to `- `".into(),
                });
            }
        }

        out.push(cleaned);
        i += 1;
    }

    while out.len() > 1 && out.last().is_some_and(String::is_empty) {
        out.pop();
    }
    let mut result = out.join("\n");
    if !result.is_empty() && !result.ends_with('\n') {
        result.push('\n');
    }
    (result, notes)
}

fn is_thematic_break(line: &str) -> bool {
    let t = line.trim();
    if t.len() < 3 {
        return false;
    }
    let Some(first) = t.chars().next().filter(|&c| matches!(c, '*' | '-' | '_')) else {
        return false;
    };
    let count = t.chars().filter(|&c| c == first).count();
    count >= 3 && t.chars().all(|c| c == first || c.is_ascii_whitespace())
}

fn is_pipe_sep_candidate(line: &str) -> bool {
    let t = line.trim();
    t.starts_with('|')
        && t.contains('-')
        && t.chars()
            .all(|c| matches!(c, '|' | '-' | ':' | ' ' | '\t'))
}

fn split_cells_and_tail(line: &str) -> (Vec<String>, String) {
    let trimmed = line.trim();
    let (body, tail) = if trimmed.ends_with('}')
        && let Some(last_pipe) = trimmed.rfind('|')
    {
        let t = trimmed[last_pipe + 1..].trim();
        if t.starts_with('{') {
            (&trimmed[..=last_pipe], format!(" {t}"))
        } else {
            (trimmed, String::new())
        }
    } else {
        (trimmed, String::new())
    };
    let inner = body
        .strip_prefix('|')
        .unwrap_or(body)
        .strip_suffix('|')
        .unwrap_or(body.strip_prefix('|').unwrap_or(body));
    let mut cells = Vec::new();
    let mut cur = String::new();
    let mut esc = false;
    for ch in inner.chars() {
        if esc {
            if ch == '|' {
                cur.push_str(r"\|");
            } else {
                cur.push('\\');
                cur.push(ch);
            }
            esc = false;
        } else if ch == '\\' {
            esc = true;
        } else if ch == '|' {
            cells.push(cur.trim().to_owned());
            cur.clear();
        } else {
            cur.push(ch);
        }
    }
    if esc {
        cur.push('\\');
    }
    cells.push(cur.trim().to_owned());
    (cells, tail)
}

fn tidy_table(rows: &[&str], first_line: usize, notes: &mut Vec<TidyNote>) -> Vec<String> {
    let (head_cells, _) = split_cells_and_tail(rows[0]);
    let cols = head_cells.len();
    if cols == 0 || cols > MAX_TIDY_TABLE_COLS || cols.saturating_mul(rows.len()) > MAX_TIDY_TABLE_CELLS {
        return rows.iter().map(|s| s.trim_end().to_owned()).collect();
    }
    let mut result = Vec::with_capacity(rows.len());
    result.push(rows[0].trim_end().to_owned());

    let (mut sep_cells, _) = split_cells_and_tail(rows[1]);
    if sep_cells.len() != cols {
        sep_cells.resize(cols, "---".into());
        notes.push(TidyNote {
            line: first_line + 1,
            kind: "table-columns",
            message: format!("adjusted separator row to {cols} columns"),
        });
        result.push(format!("| {} |", sep_cells.join(" | ")));
    } else {
        result.push(rows[1].trim_end().to_owned());
    }

    for (idx, row) in rows[2..].iter().enumerate() {
        let (mut cells, tail) = split_cells_and_tail(row);
        if cells.len() < cols {
            notes.push(TidyNote {
                line: first_line + 2 + idx,
                kind: "table-columns",
                message: format!("padded row from {} to {cols} columns", cells.len()),
            });
            cells.resize(cols, String::new());
            result.push(format!("| {} |{tail}", cells.join(" | ")));
        } else {
            result.push(row.trim_end().to_owned());
        }
    }
    result
}
