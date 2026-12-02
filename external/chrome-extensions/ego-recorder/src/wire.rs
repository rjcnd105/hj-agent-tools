//! Native messaging protocol. The extension's TypeScript is generated from these types.

use crate::flow::{FieldKind, Storage};
use crate::runner::RunStatus;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

#[derive(Debug, Clone, Default, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct Target {
    pub tag: String,
    pub role: Option<String>,
    pub name: Option<String>,
    pub label: Option<String>,
    pub text: Option<String>,
    pub id: Option<String>,
    pub name_attr: Option<String>,
    pub input_type: Option<String>,
    pub autocomplete: Option<String>,
    pub placeholder: Option<String>,
    pub testid: Option<String>,
    /// The shortest stable CSS for the target. A position (`:nth-of-type`, `>> nth=`) appears
    /// only when nothing stable tells it apart.
    pub css: String,
    pub frame_url: String,
    pub unique: Unique,
    /// A link's resolved address.
    #[serde(default)]
    pub href: Option<String>,
    /// `[x, y, width, height]` in the frame's viewport, in CSS pixels.
    #[serde(default)]
    pub rect: Option<(f64, f64, f64, f64)>,
    /// The carousel slide the target sits in. Swiper and the APG carousel label each slide
    /// "n / N", which says where it is rather than what it shows, so that label is kept here and
    /// never as the target's name.
    #[serde(default)]
    pub slide: Option<Slide>,
    /// What the pointer hit, when the step acts on the control around it.
    #[serde(default)]
    pub hit: Option<Hit>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct Slide {
    /// From 1.
    pub index: u32,
    pub count: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct Hit {
    pub tag: String,
    pub role: Option<String>,
    pub name: Option<String>,
    pub css: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct Unique {
    pub testid: bool,
    pub role: bool,
    pub id: bool,
    pub name_attr: bool,
    pub label: bool,
    pub css: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "snake_case")]
pub enum ActionKind {
    Click,
    Input,
    Change,
    Submit,
    Key,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct HiddenField {
    pub name: String,
    pub value: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ActionEvent {
    pub t: f64,
    pub tab: i32,
    pub kind: ActionKind,
    pub target: Target,
    pub value: Option<String>,
    pub key: Option<String>,
    pub hidden: Vec<HiddenField>,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct NavEvent {
    pub t: f64,
    pub tab: i32,
    pub url: String,
    /// `transitionType` of a new document, or `history` for a change within the document. Back
    /// and Forward keep the type the entry was first reached with.
    pub transition: String,
    /// `transitionQualifiers`: `forward_back` for Back, Forward and `history.go()`, or a redirect.
    #[serde(default)]
    pub qualifiers: Vec<String>,
    /// How far the commit moved the tab through its history, by `Page.getNavigationHistory`'s
    /// index since the tab's last commit: -1 for one Back. Absent when either index is unknown.
    #[serde(default)]
    pub delta: Option<i32>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct NetEvent {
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
    pub body: Option<String>,
    pub body_base64: bool,
    pub truncated: bool,
    pub failed: Option<String>,
    /// The script the request started from: the outermost frame of CDP's initiator stack, else
    /// the worker it ran in. Absent when the browser named neither.
    #[serde(default)]
    pub initiator: Option<String>,
}

/// Where a gesture began: the pointer's viewport point, and that point inside the target's box.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct Anchor {
    /// CSS pixels from the top frame's viewport corner. A frame below a cross-origin one cannot
    /// place its point there, so it records no gesture.
    pub x: f64,
    pub y: f64,
    /// The point inside the target's box, 0 to 1 each way. Only the top frame has it, since replay
    /// finds targets there; a gesture in a frame replays at `x`, `y`.
    pub fx: Option<f64>,
    pub fy: Option<f64>,
}

/// One wheel gesture: the events until input pauses. Each one with an anchor becomes a step.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct WheelGesture {
    pub t: f64,
    pub tab: i32,
    pub target: Target,
    /// Absent in recordings made before wheel steps.
    #[serde(default)]
    pub at: Option<Anchor>,
    pub samples: Vec<WheelSample>,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct WheelSample {
    /// Milliseconds since the gesture's first event, from `event.timeStamp`.
    pub dt: f64,
    pub dx: f64,
    pub dy: f64,
    /// Legacy `wheelDeltaX`/`wheelDeltaY`. Absent outside Chromium and WebKit.
    pub wdx: Option<f64>,
    pub wdy: Option<f64>,
    pub mode: u32,
    pub shift: bool,
    pub ctrl: bool,
    /// Absent in recordings made before Alt and Meta were kept.
    #[serde(default)]
    pub alt: bool,
    #[serde(default)]
    pub meta: bool,
    pub cancelable: bool,
}

/// The left mouse button from press to release, once the pointer moved while held.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct DragGesture {
    pub t: f64,
    pub tab: i32,
    pub target: Target,
    pub at: Anchor,
    /// The last sample is the release.
    pub samples: Vec<PointerSample>,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct PointerSample {
    /// Milliseconds since the gesture's first event, from `event.timeStamp`.
    pub dt: f64,
    /// CSS pixels from the start point.
    pub x: f64,
    pub y: f64,
}

/// Touches from the first finger down to the last one up. A tap is one only when no click
/// followed it, since the click is then the step.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct TouchGesture {
    pub t: f64,
    pub tab: i32,
    pub target: Target,
    pub at: Anchor,
    /// The last sample, with no fingers down, is the final lift.
    pub samples: Vec<TouchSample>,
    /// The browser ended the touches with `touchcancel` rather than a lift.
    #[serde(default)]
    pub cancelled: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct TouchSample {
    pub dt: f64,
    /// Every finger still down after the event, offset from the start point. `id` counts from 0.
    pub points: Vec<TouchPoint>,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct TouchPoint {
    pub id: u32,
    pub x: f64,
    pub y: f64,
}

/// The top frame's viewport as the page saw it, when recording reaches the page and when it resizes.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ViewportEvent {
    pub t: f64,
    pub tab: i32,
    /// Under device emulation the emulated screen size, which the content script recognizes when the
    /// window fills the screen; else `innerWidth` and `innerHeight`.
    pub width: u32,
    pub height: u32,
    pub screen_width: u32,
    pub screen_height: u32,
    pub dpr: f64,
    /// `navigator.maxTouchPoints`.
    pub touch: u32,
    /// `navigator.userAgentData.mobile`, which DevTools sets for a mobile device type and not for
    /// "Desktop (touch)". Absent outside secure contexts and in older recordings.
    #[serde(default)]
    pub mobile: Option<bool>,
    /// Only when it differs from the browser's own, as under DevTools device emulation.
    pub user_agent: Option<String>,
}

/// A native `alert`, `confirm`, `prompt`, or `beforeunload` dialog in a tab's top frame, as the
/// user answered it. `t` is when it opened.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct DialogEvent {
    pub t: f64,
    pub tab: i32,
    pub kind: String,
    pub message: String,
    /// OK, as opposed to Cancel.
    pub accept: bool,
    /// What the user typed into a prompt.
    pub text: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum CaptureEvent {
    Action(ActionEvent),
    Nav(NavEvent),
    Net(NetEvent),
    Wheel(WheelGesture),
    Drag(DragGesture),
    Touch(TouchGesture),
    Viewport(ViewportEvent),
    Dialog(DialogEvent),
    Shot {
        t: f64,
        tab: i32,
        jpeg_base64: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Request {
    Start {
        tab_url: String,
        title: String,
    },
    Events {
        events: Vec<CaptureEvent>,
    },
    Stop {
        goal: Option<String>,
    },
    List,
    Prompt {
        rec: String,
    },
    Delete {
        rec: String,
    },
    Rename {
        rec: String,
        title: String,
    },
    InputStatus {
        rec: String,
    },
    SetInput {
        rec: String,
        key: String,
        value: String,
        persist: bool,
    },
    /// Starts `ego-rec run` on the recording's script in the background. `speed` and `show` as in
    /// `--speed` and `--show`.
    Run {
        rec: String,
        again: bool,
        speed: Option<f64>,
        #[serde(default)]
        show: bool,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct Envelope {
    pub id: u32,
    pub request: Request,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct InputField {
    pub key: String,
    pub kind: FieldKind,
    pub label: String,
    pub storage: Storage,
    pub present: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct RecordingSummary {
    pub id: String,
    pub title: String,
    /// Host the recording started on, empty when it began off the web.
    pub scope: String,
    /// The registrable domain of `scope`, so every subdomain shares one popup folder. A bare
    /// host such as `localhost` or an IP address stands for itself.
    pub site: String,
    pub created_at: f64,
    pub steps: u32,
    pub recording: bool,
    pub inputs: Vec<InputField>,
    /// The script `ego-rec compile` linked. Without one, a run compiles the recording as is.
    pub script: Option<String>,
    pub effect: Effect,
    pub run: Option<RunState>,
}

/// The most a run can do: what the popup asks to confirm.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "snake_case")]
pub enum Effect {
    None,
    Changes,
    Pays,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct RunState {
    pub status: RunStatus,
    /// `started` without `running` means the run was cut off.
    pub running: bool,
    pub t: f64,
    /// Why the last run stopped, from its log.
    pub note: Option<String>,
    /// Where the last run's scrubbed output is.
    pub log: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ReplyBody {
    Started { rec: String },
    Stopped { rec: String, steps: u32 },
    Recordings { items: Vec<RecordingSummary> },
    Prompt { text: String },
    Inputs { fields: Vec<InputField> },
    Ok,
    Error { message: String },
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct Reply {
    pub id: u32,
    pub reply: ReplyBody,
}
