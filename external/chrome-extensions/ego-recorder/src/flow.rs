//! Agent-facing recording model, and the events it derives from.

use crate::wire::{
    ActionEvent, Anchor, DialogEvent, DragGesture, NavEvent, TouchGesture, ViewportEvent,
    WheelGesture,
};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

pub const SCHEMA: u32 = 1;
/// Version of the derived `flow.json`. An older one is rebuilt from the events.
pub const FLOW_SCHEMA: u32 = 11;

fn is_zero(value: &u64) -> bool {
    *value == 0
}

fn is_false(value: &bool) -> bool {
    !*value
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Meta {
    pub id: String,
    pub title: String,
    pub goal: Option<String>,
    pub start_url: String,
    pub scope: String,
    pub created_at: f64,
    pub schema: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub enum FieldKind {
    Username,
    Password,
    CardNumber,
    CardExp,
    CardName,
    CardCvc,
    CardPin,
    Otp,
    Plain,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "snake_case")]
pub enum Storage {
    Keychain,
    Ask,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum When {
    Start,
    Step,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct InputSpec {
    pub key: String,
    pub kind: FieldKind,
    pub label: String,
    pub when: When,
    pub storage: Storage,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Param {
    pub name: String,
    pub label: String,
    pub recorded_value: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StepKind {
    Goto,
    Click,
    Fill,
    Select,
    Press,
    Gesture,
    /// Back or Forward by `delta` history entries to the page in `value`. Replay loads the page
    /// instead when its history holds no such entry.
    Traverse,
}

/// Recorded pointer input. Replay keeps its recorded pace whatever `--speed` says, because a
/// faster swipe flings further.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Gesture {
    #[serde(flatten)]
    pub at: Anchor,
    pub input: GestureInput,
    /// Touches the browser cancelled end in `touchCancel` instead of a lift.
    #[serde(default, skip_serializing_if = "is_false")]
    pub cancelled: bool,
}

/// `[id, x, y]` of one finger.
pub type Finger = (u32, f64, f64);

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum GestureInput {
    /// `[ms, dx, dy, modifiers]`: CSS pixels the wheel turned, and CDP modifier bits. One gesture
    /// keeps one pointer position; the recorder starts another where the pointer moved.
    Wheel(Vec<(f64, f64, f64, u8)>),
    /// `[ms, x, y]`: the held left button's offset from the start point. The last one releases it.
    Drag(Vec<(f64, f64, f64)>),
    /// `[ms, [[id, x, y], ...]]`: every finger down after the event, offset from the start point.
    /// The last one, empty, lifts them all.
    Touch(Vec<(f64, Vec<Finger>)>),
}

impl GestureInput {
    pub fn name(&self) -> &'static str {
        match self {
            GestureInput::Wheel(_) => "wheel",
            GestureInput::Drag(_) => "drag",
            GestureInput::Touch(_) => "touch",
        }
    }

    /// Event count and milliseconds from the first event to the last.
    pub fn span(&self) -> (usize, f64) {
        match self {
            GestureInput::Wheel(s) => (s.len(), s.last().map_or(0.0, |e| e.0)),
            GestureInput::Drag(s) => (s.len(), s.last().map_or(0.0, |e| e.0)),
            GestureInput::Touch(s) => (s.len(), s.last().map_or(0.0, |e| e.0)),
        }
    }
}

/// The device DevTools emulated while recording, which replay emulates again. A recording made
/// in a plain window has none and replays in the window it gets.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Viewport {
    pub width: u32,
    pub height: u32,
    pub dpr: f64,
    pub mobile: bool,
    pub touch: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_agent: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum StepValue {
    Secret(String),
    Param(String),
    Literal(String),
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Expect {
    Url(String),
    Response {
        id: String,
        method: String,
        url: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Step {
    pub n: u32,
    pub kind: StepKind,
    pub tab: u32,
    pub locators: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value: Option<StepValue>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expect: Option<Expect>,
    pub api: Vec<String>,
    pub at_most_once: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shot: Option<u64>,
    /// Recorded milliseconds from the previous step's start to this one's. `--speed` replays it.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub gap_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gesture: Option<Gesture>,
    /// A goto no recorded step explains, such as a page that navigated after a timer or a
    /// response. Replay waits for the step before it to land there and loads the page only if it
    /// does not.
    #[serde(default, skip_serializing_if = "is_false")]
    pub follows: bool,
    /// A traverse's history entries to move, negative for Back. Unknown when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delta: Option<i32>,
    /// Native dialogs the step opened, in order, each answered as the user did.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dialogs: Vec<Dialog>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Dialog {
    pub kind: String,
    pub message: String,
    pub accept: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Dep {
    pub field: String,
    pub from: DepSource,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct DepSource {
    pub id: String,
    pub path: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ApiCall {
    pub id: String,
    /// The step whose action sent it. Absent for the page's own background traffic, such as a
    /// beacon on a timer, which no step's test stop or `at_most_once` counts.
    pub step: Option<u32>,
    pub method: String,
    pub url_template: String,
    pub status: Option<u16>,
    pub top: bool,
    pub req_shape: Option<String>,
    pub res_shape: Option<String>,
    pub deps: Vec<Dep>,
}

/// Steps a logged-in profile may skip: from the first login fill through its submit.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct LoginBlock {
    pub from: u32,
    pub to: u32,
    pub post_url: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Flow {
    pub schema: u32,
    pub rec: String,
    pub title: String,
    pub goal: Option<String>,
    pub start_url: String,
    pub scope: String,
    pub inputs: Vec<InputSpec>,
    pub params: Vec<Param>,
    pub steps: Vec<Step>,
    pub api: Vec<ApiCall>,
    pub login: Option<LoginBlock>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub viewport: Option<Viewport>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoredNet {
    pub id: String,
    pub seq: u64,
    pub t: f64,
    pub tab: i32,
    pub top: bool,
    pub method: String,
    pub url: String,
    pub resource_type: String,
    pub req_headers: Vec<(String, String)>,
    pub post_data: Option<String>,
    pub status: Option<u16>,
    pub mime: Option<String>,
    pub res_headers: Vec<(String, String)>,
    pub blob: Option<String>,
    pub truncated: bool,
    pub failed: Option<String>,
    #[serde(default)]
    pub initiator: Option<String>,
    /// Sent by a collector, as recording judged it with the request body it then dropped.
    #[serde(default, skip_serializing_if = "is_false")]
    pub tracker: bool,
    pub req_shape: Option<String>,
    pub res_shape: Option<String>,
    pub deps: Vec<Dep>,
}

/// One line of events.ndjson.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Stored {
    Action { seq: u64, event: ActionEvent },
    Nav { seq: u64, event: NavEvent },
    Net(StoredNet),
    Wheel { seq: u64, event: WheelGesture },
    Drag { seq: u64, event: DragGesture },
    Touch { seq: u64, event: TouchGesture },
    Viewport { seq: u64, event: ViewportEvent },
    Dialog { seq: u64, event: DialogEvent },
}

impl Stored {
    pub fn t(&self) -> f64 {
        match self {
            Stored::Action { event, .. } => event.t,
            Stored::Nav { event, .. } => event.t,
            Stored::Net(net) => net.t,
            Stored::Wheel { event, .. } => event.t,
            Stored::Drag { event, .. } => event.t,
            Stored::Touch { event, .. } => event.t,
            Stored::Viewport { event, .. } => event.t,
            Stored::Dialog { event, .. } => event.t,
        }
    }

    pub fn tab(&self) -> i32 {
        match self {
            Stored::Action { event, .. } => event.tab,
            Stored::Nav { event, .. } => event.tab,
            Stored::Net(net) => net.tab,
            Stored::Wheel { event, .. } => event.tab,
            Stored::Drag { event, .. } => event.tab,
            Stored::Touch { event, .. } => event.tab,
            Stored::Viewport { event, .. } => event.tab,
            Stored::Dialog { event, .. } => event.tab,
        }
    }
}
