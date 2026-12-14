//! Structured `::table` directive parser: typed columns, `<`/`^` cell spans,
//! exact rational formula verification, and safe `ade recalc` fix collection.

use super::{
    Gate, Level, Line,
    blocks::cell,
    formula::{CellFix, CellInput, EvalSource, EvalStop, Formula, Names, Rational, replace_pipe_cell},
    re,
};
use crate::model::{
    BlockData, Cell, RichTable, RichTableCell, RichTableColumn, RichTableRow, TableAlign,
};
use std::collections::{BTreeMap, HashMap};

enum FormulaSlot {
    Absent,
    Invalid,
    Valid(Formula),
}

pub(super) fn parse_rich_table(
    attrs: &BTreeMap<String, String>,
    body: &[Line<'_>],
    block_line: usize,
    gate: &mut Gate,
) -> (RichTable, Vec<CellFix>) {
    let header_columns = attrs
        .get("header-columns")
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(0);

    let mut col_specs: Vec<RichTableColumn> = Vec::new();
    let mut table_lines: Vec<Line<'_>> = Vec::new();
    let mut caption_lines: Vec<&str> = Vec::new();
    let mut seen_table = false;
    let err_start = gate.0.len();

    for &l in body {
        let trimmed = l.text.trim();
        if trimmed.is_empty() {
            continue;
        }
        if !seen_table && let Some(rest) = trimmed.strip_prefix("@col") {
            col_specs.push(parse_col_spec(rest, l.n, gate));
        } else if trimmed.starts_with('|') {
            seen_table = true;
            table_lines.push(l);
        } else if seen_table {
            caption_lines.push(trimmed);
        } else {
            gate.error(
                l.n,
                "bad-table",
                "::table allows @col lines before a pipe table and an optional caption after it",
                "@col name=qty type=number",
            );
        }
    }

    let Some(delim_idx) = table_lines.iter().position(|l| is_delimiter_row(l.text)) else {
        gate.error(
            block_line,
            "bad-table",
            "::table requires a Markdown pipe table with a header and delimiter row",
            "| 항목 | 값 |\n|:---|---:|\n| A | 10 |",
        );
        return (RichTable::default(), Vec::new());
    };
    if delim_idx == 0 {
        gate.error(
            table_lines[0].n,
            "bad-table",
            "::table needs at least one header row above the delimiter row",
            "| 항목 | 값 |\n|:---|---:|",
        );
        return (RichTable::default(), Vec::new());
    }

    let delim_cells = split_pipe_row(table_lines[delim_idx].text).0;
    let col_count = delim_cells.len();
    let aligns: Vec<TableAlign> = delim_cells.iter().map(|s| parse_align(s)).collect();

    if !col_specs.is_empty() && col_specs.len() != col_count {
        gate.error(
            block_line,
            "bad-column",
            format!(
                "::table has {} @col declarations but table has {col_count} columns",
                col_specs.len()
            ),
            "match the number of @col lines to the table columns",
        );
    }
    let mut columns: Vec<RichTableColumn> = (0..col_count)
        .map(|i| {
            let mut col = col_specs.get(i).cloned().unwrap_or_default();
            if col.kind.is_empty() {
                col.kind = "text".into();
            }
            col.align = if col.kind == "number" && aligns[i] == TableAlign::Left {
                TableAlign::Right
            } else {
                aligns[i]
            };
            col
        })
        .collect();

    let mut col_names: HashMap<String, usize> = HashMap::new();
    for (i, c) in columns.iter().enumerate() {
        if let Some(name) = &c.name
            && col_names.insert(name.clone(), i).is_some()
        {
            gate.error(
                block_line,
                "bad-column",
                format!("duplicate column name `{name}`"),
                "give each @col a unique name",
            );
        }
    }
    if header_columns > col_count {
        gate.error(
            block_line,
            "bad-table",
            format!("header-columns={header_columns} exceeds column count {col_count}"),
            "set header-columns to at most the number of columns",
        );
    }

    let mut header_rows = parse_rows(&table_lines[..delim_idx], col_count, true, gate);
    let mut body_rows = parse_rows(&table_lines[delim_idx + 1..], col_count, false, gate);

    compute_spans(&mut header_rows, true, gate);
    compute_spans(&mut body_rows, false, gate);

    // Collect row names and detect collisions with column names.
    let mut row_names: HashMap<String, usize> = HashMap::new();
    for (r_idx, row) in body_rows.iter().enumerate() {
        if let Some(name) = &row.name {
            if col_names.contains_key(name) {
                gate.error(
                    row.line,
                    "bad-table",
                    format!("row name `{name}` collides with a column name"),
                    "use a distinct row name",
                );
            } else if row_names.insert(name.clone(), r_idx).is_some() {
                gate.error(
                    row.line,
                    "bad-table",
                    format!("duplicate row name `{name}`"),
                    "give each named row a unique name",
                );
            }
        }
    }

    // Validate typed cell formats (number / date) and parse numeric values for formula checks.
    let mut parsed_nums: Vec<Vec<CellInput>> =
        vec![vec![CellInput::Empty; col_count]; body_rows.len()];
    let mut implicit_numeric_col = vec![false; col_count];
    for c_idx in 0..col_count {
        let mut saw_num = false;
        let mut saw_non_num = false;
        let mut max_dec = 0u32;
        for (r_idx, row) in body_rows.iter().enumerate() {
            let rc = &row.cells[c_idx];
            if rc.covered {
                continue;
            }
            let raw = rc.cell.raw.trim();
            let col = &columns[c_idx];
            if col.kind == "number" {
                if raw.is_empty() {
                    parsed_nums[r_idx][c_idx] = CellInput::Empty;
                } else if let Some(val) = parse_strict_number(raw, col.decimals) {
                    parsed_nums[r_idx][c_idx] = CellInput::Number(val);
                } else {
                    parsed_nums[r_idx][c_idx] = CellInput::Unreadable;
                    gate.error(
                        row.line,
                        "bad-cell",
                        format!(
                            "cell `{raw}` is not a valid number with {} decimals",
                            col.decimals
                        ),
                        format!("write a plain number with {} decimal place(s)", col.decimals),
                    );
                }
            } else if col.kind == "date" {
                if !raw.is_empty() {
                    parsed_nums[r_idx][c_idx] = CellInput::Unreadable;
                    if !is_iso_date(raw) {
                        gate.error(
                            row.line,
                            "bad-cell",
                            format!("cell `{raw}` is not an ISO date (YYYY-MM-DD)"),
                            "use YYYY-MM-DD format",
                        );
                    }
                }
            } else if !raw.is_empty() {
                if !col_specs.is_empty() {
                    // Explicit text columns are never numeric inputs.
                    parsed_nums[r_idx][c_idx] = CellInput::Unreadable;
                } else if let Some(val) = Rational::parse_decimal(raw) {
                    parsed_nums[r_idx][c_idx] = CellInput::Number(val);
                    saw_num = true;
                    if let Some((_, frac)) = raw.split_once('.') {
                        max_dec = max_dec.max(frac.len() as u32);
                    }
                } else {
                    parsed_nums[r_idx][c_idx] = CellInput::Unreadable;
                    saw_non_num = true;
                }
            }
        }
        // Only treat an untyped column as implicitly numeric if it has at least one numeric cell,
        // zero non-numeric cells, and no explicit `@col` declared it as text/date.
        if col_specs.is_empty() && saw_num && !saw_non_num {
            implicit_numeric_col[c_idx] = true;
            columns[c_idx].decimals = max_dec.min(9);
        }
    }

    // Compile column & row formulas using explicit 3-state slots so invalid row formulas
    // never silently fall back to column formulas.
    let col_formulas: Vec<FormulaSlot> = columns
        .iter()
        .map(|col| {
            let Some(expr) = col.formula.as_deref() else {
                return FormulaSlot::Absent;
            };
            if col.kind != "number" {
                gate.error(
                    block_line,
                    "bad-formula",
                    format!("column formula `{expr}` requires type=number"),
                    "add type=number to the @col line",
                );
                return FormulaSlot::Invalid;
            }
            let names = Names {
                columns: &col_names,
                rows: &row_names,
                of_row: false,
            };
            match Formula::parse(expr, &names) {
                Ok(f) => FormulaSlot::Valid(f),
                Err(err) => {
                    gate.error(
                        block_line,
                        "bad-formula",
                        format!("invalid column formula `{expr}`: {err}"),
                        "check column names and formula syntax",
                    );
                    FormulaSlot::Invalid
                }
            }
        })
        .collect();

    let row_formulas: Vec<FormulaSlot> = body_rows
        .iter()
        .map(|row| {
            let Some(expr) = row.formula.as_deref() else {
                return FormulaSlot::Absent;
            };
            let names = Names {
                columns: &col_names,
                rows: &row_names,
                of_row: true,
            };
            match Formula::parse(expr, &names) {
                Ok(f) => FormulaSlot::Valid(f),
                Err(err) => {
                    gate.error(
                        row.line,
                        "bad-formula",
                        format!("invalid row formula `{expr}`: {err}"),
                        "check row/column names and formula syntax",
                    );
                    FormulaSlot::Invalid
                }
            }
        })
        .collect();

    let has_row_formula: Vec<bool> = body_rows.iter().map(|r| r.formula.is_some()).collect();

    // Build formula cell dependency graph, reject non-numeric column references and cycles.
    let mut cell_deps: HashMap<(usize, usize), Vec<(usize, usize)>> = HashMap::new();
    let mut cell_exprs: HashMap<(usize, usize), (&Formula, String)> = HashMap::new();
    for (r_idx, row) in body_rows.iter().enumerate() {
        for c_idx in 0..col_count {
            if row.cells[c_idx].covered {
                continue;
            }
            let is_numeric_col = columns[c_idx].kind == "number" || implicit_numeric_col[c_idx];
            let pair = match &row_formulas[r_idx] {
                FormulaSlot::Valid(f) if is_numeric_col => Some((f, row.formula.clone().unwrap())),
                FormulaSlot::Valid(_) | FormulaSlot::Invalid => None,
                FormulaSlot::Absent => match &col_formulas[c_idx] {
                    FormulaSlot::Valid(f) => Some((f, columns[c_idx].formula.clone().unwrap())),
                    FormulaSlot::Invalid | FormulaSlot::Absent => None,
                },
            };
            if let Some((f, expr)) = pair {
                let deps = f.dependencies(r_idx, c_idx, &has_row_formula);
                let mut bad_ref = false;
                for &(_dr, dc) in &deps {
                    if dc < col_count
                        && columns[dc].kind != "number"
                        && !implicit_numeric_col[dc]
                    {
                        gate.error(
                            row.line,
                            "bad-formula",
                            format!("formula `{expr}` references non-numeric column {}", dc + 1),
                            "reference only numeric columns in formulas",
                        );
                        bad_ref = true;
                        break;
                    }
                }
                if !bad_ref {
                    cell_deps.insert((r_idx, c_idx), deps);
                    cell_exprs.insert((r_idx, c_idx), (f, expr));
                }
            }
        }
    }

    // Detect any self-loop (`x=x`, `x=x/2`) or mutual cycle via 3-color DFS.
    let mut color: HashMap<(usize, usize), u8> = HashMap::new();
    let mut cyclic_cells: std::collections::HashSet<(usize, usize)> = std::collections::HashSet::new();
    fn dfs_cycle(
        node: (usize, usize),
        deps: &HashMap<(usize, usize), Vec<(usize, usize)>>,
        color: &mut HashMap<(usize, usize), u8>,
        cyclic: &mut std::collections::HashSet<(usize, usize)>,
    ) -> bool {
        match color.get(&node).copied().unwrap_or(0) {
            1 => {
                cyclic.insert(node);
                return true;
            }
            2 => return cyclic.contains(&node),
            _ => {}
        }
        color.insert(node, 1);
        let mut found = false;
        if let Some(nexts) = deps.get(&node) {
            for &nxt in nexts {
                if deps.contains_key(&nxt) && dfs_cycle(nxt, deps, color, cyclic) {
                    found = true;
                }
            }
        }
        color.insert(node, 2);
        if found {
            cyclic.insert(node);
        }
        found
    }
    let mut sorted_nodes: Vec<(usize, usize)> = cell_deps.keys().copied().collect();
    sorted_nodes.sort_unstable();
    for node in sorted_nodes {
        if dfs_cycle(node, &cell_deps, &mut color, &mut cyclic_cells) {
            let line = body_rows[node.0].line;
            let expr = cell_exprs[&node].1.as_str();
            gate.error(
                line,
                "bad-formula",
                format!("circular reference in formula `{expr}`"),
                "break the cyclic dependency between formula cells",
            );
        }
    }

    let has_structural_errors = gate.0[err_start..]
        .iter()
        .any(|d| d.level == Level::Error);

    let mut fixes = Vec::new();
    let mut wrong_cells: std::collections::HashSet<(usize, usize)> = std::collections::HashSet::new();

    for (r_idx, row) in body_rows.iter_mut().enumerate() {
        for c_idx in 0..col_count {
            let key = (r_idx, c_idx);
            if cyclic_cells.contains(&key) {
                continue;
            }
            let Some((formula, expr_str)) = cell_exprs.get(&key) else {
                continue;
            };
            let expr_str = expr_str.as_str();

            let env = TableEvalSource {
                grid: &parsed_nums,
                has_row_formula: &has_row_formula,
                row: r_idx,
                col: c_idx,
            };
            let decimals = columns[c_idx].decimals;
            let raw = row.cells[c_idx].cell.raw.trim().to_owned();
            match formula.eval(&env) {
                Ok(val) => match val.format_decimal(decimals) {
                    Ok(expected) => {
                        let matches = raw == expected
                            || (columns[c_idx].kind != "number"
                                && Rational::parse_decimal(&raw)
                                    .and_then(|r| r.format_decimal(decimals).ok())
                                    .as_deref()
                                    == Some(expected.as_str()));
                        if matches {
                            row.cells[c_idx].formula = Some(expr_str.to_owned());
                        } else {
                            wrong_cells.insert(key);
                            gate.error(
                                row.line,
                                "wrong-value",
                                format!(
                                    "cell holds `{raw}`, but formula `{expr_str}` gives `{expected}`"
                                ),
                                format!("replace `{raw}` with `{expected}` (or run `ade recalc`)"),
                            );
                            if !has_structural_errors {
                                fixes.push(CellFix {
                                    line: row.line,
                                    column: c_idx,
                                    expected,
                                });
                            }
                        }
                    }
                    Err(_) => gate.error(
                        row.line,
                        "bad-formula",
                        format!("formula `{expr_str}` overflows 18 digits"),
                        "reduce scale or decimals",
                    ),
                },
                Err(EvalStop::Empty) => {
                    if !raw.is_empty() {
                        wrong_cells.insert(key);
                        gate.error(
                            row.line,
                            "wrong-value",
                            format!("cell holds `{raw}`, but formula `{expr_str}` has no value"),
                            "clear the cell or fill the missing inputs",
                        );
                        if !has_structural_errors {
                            fixes.push(CellFix {
                                line: row.line,
                                column: c_idx,
                                expected: String::new(),
                            });
                        }
                    }
                }
                Err(EvalStop::Unreadable) => {
                    gate.error(
                        row.line,
                        "bad-cell",
                        format!("formula `{expr_str}` references an unreadable input cell"),
                        "fix the invalid number in the referenced input cell first",
                    );
                }
                Err(EvalStop::DivZero) => {
                    // If an upstream formula dependency currently holds a stale wrong value (e.g. `0`),
                    // report `wrong-value` so `ade recalc` can fix upstream cells first instead of aborting.
                    let depends_on_wrong = cell_deps
                        .get(&key)
                        .is_some_and(|ds| ds.iter().any(|d| wrong_cells.contains(d)));
                    gate.error(
                        row.line,
                        if depends_on_wrong { "wrong-value" } else { "bad-formula" },
                        format!("formula `{expr_str}` divides by zero"),
                        "check the divisor in the formula or referenced cell",
                    );
                }
                Err(EvalStop::Overflow) => gate.error(
                    row.line,
                    "bad-formula",
                    format!("formula `{expr_str}` overflows numeric bounds"),
                    "simplify the formula or values",
                ),
            }
        }
    }

    let caption = (!caption_lines.is_empty()).then(|| cell(&caption_lines.join(" ")));
    (
        RichTable {
            header_columns: header_columns.min(col_count),
            columns,
            header_rows,
            rows: body_rows,
            caption,
        },
        fixes,
    )
}

/// Iteratively recalculate every genuine `::table` block (identified by the real
/// document parser, never inside code fences, `::figure`, or `::asset`) until
/// convergence. Returns `Err` if structural/formula errors exist or if formulas
/// fail to converge (e.g. circular reference).
pub fn recalculate_source(source: &str) -> Result<(String, usize), String> {
    let mut text = source.to_string();
    let mut total_updates = 0;
    const MAX_ROUNDS: usize = 64;

    for round in 0..=MAX_ROUNDS {
        let (fixes, blocking_errors) = collect_verified_fixes(&text);
        if let Some(err) = blocking_errors {
            return Err(err);
        }
        if fixes.is_empty() {
            return Ok((text, total_updates));
        }
        if round == MAX_ROUNDS {
            return Err(
                "formula recalculation did not converge (possible circular reference)".into(),
            );
        }
        let mut lines: Vec<String> = text.split('\n').map(str::to_string).collect();
        let mut changed = false;
        for fix in &fixes {
            let Some(line) = lines.get_mut(fix.line - 1) else {
                continue;
            };
            let Some(written) = replace_pipe_cell(line, fix.column, &fix.expected) else {
                return Err(format!(
                    "line {}: could not update column {} in pipe row",
                    fix.line,
                    fix.column + 1
                ));
            };
            if written != *line {
                *line = written;
                changed = true;
                total_updates += 1;
            }
        }
        if !changed {
            return Err(
                "formula recalculation stalled without resolving all wrong-value diagnostics"
                    .into(),
            );
        }
        text = lines.join("\n");
    }
    Err("formula recalculation exceeded round limit".into())
}

fn collect_verified_fixes(source: &str) -> (Vec<CellFix>, Option<String>) {
    let (doc, _) = super::parse(source);
    let ls = super::lines(source);
    let mut fixes = Vec::new();

    for block in doc.blocks() {
        if !matches!(block.data, BlockData::RichTable(_)) {
            continue;
        }
        let start_idx = block.line.saturating_sub(1);
        let line_count = block.source.split('\n').count();
        let end_idx = (start_idx + line_count).min(ls.len());
        if start_idx + 2 > end_idx {
            continue;
        }
        let Some(("table", tail)) = super::directive(ls[start_idx].text) else {
            continue;
        };
        let mut gate = Gate::default();
        let a = super::attrs(
            tail,
            &["title", "header-columns"],
            ls[start_idx].n,
            &mut gate,
        );
        let (_, block_fixes) =
            parse_rich_table(&a, &ls[start_idx + 1..end_idx - 1], ls[start_idx].n, &mut gate);
        if let Some(err) = gate
            .0
            .iter()
            .find(|d| d.level == Level::Error && d.code != "wrong-value")
        {
            return (Vec::new(), Some(format!("line {}: {}: {}", err.line, err.code, err.message)));
        }
        fixes.extend(block_fixes);
    }
    (fixes, None)
}

struct TableEvalSource<'a> {
    grid: &'a [Vec<CellInput>],
    has_row_formula: &'a [bool],
    row: usize,
    col: usize,
}

