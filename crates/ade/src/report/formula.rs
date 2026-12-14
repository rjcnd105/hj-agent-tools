//! Exact rational table formula parser, evaluator, and in-place recalculator.
//!
//! Inspired by Portable Markdown (PMD 0.1) section 3.5: every formula evaluates
//! over exact reduced fractions (`i128`) with half-away-from-zero rounding, so
//! `1 / 3 * 3 == 1` and table totals never suffer floating-point drift.

use std::collections::HashMap;

pub const MAX_LENGTH: usize = 255;
const MAX_DEPTH: usize = 32;
const LIMIT: i128 = 1_000_000_000_000_000_000; // 10^18

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rational {
    num: i128,
    den: i128,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EvalStop {
    Empty,
    Unreadable,
    Overflow,
    DivZero,
}

impl Rational {
    pub const ZERO: Self = Self { num: 0, den: 1 };

    pub fn num(self) -> i128 {
        self.num
    }

    pub fn new(num: i128, den: i128) -> Result<Self, EvalStop> {
        if den == 0 {
            return Err(EvalStop::DivZero);
        }
        let (num, den) = if den < 0 {
            (
                num.checked_neg().ok_or(EvalStop::Overflow)?,
                den.checked_neg().ok_or(EvalStop::Overflow)?,
            )
        } else {
            (num, den)
        };
        if num == 0 {
            return Ok(Self::ZERO);
        }
        let g = gcd(num.unsigned_abs(), den.unsigned_abs()) as i128;
        let num = num / g;
        let den = den / g;
        if num.unsigned_abs() >= LIMIT as u128 || den.unsigned_abs() >= LIMIT as u128 {
            return Err(EvalStop::Overflow);
        }
        Ok(Self { num, den })
    }

    /// Parse a plain decimal number, or a strictly valid thousands-grouped decimal (`1,234.56`).
    /// Rejects malformed grouping such as `1,2`, `1,,000`, `,123`, `12,`, or `1.2,3`.
    pub fn parse_decimal(raw: &str) -> Option<Self> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return None;
        }
        let (neg, rest) = match trimmed.strip_prefix('-') {
            Some(r) => (true, r),
            None => (false, trimmed),
        };
        let (int_raw, frac_part) = match rest.split_once('.') {
            Some((a, b)) => (a, b),
            None => (rest, ""),
        };
        if int_raw.is_empty()
            || (rest.contains('.') && frac_part.is_empty())
            || !frac_part.bytes().all(|b| b.is_ascii_digit())
        {
            return None;
        }
        let int_part = if int_raw.contains(',') {
            let mut groups = int_raw.split(',');
            let first = groups.next()?;
            if first.is_empty()
                || first.len() > 3
                || !first.bytes().all(|b| b.is_ascii_digit())
                || (first.len() > 1 && first.starts_with('0'))
            {
                return None;
            }
            let mut joined = String::from(first);
            let mut has_rest = false;
            for g in groups {
                has_rest = true;
                if g.len() != 3 || !g.bytes().all(|b| b.is_ascii_digit()) {
                    return None;
                }
                joined.push_str(g);
            }
            if !has_rest {
                return None;
            }
            joined
        } else {
            if !int_raw.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            int_raw.to_owned()
        };
        if int_part.len() + frac_part.len() > 18 {
            return None;
        }
        let digits = format!("{int_part}{frac_part}");
        let mut num = digits.parse::<i128>().ok()?;
        if neg {
            num = num.checked_neg()?;
        }
        let den = 10_i128.checked_pow(frac_part.len() as u32)?;
        Self::new(num, den).ok()
    }

    pub fn add(self, rhs: Self) -> Result<Self, EvalStop> {
        let g = gcd(self.den.unsigned_abs(), rhs.den.unsigned_abs()) as i128;
        let a = self.num.checked_mul(rhs.den / g).ok_or(EvalStop::Overflow)?;
        let b = rhs.num.checked_mul(self.den / g).ok_or(EvalStop::Overflow)?;
        let num = a.checked_add(b).ok_or(EvalStop::Overflow)?;
        let den = (self.den / g)
            .checked_mul(rhs.den)
            .ok_or(EvalStop::Overflow)?;
        Self::new(num, den)
    }

    pub fn sub(self, rhs: Self) -> Result<Self, EvalStop> {
        let neg = rhs.num.checked_neg().ok_or(EvalStop::Overflow)?;
        self.add(Self {
            num: neg,
            den: rhs.den,
        })
    }

    pub fn mul(self, rhs: Self) -> Result<Self, EvalStop> {
        let g1 = gcd(self.num.unsigned_abs(), rhs.den.unsigned_abs()) as i128;
        let g2 = gcd(rhs.num.unsigned_abs(), self.den.unsigned_abs()) as i128;
        let num = (self.num / g1)
            .checked_mul(rhs.num / g2)
            .ok_or(EvalStop::Overflow)?;
        let den = (self.den / g2)
            .checked_mul(rhs.den / g1)
            .ok_or(EvalStop::Overflow)?;
        Self::new(num, den)
    }

    pub fn div(self, rhs: Self) -> Result<Self, EvalStop> {
        if rhs.num == 0 {
            return Err(EvalStop::DivZero);
        }
        let (rn, rd) = if rhs.num < 0 {
            (
                rhs.den.checked_neg().ok_or(EvalStop::Overflow)?,
                rhs.num.checked_neg().ok_or(EvalStop::Overflow)?,
            )
        } else {
            (rhs.den, rhs.num)
        };
        self.mul(Self { num: rn, den: rd })
    }

    pub fn abs(self) -> Result<Self, EvalStop> {
        let num = self.num.checked_abs().ok_or(EvalStop::Overflow)?;
        Self::new(num, self.den)
    }

    /// Round half away from zero to `decimals` decimal places.
    /// Splits integer and fractional parts before scaling so large integers
    /// like `round(1000000000, 9)` never overflow intermediate `10^18` bounds.
    pub fn round(self, decimals: u32) -> Result<Self, EvalStop> {
        let scale = 10_i128.checked_pow(decimals).ok_or(EvalStop::Overflow)?;
        let (neg, int_part, frac_rounded) = self.round_parts(decimals)?;
        let int_val = i128::try_from(int_part).map_err(|_| EvalStop::Overflow)?;
        let frac_val = i128::try_from(frac_rounded).map_err(|_| EvalStop::Overflow)?;
        let int_rat = Self::new(if neg { -int_val } else { int_val }, 1)?;
        let frac_rat = Self::new(if neg { -frac_val } else { frac_val }, scale)?;
        int_rat.add(frac_rat)
    }

    pub fn format_decimal(self, decimals: u32) -> Result<String, EvalStop> {
        let (neg, int_part, frac_part) = self.round_parts(decimals)?;
        let int_text = int_part.to_string();
        let total_digits = int_text.len() + decimals as usize;
        if total_digits > 18 {
            return Err(EvalStop::Overflow);
        }
        let mut out = String::new();
        if neg && (int_part != 0 || frac_part != 0) {
            out.push('-');
        }
        out.push_str(&int_text);
        if decimals > 0 {
            out.push('.');
            let frac_text = frac_part.to_string();
            for _ in 0..(decimals as usize).saturating_sub(frac_text.len()) {
                out.push('0');
            }
            out.push_str(&frac_text);
        }
        Ok(out)
    }

    fn round_parts(self, decimals: u32) -> Result<(bool, u128, u128), EvalStop> {
        let scale = 10_u128.checked_pow(decimals).ok_or(EvalStop::Overflow)?;
        let neg = self.num < 0;
        let abs_num = self.num.unsigned_abs();
        let abs_den = self.den.unsigned_abs();
        let mut int_part = abs_num / abs_den;
        let rem = abs_num % abs_den;
        let prod = rem.checked_mul(scale).ok_or(EvalStop::Overflow)?;
        let mut frac = prod / abs_den;
        let r = prod % abs_den;
        if r.saturating_mul(2) >= abs_den {
            frac += 1;
            if frac >= scale {
                frac -= scale;
                int_part = int_part.checked_add(1).ok_or(EvalStop::Overflow)?;
            }
        }
        if int_part >= LIMIT as u128 {
            return Err(EvalStop::Overflow);
        }
        Ok((neg, int_part, frac))
    }
}

