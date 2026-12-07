use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Default, Serialize)]
pub struct Header {
    pub title: String,
    pub verdict: String,
    pub status: String,
    pub ask: String,
    pub risk: String,
    pub gaps: Vec<String>,
}

#[derive(Default, Serialize)]
pub struct Document {
    pub header: Header,
    pub sections: Vec<Section>,
}

#[derive(Serialize)]
pub struct Section {
    pub title: Option<String>,
    pub line: usize,
    #[serde(skip)]
    pub byte: usize,
    pub level: u8,
    pub blocks: Vec<Block>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct Range {
    pub start: usize,
    pub end: usize,
}

#[derive(Serialize)]
pub struct Block {
    pub id: String,
    pub line: usize,
    pub heading: Option<String>,
    pub range: Range,
    pub source: String,
    #[serde(skip)]
    pub bytes: std::ops::Range<usize>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub attrs: BTreeMap<String, String>,
    #[serde(flatten)]
    pub data: BlockData,
}

#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BlockData {
    Prose {
        markdown: String,
    },
    Table {
        markdown: String,
        #[serde(flatten)]
        table: Table,
    },
    Image {
        alt: String,
        path: Option<String>,
    },
    Stats {
        axis: Vec<String>,
        rows: Vec<StatRow>,
    },
    Trace {
        path: Option<TracePath>,
        rows: Vec<TraceRow>,
        phases: Vec<Phase>,
    },
    Compare {
        #[serde(flatten)]
        table: Table,
        picked_row: Option<usize>,
        numeric_max: Vec<Option<f64>>,
    },
    Decision {
        question: Cell,
        #[serde(skip)]
        question_line: usize,
        rows: Vec<DecisionRow>,
        picked_row: Option<usize>,
        defer: Option<Defer>,
    },
    States {
        #[serde(flatten)]
        table: Table,
        state_cols: Vec<bool>,
        groups: Vec<StateGroup>,
        all_ok: Vec<usize>,
    },
    Todo {
        rows: Vec<TodoRow>,
        open: usize,
    },
    Figure {
        lang: String,
        alt: String,
        code: String,
        path: Option<String>,
    },
}

impl BlockData {
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Prose { .. } => "prose",
            Self::Table { .. } => "table",
            Self::Image { .. } => "image",
            Self::Stats { .. } => "stats",
            Self::Trace { .. } => "trace",
            Self::Compare { .. } => "compare",
            Self::Decision { .. } => "decision",
            Self::States { .. } => "states",
            Self::Todo { .. } => "todo",
            Self::Figure { .. } => "figure",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Mark {
    Anomaly,
    Good,
    Unknown,
    Inferred,
    Example,
}

#[derive(Serialize)]
pub struct MarkSpan {
    pub mark: Mark,
    // UTF-16 offsets into `Cell::raw`, including the marker.
    pub range: Range,
}

#[derive(Default, Serialize)]
pub struct Cell {
    pub raw: String,
    pub text: String,
    pub marks: Vec<MarkSpan>,
    /// Byte ranges into `raw` that must be preserved verbatim when rendering.
    #[serde(skip)]
    pub code_ranges: Vec<std::ops::Range<usize>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub quantity: Option<Quantity>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub state: Option<State>,
}

#[derive(Serialize)]
pub struct Quantity {
    pub unit: String,
    pub value: f64,
}

#[derive(Default, Serialize)]
pub struct Table {
    #[serde(skip)]
    pub header_line: usize,
    pub headers: Vec<Cell>,
    pub rows: Vec<TableRow>,
}
#[derive(Serialize)]
pub struct TableRow {
    pub cells: Vec<Cell>,
    pub line: usize,
}

#[derive(Serialize)]
pub struct StatRow {
    pub label: Cell,
    pub series: Vec<Cell>,
    pub note: Cell,
    pub line: usize,
}
#[derive(Serialize)]
pub struct TraceRow {
    pub time: Option<String>,
    pub node: Option<String>,
    pub text: Cell,
    pub datum: Cell,
    pub anomaly: bool,
    pub ms: Option<i64>,
    pub line: usize,
}
#[derive(Default, Serialize)]
pub struct TracePath {
    pub nodes: Vec<PathNode>,
    pub edges: Vec<PathEdge>,
}
#[derive(Serialize)]
pub struct PathNode {
    pub name: String,
    pub anomaly: bool,
    pub muted: bool,
}
#[derive(Serialize)]
pub struct PathEdge {
    pub from: usize,
    pub to: usize,
    pub unused: bool,
}
#[derive(Serialize)]
pub struct Phase {
    pub name: String,
    pub start: usize,
    pub line: usize,
}

#[derive(Serialize)]
pub struct DecisionRow {
    pub option: Cell,
    pub consequence: Cell,
    pub line: usize,
}
#[derive(Serialize)]
pub struct Defer {
    pub when: String,
    pub what: Cell,
}
#[derive(Serialize)]
pub struct TodoRow {
    pub what: Cell,
    pub owner: Cell,
    pub due: Cell,
    pub line: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    Confirmed,
    Unverified,
    Failed,
    Verdict,
}
#[derive(Serialize)]
pub struct StateGroup {
    pub label: String,
    pub state: State,
    pub count: usize,
    pub unknown: usize,
    pub rows: Vec<usize>,
    pub unverified: BTreeMap<usize, Vec<String>>,
}

impl Document {
    pub fn blocks(&self) -> impl Iterator<Item = &Block> {
        self.sections.iter().flat_map(|s| &s.blocks)
    }
    pub fn blocks_mut(&mut self) -> impl Iterator<Item = &mut Block> {
        self.sections.iter_mut().flat_map(|s| &mut s.blocks)
    }
}