impl<'a> EvalSource for TableEvalSource<'a> {
    fn column(&self, col: usize) -> CellInput {
        self.grid
            .get(self.row)
            .and_then(|r| r.get(col))
            .copied()
            .unwrap_or(CellInput::Empty)
    }
    fn row(&self, row: usize) -> CellInput {
        self.grid
            .get(row)
            .and_then(|r| r.get(self.col))
            .copied()
            .unwrap_or(CellInput::Empty)
    }
    fn cell(&self, col: usize, row: usize) -> CellInput {
        self.grid
            .get(row)
            .and_then(|r| r.get(col))
            .copied()
            .unwrap_or(CellInput::Empty)
    }
    fn above(&self) -> Vec<CellInput> {
        let mut start = 0;
        for i in (0..self.row).rev() {
            if self.has_row_formula[i] {
                start = i + 1;
                break;
            }
        }
        (start..self.row)
            .map(|r| self.grid[r][self.col])
            .collect()
    }
}

fn parse_col_spec(mut input: &str, line: usize, gate: &mut Gate) -> RichTableColumn {
    let mut col = RichTableColumn {
        kind: "text".into(),
        ..Default::default()
    };
    while !input.trim().is_empty() {
        let Some(m) = re!(r#"^\s*([a-z][a-z0-9_-]*)=(?:"([^"]*)"|([^\s"]+))"#).captures(input)
        else {
            gate.error(
                line,
                "bad-column",
                "malformed @col attribute",
                "@col name=qty type=number decimals=2",
            );
            break;
        };
        let k = &m[1];
        let v = m.get(2).or_else(|| m.get(3)).unwrap().as_str();
        match k {
            "name" => {
                if !re!(r"^[a-z][a-z0-9_]*$").is_match(v) {
                    gate.error(
                        line,
                        "bad-column",
                        format!("invalid column name `{v}`"),
                        "use lowercase letters, digits, and underscores starting with a letter",
                    );
                } else {
                    col.name = Some(v.into());
                }
            }
            "type" => {
                if matches!(v, "text" | "number" | "date") {
                    col.kind = v.into();
                } else {
                    gate.error(
                        line,
                        "bad-column",
                        format!("unknown column type `{v}`"),
                        "use type=text, type=number, or type=date",
                    );
                }
            }
            "decimals" => match v.parse::<u32>() {
                Ok(n) if n <= 9 => col.decimals = n,
                _ => gate.error(
                    line,
                    "bad-column",
                    format!("invalid decimals `{v}`"),
                    "use an integer from 0 to 9",
                ),
            },
            "unit" => col.unit = Some(v.into()),
            "is" => col.formula = Some(v.into()),
            _ => gate.error(
                line,
                "bad-column",
                format!("unknown @col attribute `{k}`"),
                "allowed keys: name, type, decimals, unit, is",
            ),
        }
        input = &input[m.get(0).unwrap().end()..];
    }
    col
}

fn parse_rows(
    lines: &[Line<'_>],
    col_count: usize,
    is_header: bool,
    gate: &mut Gate,
) -> Vec<RichTableRow> {
    let mut out = Vec::new();
    for &l in lines {
        let (raw_cells, row_attr) = split_pipe_row(l.text);
        if raw_cells.len() != col_count {
            gate.error(
                l.n,
                "bad-table",
                format!(
                    "::table row has {} cells, expected {col_count}",
                    raw_cells.len()
                ),
                "give every row the same number of pipe-separated cells",
            );
            continue;
        }
        let mut name = None;
        let mut formula = None;
        let mut sum_style = false;
        if let Some(attr_str) = row_attr {
            if is_header {
                gate.error(
                    l.n,
                    "bad-table",
                    "header rows cannot carry row attributes",
                    "move {name=... is=\"...\"} to a data row",
                );
            } else {
                parse_row_attrs(&attr_str, l.n, &mut name, &mut formula, &mut sum_style, gate);
            }
        }
        let cells = raw_cells
            .into_iter()
            .map(|raw| {
                let (join_left, join_up, text_raw) = match raw.as_str() {
                    "<" => (true, false, String::new()),
                    "^" => (false, true, String::new()),
                    r"\<" => (false, false, "<".into()),
                    r"\^" => (false, false, "^".into()),
                    _ => (false, false, raw),
                };
                RichTableCell {
                    cell: if join_left || join_up {
                        Cell::default()
                    } else {
                        cell(&text_raw)
                    },
                    colspan: 1,
                    rowspan: 1,
                    covered: join_left || join_up,
                    join_left,
                    join_up,
                    formula: None,
                }
            })
            .collect();
        out.push(RichTableRow {
            cells,
            name,
            formula,
            sum_style,
            line: l.n,
        });
    }
    out
}

fn parse_row_attrs(
    mut input: &str,
    line: usize,
    name: &mut Option<String>,
    formula: &mut Option<String>,
    sum_style: &mut bool,
    gate: &mut Gate,
) {
    while !input.trim().is_empty() {
        input = input.trim_start();
        if let Some(rest) = input.strip_prefix(".sum")
            && (rest.is_empty() || rest.starts_with(char::is_whitespace))
        {
            *sum_style = true;
            input = rest;
            continue;
        }
        if let Some(m) = re!(r#"^([a-z][a-z0-9_-]*)=(?:"([^"]*)"|([^\s"}]+))"#).captures(input) {
            let k = &m[1];
            let v = m.get(2).or_else(|| m.get(3)).unwrap().as_str();
            match k {
                "name" => {
                    if re!(r"^[a-z][a-z0-9_]*$").is_match(v) {
                        *name = Some(v.into());
                    } else {
                        gate.error(
                            line,
                            "bad-table",
                            format!("invalid row name `{v}`"),
                            "use lowercase letters, digits, and underscores",
                        );
                    }
                }
                "is" => {
                    *formula = Some(v.into());
                    *sum_style = true;
                }
                _ => gate.error(
                    line,
                    "bad-table",
                    format!("unknown row attribute `{k}`"),
                    "allowed row attributes: name=..., is=\"...\", .sum",
                ),
            }
            input = &input[m.get(0).unwrap().end()..];
            continue;
        }
        gate.error(
            line,
            "bad-table",
            "malformed row attribute block",
            "{name=subtotal .sum is=\"sum(above)\"}",
        );
        break;
    }
}

/// Validate rectangular cell spans in `O(R * C)` by tracking min/max bounding box
/// and exact cell count per origin (plus rejecting holes or overlaps).
fn compute_spans(rows: &mut [RichTableRow], is_header: bool, gate: &mut Gate) {
    let r_len = rows.len();
    if r_len == 0 {
        return;
    }
    let c_len = rows[0].cells.len();
    let mut owner: Vec<Vec<Option<(usize, usize)>>> = vec![vec![None; c_len]; r_len];
    // origin -> (min_r, min_c, max_r, max_c, count)
    let mut stats: HashMap<(usize, usize), (usize, usize, usize, usize, usize)> = HashMap::new();

    for r in 0..r_len {
        for c in 0..c_len {
            let cell = &rows[r].cells[c];
            let origin = if cell.join_left {
                if c == 0 {
                    gate.error(
                        rows[r].line,
                        "bad-table",
                        "`<` cannot be the first cell of a row",
                        r"escape a literal \< or merge from column 2 onward",
                    );
                    None
                } else {
                    owner[r][c - 1]
                }
            } else if cell.join_up {
                if r == 0 {
                    gate.error(
                        rows[r].line,
                        "bad-table",
                        if is_header {
                            "`^` cannot appear in the first header row"
                        } else {
                            "`^` cannot appear in the first body row"
                        },
                        r"escape a literal \^ or place `^` below a cell in the same section",
                    );
                    None
                } else {
                    owner[r - 1][c]
                }
            } else {
                Some((r, c))
            };
            owner[r][c] = origin;
            if let Some(orig) = origin {
                let e = stats.entry(orig).or_insert((r, c, r, c, 0));
                e.0 = e.0.min(r);
                e.1 = e.1.min(c);
                e.2 = e.2.max(r);
                e.3 = e.3.max(c);
                e.4 += 1;
            }
        }
    }

    // Because every cell belongs to at most one origin, an origin's cells form an
    // exact rectangle anchored at `(r0, c0)` iff `min == (r0, c0)` and
    // `count == (max_r - r0 + 1) * (max_c - c0 + 1)`.
    for (&(r0, c0), &(min_r, min_c, max_r, max_c, count)) in &stats {
        let area = (max_r - r0 + 1) * (max_c - c0 + 1);
        if min_r != r0 || min_c != c0 || count != area {
            gate.error(
                rows[r0].line,
                "bad-table",
                "merged cells must form a rectangle",
                "fill every corner of the merged span with `<` or `^`",
            );
        } else {
            rows[r0].cells[c0].rowspan = max_r - r0 + 1;
            rows[r0].cells[c0].colspan = max_c - c0 + 1;
        }
    }
}

fn split_pipe_row(line: &str) -> (Vec<String>, Option<String>) {
    let trimmed = line.trim();
    let (body, attr) = if trimmed.ends_with('}')
        && let Some(last_pipe) = find_last_unescaped_pipe(trimmed)
    {
        let tail = trimmed[last_pipe + 1..].trim();
        if let Some(inner) = tail.strip_prefix('{').and_then(|s| s.strip_suffix('}')) {
            (&trimmed[..=last_pipe], Some(inner.trim().to_owned()))
        } else {
            (trimmed, None)
        }
    } else {
        (trimmed, None)
    };

    let s = body.strip_prefix('|').unwrap_or(body);
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut escaped = false;
    for ch in s.chars() {
        match (escaped, ch) {
            (true, '|') => {
                cur.push('|');
                escaped = false;
            }
            (true, _) => {
                cur.push('\\');
                cur.push(ch);
                escaped = false;
            }
            (false, '\\') => escaped = true,
            (false, '|') => {
                out.push(cur.trim().to_owned());
                cur.clear();
            }
            (false, _) => cur.push(ch),
        }
    }
    if escaped {
        cur.push('\\');
    }
    if !(s.ends_with('|') && cur.is_empty() && !out.is_empty()) {
        out.push(cur.trim().to_owned());
    }
    (out, attr)
}

fn find_last_unescaped_pipe(s: &str) -> Option<usize> {
    let bytes = s.as_bytes();
    let mut last = None;
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\' {
            i += 2;
            continue;
        }
        if bytes[i] == b'|' {
            last = Some(i);
        }
        i += 1;
    }
    last
}