impl Ord for Rational {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        let lhs = self.num.checked_mul(other.den);
        let rhs = other.num.checked_mul(self.den);
        match (lhs, rhs) {
            (Some(a), Some(b)) => a.cmp(&b),
            _ => (self.num as f64 / self.den as f64)
                .total_cmp(&(other.num as f64 / other.den as f64)),
        }
    }
}

impl PartialOrd for Rational {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

fn gcd(mut a: u128, mut b: u128) -> u128 {
    while b != 0 {
        let t = a % b;
        a = b;
        b = t;
    }
    a.max(1)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Aggregate {
    Sum,
    Count,
    Avg,
    Min,
    Max,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Step {
    Number(Rational),
    Column(usize),
    Row(usize),
    Cell { column: usize, row: usize },
    Above(Aggregate),
    Negate,
    Abs,
    Round(u32),
    Add,
    Sub,
    Mul,
    Div,
}

pub struct Names<'a> {
    pub columns: &'a HashMap<String, usize>,
    pub rows: &'a HashMap<String, usize>,
    pub of_row: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CellInput {
    Empty,
    Number(Rational),
    Unreadable,
}

pub trait EvalSource {
    fn column(&self, col: usize) -> CellInput;
    fn row(&self, row: usize) -> CellInput;
    fn cell(&self, col: usize, row: usize) -> CellInput;
    fn above(&self) -> Vec<CellInput>;
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Formula {
    steps: Vec<Step>,
}

impl Formula {
    /// Return every `(row, col)` cell this formula reads when evaluated at `(row, col)`.
    pub fn dependencies(
        &self,
        row: usize,
        col: usize,
        has_row_formula: &[bool],
    ) -> Vec<(usize, usize)> {
        let mut deps = Vec::new();
        for &step in &self.steps {
            match step {
                Step::Column(c) => deps.push((row, c)),
                Step::Row(r) => deps.push((r, col)),
                Step::Cell { column, row: r } => deps.push((r, column)),
                Step::Above(_) => {
                    let mut start = 0;
                    for i in (0..row).rev() {
                        if has_row_formula[i] {
                            start = i + 1;
                            break;
                        }
                    }
                    for r in start..row {
                        deps.push((r, col));
                    }
                }
                _ => {}
            }
        }
        deps
    }

    pub fn parse(src: &str, names: &Names<'_>) -> Result<Self, String> {
        if src.len() > MAX_LENGTH {
            return Err(format!("formula exceeds {MAX_LENGTH} bytes"));
        }
        let mut p = Parser {
            src: src.as_bytes(),
            at: 0,
            depth: 0,
            names,
            steps: Vec::new(),
        };
        p.expr()?;
        p.skip_ws();
        if p.at != p.src.len() {
            return Err(format!("unexpected token at `{}`", &src[p.at..]));
        }
        Ok(Self { steps: p.steps })
    }

    pub fn eval(&self, source: &impl EvalSource) -> Result<Rational, EvalStop> {
        let mut stack: Vec<Rational> = Vec::new();
        for &step in &self.steps {
            match step {
                Step::Number(n) => stack.push(n),
                Step::Column(c) => stack.push(need(source.column(c))?),
                Step::Row(r) => stack.push(need(source.row(r))?),
                Step::Cell { column, row } => stack.push(need(source.cell(column, row))?),
                Step::Above(agg) => {
                    let mut nums = Vec::new();
                    for input in source.above() {
                        match input {
                            CellInput::Empty => {}
                            CellInput::Number(n) => nums.push(n),
                            CellInput::Unreadable => return Err(EvalStop::Unreadable),
                        }
                    }
                    let val = match agg {
                        Aggregate::Sum => {
                            let mut acc = Rational::ZERO;
                            for n in nums {
                                acc = acc.add(n)?;
                            }
                            acc
                        }
                        Aggregate::Count => Rational::new(nums.len() as i128, 1)?,
                        Aggregate::Avg => {
                            if nums.is_empty() {
                                return Err(EvalStop::Empty);
                            }
                            let mut acc = Rational::ZERO;
                            for n in &nums {
                                acc = acc.add(*n)?;
                            }
                            acc.div(Rational::new(nums.len() as i128, 1)?)?
                        }
                        Aggregate::Min => *nums.iter().min().ok_or(EvalStop::Empty)?,
                        Aggregate::Max => *nums.iter().max().ok_or(EvalStop::Empty)?,
                    };
                    stack.push(val);
                }
                Step::Negate => {
                    let a = stack.pop().ok_or(EvalStop::Empty)?;
                    let neg = a.num.checked_neg().ok_or(EvalStop::Overflow)?;
                    stack.push(Rational::new(neg, a.den)?);
                }
                Step::Abs => {
                    let a = stack.pop().ok_or(EvalStop::Empty)?;
                    stack.push(a.abs()?);
                }
                Step::Round(d) => {
                    let a = stack.pop().ok_or(EvalStop::Empty)?;
                    stack.push(a.round(d)?);
                }
                Step::Add => {
                    let b = stack.pop().ok_or(EvalStop::Empty)?;
                    let a = stack.pop().ok_or(EvalStop::Empty)?;
                    stack.push(a.add(b)?);
                }
                Step::Sub => {
                    let b = stack.pop().ok_or(EvalStop::Empty)?;
                    let a = stack.pop().ok_or(EvalStop::Empty)?;
                    stack.push(a.sub(b)?);
                }
                Step::Mul => {
                    let b = stack.pop().ok_or(EvalStop::Empty)?;
                    let a = stack.pop().ok_or(EvalStop::Empty)?;
                    stack.push(a.mul(b)?);
                }
                Step::Div => {
                    let b = stack.pop().ok_or(EvalStop::Empty)?;
                    let a = stack.pop().ok_or(EvalStop::Empty)?;
                    stack.push(a.div(b)?);
                }
            }
        }
        stack.pop().ok_or(EvalStop::Empty)
    }
}

fn need(input: CellInput) -> Result<Rational, EvalStop> {
    match input {
        CellInput::Number(n) => Ok(n),
        CellInput::Empty => Err(EvalStop::Empty),
        CellInput::Unreadable => Err(EvalStop::Unreadable),
    }
}

struct Parser<'a> {
    src: &'a [u8],
    at: usize,
    depth: usize,
    names: &'a Names<'a>,
    steps: Vec<Step>,
}

impl<'a> Parser<'a> {
    fn skip_ws(&mut self) {
        while self.at < self.src.len() && self.src[self.at].is_ascii_whitespace() {
            self.at += 1;
        }
    }
    fn peek(&mut self) -> Option<u8> {
        self.skip_ws();
        self.src.get(self.at).copied()
    }
    fn push_depth(&mut self) -> Result<(), String> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return Err("formula nests too deeply".into());
        }
        Ok(())
    }
    fn expr(&mut self) -> Result<(), String> {
        self.term()?;
        while let Some(op @ (b'+' | b'-')) = self.peek() {
            self.at += 1;
            self.term()?;
            self.steps
                .push(if op == b'+' { Step::Add } else { Step::Sub });
        }
        Ok(())
    }
    fn term(&mut self) -> Result<(), String> {
        self.factor()?;
        while let Some(op @ (b'*' | b'/')) = self.peek() {
            self.at += 1;
            self.factor()?;
            self.steps
                .push(if op == b'*' { Step::Mul } else { Step::Div });
        }
        Ok(())
    }
    fn factor(&mut self) -> Result<(), String> {
        let Some(ch) = self.peek() else {
            return Err("unexpected end of formula".into());
        };
        if ch == b'-' {
            self.push_depth()?;
            self.at += 1;
            self.factor()?;
            self.depth -= 1;
            self.steps.push(Step::Negate);
            return Ok(());
        }
        if ch == b'(' {
            self.push_depth()?;
            self.at += 1;
            self.expr()?;
            if self.peek() != Some(b')') {
                return Err("missing closing ')'".into());
            }
            self.at += 1;
            self.depth -= 1;
            return Ok(());
        }
        if ch.is_ascii_digit() {
            let start = self.at;
            while self.at < self.src.len() && self.src[self.at].is_ascii_digit() {
                self.at += 1;
            }
            if self.at < self.src.len() && self.src[self.at] == b'.' {
                self.at += 1;
                let frac_start = self.at;
                while self.at < self.src.len() && self.src[self.at].is_ascii_digit() {
                    self.at += 1;
                }
                if self.at == frac_start {
                    return Err("decimal point needs digits after it".into());
                }
            }
            let raw = std::str::from_utf8(&self.src[start..self.at]).unwrap();
            let num = Rational::parse_decimal(raw)
                .ok_or_else(|| format!("invalid number `{raw}`"))?;
            self.steps.push(Step::Number(num));
            return Ok(());
        }
        if ch.is_ascii_alphabetic() {
            let ident = self.ident();
            if self.peek() == Some(b'(') {
                self.at += 1;
                match ident {
                    "sum" | "count" | "avg" | "min" | "max" => {
                        if !self.names.of_row {
                            return Err(format!("`{ident}(above)` is only valid in a row formula"));
                        }
                        self.skip_ws();
                        let arg = self.ident();
                        if arg != "above" {
                            return Err(format!("`{ident}` expects `(above)`, got `{arg}`"));
                        }
                        if self.peek() != Some(b')') {
                            return Err(format!("missing ')' after `{ident}(above`"));
                        }
                        self.at += 1;
                        let agg = match ident {
                            "sum" => Aggregate::Sum,
                            "count" => Aggregate::Count,
                            "avg" => Aggregate::Avg,
                            "min" => Aggregate::Min,
                            _ => Aggregate::Max,
                        };
                        self.steps.push(Step::Above(agg));
                        return Ok(());
                    }
                    "abs" => {
                        self.push_depth()?;
                        self.expr()?;
                        if self.peek() != Some(b')') {
                            return Err("missing ')' in abs(...)".into());
                        }
                        self.at += 1;
                        self.depth -= 1;
                        self.steps.push(Step::Abs);
                        return Ok(());
                    }
                    "round" => {
                        self.push_depth()?;
                        self.expr()?;
                        if self.peek() != Some(b',') {
                            return Err("round(x, d) needs a comma and decimal count".into());
                        }
                        self.at += 1;
                        self.skip_ws();
                        let d_start = self.at;
                        while self.at < self.src.len() && self.src[self.at].is_ascii_digit() {
                            self.at += 1;
                        }
                        let d_str = std::str::from_utf8(&self.src[d_start..self.at]).unwrap();
                        let d = d_str
                            .parse::<u32>()
                            .ok()
                            .filter(|&n| n <= 9)
                            .ok_or_else(|| "round decimals must be 0..=9".to_string())?;
                        if self.peek() != Some(b')') {
                            return Err("missing ')' in round(...)".into());
                        }
                        self.at += 1;
                        self.depth -= 1;
                        self.steps.push(Step::Round(d));
                        return Ok(());
                    }
                    _ => return Err(format!("unknown function `{ident}`")),
                }
            }
            if self.at < self.src.len() && self.src[self.at] == b'@' {
                self.at += 1;
                let row_name = self.ident();
                let &col = self
                    .names
                    .columns
                    .get(ident)
                    .ok_or_else(|| format!("unknown column `{ident}`"))?;
                let &row = self
                    .names
                    .rows
                    .get(row_name)
                    .ok_or_else(|| format!("unknown row `{row_name}`"))?;
                self.steps.push(Step::Cell { column: col, row });
                return Ok(());
            }
            if self.names.of_row {
                if let Some(&row) = self.names.rows.get(ident) {
                    self.steps.push(Step::Row(row));
                    return Ok(());
                }
                if let Some(&col) = self.names.columns.get(ident) {
                    self.steps.push(Step::Column(col));
                    return Ok(());
                }
                return Err(format!("unknown row or column `{ident}`"));
            } else {
                let &col = self
                    .names
                    .columns
                    .get(ident)
                    .ok_or_else(|| format!("unknown column `{ident}`"))?;
                self.steps.push(Step::Column(col));
                return Ok(());
            }
        }
        Err(format!("unexpected character `{}`", ch as char))
    }

    fn ident(&mut self) -> &'a str {
        self.skip_ws();
        let start = self.at;
        while self.at < self.src.len()
            && (self.src[self.at].is_ascii_alphanumeric() || self.src[self.at] == b'_')
        {
            self.at += 1;
        }
        std::str::from_utf8(&self.src[start..self.at]).unwrap()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CellFix {
    pub line: usize,
    pub column: usize,
    pub expected: String,
}

/// Replace `column` (0-indexed) in a Markdown pipe table line while preserving
/// existing column width and right-edge padding. Handles rows with or without a
/// trailing `|`.
pub fn replace_pipe_cell(line: &str, column: usize, value: &str) -> Option<String> {
    let bytes = line.as_bytes();
    let mut start = line.find('|')? + 1;
    let mut cell = 0;
    let mut at = start;
    while at < bytes.len() {
        match bytes[at] {
            b'\\' => at = (at + 2).min(bytes.len()),
            b'|' if cell == column => {
                return Some(splice_cell(line, start, at, value));
            }
            b'|' => {
                cell += 1;
                start = at + 1;
                at += 1;
            }
            _ => at += 1,
        }
    }
    // Support pipe rows omitting a trailing `|` when targeting the last cell.
    if cell == column && start < line.len() {
        return Some(splice_cell(line, start, line.len(), value));
    }
    None
}

fn splice_cell(line: &str, start: usize, end: usize, value: &str) -> String {
    let held = &line[start..end];
    let after = held.len() - held.trim_end().len();
    let after = if held.trim().is_empty() {
        1
    } else {
        after.max(1)
    };
    let before = held.len().saturating_sub(after + value.len()).max(1);
    let mut out = String::with_capacity(line.len() + value.len());
    out.push_str(&line[..start]);
    out.extend(std::iter::repeat_n(' ', before));
    out.push_str(value);
    if end < line.len() {
        out.extend(std::iter::repeat_n(' ', after));
        out.push_str(&line[end..]);
    }
    out
}