fn is_delimiter_row(line: &str) -> bool {
    let (cells, attr) = split_pipe_row(line);
    attr.is_none()
        && !cells.is_empty()
        && cells.iter().all(|c| re!(r"^:?-+:?$").is_match(c))
}

fn parse_align(cell: &str) -> TableAlign {
    match (cell.starts_with(':'), cell.ends_with(':')) {
        (true, true) => TableAlign::Center,
        (false, true) => TableAlign::Right,
        _ => TableAlign::Left,
    }
}

fn parse_strict_number(raw: &str, decimals: u32) -> Option<Rational> {
    if raw.contains(',') || raw.contains('+') || raw.contains(' ') {
        return None;
    }
    let rest = raw.strip_prefix('-').unwrap_or(raw);
    let (int_p, frac_p) = match rest.split_once('.') {
        Some((a, b)) => (a, Some(b)),
        None => (rest, None),
    };
    if int_p.is_empty()
        || !int_p.bytes().all(|b| b.is_ascii_digit())
        || (int_p.len() > 1 && int_p.starts_with('0'))
    {
        return None;
    }
    match (decimals, frac_p) {
        (0, None) => {}
        (d, Some(f)) if f.len() == d as usize && f.bytes().all(|b| b.is_ascii_digit()) => {}
        _ => return None,
    }
    let r = Rational::parse_decimal(raw)?;
    if raw.starts_with('-') && r.num() == 0 {
        return None;
    }
    Some(r)
}

fn is_iso_date(s: &str) -> bool {
    let Some(m) = re!(r"^(\d{4})-(\d{2})-(\d{2})$").captures(s) else {
        return false;
    };
    let (Ok(y), Ok(mo), Ok(d)) = (
        m[1].parse::<i32>(),
        m[2].parse::<u32>(),
        m[3].parse::<u32>(),
    ) else {
        return false;
    };
    if !(1..=12).contains(&mo) || d == 0 {
        return false;
    }
    let leap = (y % 4 == 0 && y % 100 != 0) || y % 400 == 0;
    let max_d = match mo {
        2 if leap => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    };
    d <= max_d
}
