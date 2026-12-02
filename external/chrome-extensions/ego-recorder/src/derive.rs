//! Pure derivation of the agent-facing Flow from scrubbed events.

use crate::classify::spec_for_key;
use crate::flow::*;
use crate::noise;
use crate::wire::{ActionEvent, ActionKind, DialogEvent, NavEvent, Target, WheelSample};
use url::Url;

/// CSS pixels one wheel line or page stands for, as Chromium scrolls them.
const WHEEL_LINE_PX: f64 = 40.0;
const WHEEL_PAGE_PX: f64 = 800.0;
/// CDP `Input` modifier bits.
const MODIFIER_ALT: u8 = 1;
const MODIFIER_CTRL: u8 = 2;
const MODIFIER_META: u8 = 4;
const MODIFIER_SHIFT: u8 = 8;
/// A click this soon before a paying drag or swipe may have sent its request instead.
const CAUSE_WINDOW_MS: f64 = 1000.0;
/// A Back or Forward this soon after a click that loaded nothing is that click's doing.
const TRAVERSE_CAUSE_MS: f64 = 2000.0;
/// How long after the user last acted a request can still be the step's doing.
const CAUSAL_WINDOW_MS: f64 = 10_000.0;
/// A later request is the step's only when it goes out this soon after one of the step's own.
const CHAIN_MS: f64 = 2_000.0;
const STATIC_EXTENSIONS: &[&str] = &[
    "js", "mjs", "css", "map", "png", "jpg", "jpeg", "gif", "svg", "webp", "avif", "ico", "woff",
    "woff2", "ttf", "otf", "eot", "mp4", "webm", "mp3",
];
const API_TYPES: &[&str] = &["XHR", "Fetch", "Document"];
const PAYMENT_WORDS_KO: &[&str] = &["결제", "구매", "주문"];
const PAYMENT_WORDS: &[&str] = &[
    "pay",
    "pays",
    "payment",
    "payments",
    "checkout",
    "purchase",
    "purchases",
    "order",
    "orders",
];

struct Draft {
    t: f64,
    seq: u64,
    tab: i32,
    kind: StepKind,
    target: Option<Target>,
    value: Option<String>,
    expect_url: Option<String>,
    gesture: Option<Gesture>,
    follows: bool,
    delta: Option<i32>,
    dialogs: Vec<Dialog>,
}

impl Draft {
    /// When the step can start sending requests: a drag or swipe once released, a wheel never,
    /// since it only scrolls.
    fn acts_at(&self) -> Option<f64> {
        match &self.gesture {
            Some(Gesture {
                input: GestureInput::Wheel(_),
                ..
            }) => None,
            Some(gesture) => Some(self.t + gesture.input.span().1),
            None => Some(self.t),
        }
    }

    fn is_same_field(&self, target: &Target) -> bool {
        self.target
            .as_ref()
            .is_some_and(|t| t.css == target.css && t.frame_url == target.frame_url)
    }
}

pub fn derive(meta: &Meta, events: &[Stored], shots: &[u64]) -> Flow {
    let mut ordered: Vec<&Stored> = events.iter().collect();
    ordered.sort_by(|a, b| a.t().total_cmp(&b.t()));

    let drafts = draft_steps(meta, &ordered);
    let mut tab_index: Vec<i32> = Vec::new();
    let requests: Vec<&StoredNet> = ordered
        .iter()
        .filter_map(|event| match event {
            Stored::Net(net) if is_significant(net) => Some(net),
            _ => None,
        })
        .collect();
    let mut api: Vec<ApiCall> = Vec::new();
    let mut step_api: Vec<Vec<usize>> = vec![Vec::new(); drafts.len()];
    for (net, owner) in requests.iter().zip(request_steps(&drafts, &requests)) {
        if let Some(index) = owner {
            step_api[index].push(api.len());
        }
        api.push(ApiCall {
            id: net.id.clone(),
            step: owner.map(|index| index as u32 + 1),
            method: net.method.clone(),
            url_template: url_template(&net.url),
            status: net.status,
            top: net.top,
            req_shape: net.req_shape.clone(),
            res_shape: net.res_shape.clone(),
            deps: net.deps.clone(),
        });
    }

    let once = at_most_once_steps(&drafts, &step_api, &api);
    let mut params: Vec<Param> = Vec::new();
    let mut inputs: Vec<InputSpec> = Vec::new();
    let mut steps = Vec::with_capacity(drafts.len());
    // The start page has no event of its own; it was open when recording began.
    let started = |d: &Draft| {
        if d.t.is_finite() {
            d.t
        } else {
            meta.created_at
        }
    };
    for (i, draft) in drafts.iter().enumerate() {
        if !tab_index.contains(&draft.tab) {
            tab_index.push(draft.tab);
        }
        let value = step_value(draft, &mut inputs, &mut params);
        let is_once = once.contains(&i);
        let expect = draft.expect_url.clone().map(Expect::Url).or_else(|| {
            is_once
                .then(|| payment_response(&step_api[i], &api))
                .flatten()
        });
        // A screenshot follows the click it shows, even when a gesture came between them.
        let next_seq = drafts[i + 1..]
            .iter()
            .find(|d| d.kind != StepKind::Gesture)
            .map_or(u64::MAX, |d| d.seq);
        let is_gesture = draft.kind == StepKind::Gesture;
        steps.push(Step {
            n: i as u32 + 1,
            kind: draft.kind,
            tab: tab_index.iter().position(|t| *t == draft.tab).unwrap_or(0) as u32,
            locators: draft.target.as_ref().map(locators).unwrap_or_default(),
            value,
            expect,
            api: step_api[i].iter().map(|a| api[*a].id.clone()).collect(),
            at_most_once: is_once,
            shot: shots
                .iter()
                .copied()
                .find(|s| !is_gesture && *s > draft.seq && *s < next_seq),
            gap_ms: i
                .checked_sub(1)
                .map_or(0.0, |prev| started(draft) - started(&drafts[prev]))
                .max(0.0) as u64,
            gesture: draft.gesture.clone(),
            follows: draft.follows,
            delta: draft.delta,
            dialogs: draft.dialogs.clone(),
        });
    }
    let login = login_block(&steps);
    let viewport = emulated_viewport(&ordered, &drafts);

    Flow {
        schema: FLOW_SCHEMA,
        rec: meta.id.clone(),
        title: meta.title.clone(),
        goal: meta.goal.clone(),
        start_url: meta.start_url.clone(),
        scope: meta.scope.clone(),
        inputs,
        params,
        steps,
        api,
        login,
        viewport,
    }
}

/// The viewport the first tab had when the user first acted, if DevTools was emulating a
/// device then: under device emulation the screen is exactly the viewport.
fn emulated_viewport(ordered: &[&Stored], drafts: &[Draft]) -> Option<Viewport> {
    let tab = drafts.first()?.tab;
    let first_act = drafts
        .iter()
        .find(|d| d.kind != StepKind::Goto)
        .map_or(f64::INFINITY, |d| d.t);
    let seen: Vec<_> = ordered
        .iter()
        .filter_map(|e| match e {
            Stored::Viewport { event, .. } if event.tab == tab => Some(event),
            _ => None,
        })
        .collect();
    let event = seen
        .iter()
        .rev()
        .find(|v| v.t <= first_act)
        .or(seen.first())?;
    let emulated = event.screen_width == event.width && event.screen_height == event.height;
    emulated.then(|| Viewport {
        width: event.width,
        height: event.height,
        dpr: event.dpr,
        // Touch alone is DevTools' "Desktop (touch)", which keeps the desktop layout.
        mobile: event.mobile.unwrap_or_else(|| {
            event
                .user_agent
                .as_deref()
                .is_some_and(|ua| ua.contains("Mobile"))
        }),
        touch: event.touch,
        user_agent: event.user_agent.clone(),
    })
}

fn draft_steps(meta: &Meta, ordered: &[&Stored]) -> Vec<Draft> {
    let mut drafts: Vec<Draft> = Vec::new();
    let first_tab = ordered.first().map(|e| e.tab());
    if meta.start_url.starts_with("http") {
        drafts.push(goto_draft(
            f64::NEG_INFINITY,
            0,
            first_tab.unwrap_or(0),
            &meta.start_url,
        ));
    }
    for event in ordered {
        match event {
            Stored::Action { seq, event } => apply_action(&mut drafts, *seq, event),
            Stored::Nav { seq, event } => {
                // Back and Forward keep the entry's first transition type, so they go first.
                if event.qualifiers.iter().any(|q| q == "forward_back") {
                    traverse(&mut drafts, *seq, event);
                } else if is_user_navigation(&event.transition) {
                    let repeats = matches!(drafts.last(), Some(d) if d.kind == StepKind::Goto && d.value.as_deref() == Some(&event.url));
                    if !repeats {
                        drafts.push(goto_draft(event.t, *seq, event.tab, &event.url));
                    }
                } else if event.transition != "reload" {
                    follow_navigation(&mut drafts, *seq, event);
                }
            }
            // A wheel gesture recorded before wheel steps existed has no anchor to replay at.
            Stored::Wheel { seq, event } => {
                if let Some(at) = event.at {
                    let samples = wheel_samples(&event.samples);
                    if !samples.is_empty() {
                        let input = GestureInput::Wheel(samples);
                        drafts.push(gesture_draft(
                            event.t,
                            *seq,
                            event.tab,
                            &event.target,
                            Gesture {
                                at,
                                input,
                                cancelled: false,
                            },
                        ));
                    }
                }
            }
            Stored::Drag { seq, event } => {
                let input = GestureInput::Drag(
                    event
                        .samples
                        .iter()
                        .map(|s| (round1(s.dt), round1(s.x), round1(s.y)))
                        .collect(),
                );
                drafts.push(gesture_draft(
                    event.t,
                    *seq,
                    event.tab,
                    &event.target,
                    Gesture {
                        at: event.at,
                        input,
                        cancelled: false,
                    },
                ));
            }
            Stored::Touch { seq, event } => {
                let input = GestureInput::Touch(
                    event
                        .samples
                        .iter()
                        .map(|s| {
                            let points = s
                                .points
                                .iter()
                                .map(|p| (p.id, round1(p.x), round1(p.y)))
                                .collect();
                            (round1(s.dt), points)
                        })
                        .collect(),
                );
                drafts.push(gesture_draft(
                    event.t,
                    *seq,
                    event.tab,
                    &event.target,
                    Gesture {
                        at: event.at,
                        input,
                        cancelled: event.cancelled,
                    },
                ));
            }
            Stored::Dialog { event, .. } => attach_dialog(&mut drafts, event),
            Stored::Net(_) | Stored::Viewport { .. } => {}
        }
    }
    drop_tabs_that_only_move_focus(&mut drafts);
    drafts
}

/// A dialog belongs to the tab's last step that could have opened it, which a wheel gesture cannot.
/// One in a tab with no step yet is dropped: the step that opened the tab runs on its opener.
fn attach_dialog(drafts: &mut [Draft], event: &DialogEvent) {
    let opener = drafts
        .iter_mut()
        .rev()
        .find(|d| d.tab == event.tab && (d.kind != StepKind::Gesture || d.acts_at().is_some()));
    if let Some(draft) = opener {
        draft.dialogs.push(Dialog {
            kind: event.kind.clone(),
            message: event.message.clone(),
            accept: event.accept,
            text: event.text.clone(),
        });
    }
}

/// A navigation the page made: the last click, key press, or choice in its tab caused it, else a
/// goto that follows. A tab with no step yet is a popup, which the step that opened it covers.
fn follow_navigation(drafts: &mut Vec<Draft>, seq: u64, event: &NavEvent) {
    let Some(last) = drafts
        .iter_mut()
        .rev()
        .find(|d| d.tab == event.tab && d.kind != StepKind::Gesture)
    else {
        return;
    };
    if matches!(
        last.kind,
        StepKind::Click | StepKind::Press | StepKind::Select
    ) {
        last.expect_url = Some(
            url_template(&event.url)
                .split('?')
                .next()
                .unwrap_or("")
                .to_string(),
        );
        return;
    }
    // A redirect or address rewrite right after a following goto moves it; the address the goto
    // already loads adds nothing. Loading the page again redirects again, so a redirect after any
    // page load is part of it.
    if let Some(last) = drafts.last_mut()
        && last.tab == event.tab
        && matches!(last.kind, StepKind::Goto | StepKind::Traverse)
    {
        if last.follows {
            last.value = Some(event.url.clone());
        }
        let redirect = event
            .qualifiers
            .iter()
            .any(|q| q == "client_redirect" || q == "server_redirect");
        if redirect || last.value.as_deref() == Some(&event.url) {
            return;
        }
    }
    let mut draft = goto_draft(event.t, seq, event.tab, &event.url);
    draft.follows = true;
    drafts.push(draft);
}

/// Back or Forward. A click or key press just before it that changed no page itself, such as a
/// site's own back button calling `history.back()`, caused it, and replaying that step does the
/// same. Otherwise the user went there, and replay moves through its history too.
fn traverse(drafts: &mut Vec<Draft>, seq: u64, event: &NavEvent) {
    let caused = drafts
        .iter()
        .rev()
        .find(|d| d.tab == event.tab && d.kind != StepKind::Gesture)
        .is_some_and(|d| {
            matches!(d.kind, StepKind::Click | StepKind::Press)
                && d.expect_url.is_none()
                && event.t - d.t <= TRAVERSE_CAUSE_MS
        });
    if caused {
        return follow_navigation(drafts, seq, event);
    }
    let mut draft = goto_draft(event.t, seq, event.tab, &event.url);
    draft.kind = StepKind::Traverse;
    draft.delta = event.delta;
    drafts.push(draft);
}

fn goto_draft(t: f64, seq: u64, tab: i32, url: &str) -> Draft {
    Draft {
        t,
        seq,
        tab,
        kind: StepKind::Goto,
        target: None,
        value: Some(url.to_string()),
        expect_url: None,
        gesture: None,
        follows: false,
        delta: None,
        dialogs: Vec::new(),
    }
}

/// Replay finds the target in the top frame only, so a gesture inside a frame keeps no target
/// and plays at its recorded point.
fn gesture_draft(t: f64, seq: u64, tab: i32, target: &Target, gesture: Gesture) -> Draft {
    Draft {
        t,
        seq,
        tab,
        kind: StepKind::Gesture,
        target: gesture.at.fx.is_some().then(|| target.clone()),
        value: None,
        expect_url: None,
        gesture: Some(gesture),
        follows: false,
        delta: None,
        dialogs: Vec::new(),
    }
}

fn wheel_samples(samples: &[WheelSample]) -> Vec<(f64, f64, f64, u8)> {
    samples
        .iter()
        .map(|s| {
            let unit = match s.mode {
                1 => WHEEL_LINE_PX,
                2 => WHEEL_PAGE_PX,
                _ => 1.0,
            };
            let modifiers = [
                (s.alt, MODIFIER_ALT),
                (s.ctrl, MODIFIER_CTRL),
                (s.meta, MODIFIER_META),
                (s.shift, MODIFIER_SHIFT),
            ]
            .iter()
            .filter(|(held, _)| *held)
            .fold(0, |bits, (_, bit)| bits | bit);
            (
                round1(s.dt),
                round1(s.dx * unit),
                round1(s.dy * unit),
                modifiers,
            )
        })
        .collect()
}

fn round1(value: f64) -> f64 {
    (value * 10.0).round() / 10.0
}

fn is_user_navigation(transition: &str) -> bool {
    matches!(
        transition,
        "typed" | "auto_bookmark" | "generated" | "keyword" | "start_page"
    )
}

fn apply_action(drafts: &mut Vec<Draft>, seq: u64, event: &ActionEvent) {
    let target = &event.target;
    match event.kind {
        ActionKind::Click => {
            if !is_text_entry(target) {
                drafts.push(action_draft(event, seq, StepKind::Click, None));
            }
        }
        ActionKind::Input | ActionKind::Change => {
            // The browser fires change on blur, after the Tab or Enter step, repeating the fill's value.
            let repeats_the_fill = event.kind == ActionKind::Change
                && drafts
                    .iter()
                    .rev()
                    .filter(|d| matches!(d.kind, StepKind::Fill | StepKind::Select))
                    .find(|d| d.is_same_field(target))
                    .is_some_and(|d| d.value == event.value);
            if repeats_the_fill {
                return;
            }
            let kind = if target.tag == "select" {
                StepKind::Select
            } else {
                StepKind::Fill
            };
            // Scrolling between keystrokes still types into the same field. A gesture over the
            // field is passed over, never written into.
            let earlier = drafts
                .iter_mut()
                .rev()
                .take_while(|d| {
                    matches!(
                        d.kind,
                        StepKind::Fill | StepKind::Select | StepKind::Gesture
                    )
                })
                .find(|d| d.kind != StepKind::Gesture && d.is_same_field(target));
            match earlier {
                Some(draft) => draft.value = event.value.clone(),
                None => drafts.push(action_draft(event, seq, kind, event.value.clone())),
            }
        }
        ActionKind::Key => {
            let key = event.key.as_deref().unwrap_or("");
            let triggers_click = matches!(target.tag.as_str(), "button" | "a");
            let inserts_newline = key == "Enter" && target.tag == "textarea";
            if !(key == "Enter" && triggers_click) && !inserts_newline {
                drafts.push(action_draft(event, seq, StepKind::Press, event.key.clone()));
            }
        }
        // A submit is the effect of the click or Enter already recorded as a step.
        ActionKind::Submit => {}
    }
}

fn action_draft(event: &ActionEvent, seq: u64, kind: StepKind, value: Option<String>) -> Draft {
    Draft {
        t: event.t,
        seq,
        tab: event.tab,
        kind,
        target: Some(event.target.clone()),
        value,
        expect_url: None,
        gesture: None,
        follows: false,
        delta: None,
        dialogs: Vec::new(),
    }
}

fn is_text_entry(target: &Target) -> bool {
    match target.tag.as_str() {
        "textarea" | "select" => true,
        "input" => !matches!(
            target.input_type.as_deref(),
            Some("button" | "submit" | "reset" | "checkbox" | "radio" | "image" | "file")
        ),
        _ => false,
    }
}

fn drop_tabs_that_only_move_focus(drafts: &mut Vec<Draft>) {
    let mut i = 0;
    while i < drafts.len() {
        let is_tab = drafts[i].kind == StepKind::Press && drafts[i].value.as_deref() == Some("Tab");
        let moves_on = drafts
            .get(i + 1)
            .is_some_and(|d| matches!(d.kind, StepKind::Fill | StepKind::Select | StepKind::Click));
        if is_tab && moves_on && drafts[i].dialogs.is_empty() {
            drafts.remove(i);
        } else {
            i += 1;
        }
    }
}

/// The step each request came from, or none for the page's own background traffic.
///
/// A request is the last step's before it, in its tab when there is one, so one after a
/// slide-to-pay release is the slide's and a popup's first ones are the step that opened it. It
/// counts only when it went out within `CAUSAL_WINDOW_MS` of the user's last action, a scroll
/// included, or within `CHAIN_MS` of the step's previous request to an endpoint the step had not
/// called yet, as a result page follows a slow confirm. A poller repeats its endpoint, so it falls
/// out, and an endpoint seen once in the background is background everywhere, as a beacon that also
/// fires after clicks is.
fn request_steps(drafts: &[Draft], requests: &[&StoredNet]) -> Vec<Option<usize>> {
    let endpoint = |net: &StoredNet| {
        let template = url_template(&net.url);
        let path = template.split('?').next().unwrap_or_default().to_string();
        (net.method.clone(), path)
    };
    let mut last_sent: Vec<Option<f64>> = vec![None; drafts.len()];
    let mut called: Vec<Vec<(String, String)>> = vec![Vec::new(); drafts.len()];
    let mut owners = Vec::with_capacity(requests.len());
    for net in requests {
        let in_tab = |d: &&Draft| d.tab == net.tab;
        let sent_after = |d: &Draft| d.acts_at().is_some_and(|t| t <= net.t);
        let index = drafts
            .iter()
            .rposition(|d| in_tab(&d) && sent_after(d))
            .or_else(|| drafts.iter().rposition(sent_after));
        let active = |d: &Draft| d.t + d.gesture.as_ref().map_or(0.0, |g| g.input.span().1);
        let acted = drafts
            .iter()
            .filter(|d| d.t <= net.t)
            .filter(in_tab)
            .map(active)
            .reduce(f64::max)
            .or_else(|| {
                drafts
                    .iter()
                    .filter(|d| d.t <= net.t)
                    .map(active)
                    .reduce(f64::max)
            });
        let owner = index.filter(|&i| {
            let key = endpoint(net);
            let recent = acted.is_some_and(|t| net.t - t <= CAUSAL_WINDOW_MS);
            let chained =
                last_sent[i].is_some_and(|t| net.t - t <= CHAIN_MS) && !called[i].contains(&key);
            if recent || chained {
                last_sent[i] = Some(net.t);
                called[i].push(key);
            }
            recent || chained
        });
        owners.push(owner);
    }
    let background: Vec<(String, String)> = requests
        .iter()
        .zip(&owners)
        .filter(|(_, owner)| owner.is_none())
        .map(|(net, _)| endpoint(net))
        .collect();
    for (net, owner) in requests.iter().zip(&mut owners) {
        if background.contains(&endpoint(net)) {
            *owner = None;
        }
    }
    owners
}

fn is_significant(net: &StoredNet) -> bool {
    if !API_TYPES.contains(&net.resource_type.as_str())
        || net.tracker
        || noise::is_tracker(&net.url, net.initiator.as_deref(), net.post_data.as_deref())
    {
        return false;
    }
    let Ok(url) = Url::parse(&net.url) else {
        return false;
    };
    let extension = url
        .path()
        .rsplit('/')
        .next()
        .unwrap_or("")
        .rsplit_once('.')
        .map(|(_, e)| e.to_lowercase());
    !extension.is_some_and(|e| STATIC_EXTENSIONS.contains(&e.as_str()))
}

fn at_most_once_steps(drafts: &[Draft], step_api: &[Vec<usize>], api: &[ApiCall]) -> Vec<usize> {
    let mut matches: Vec<(usize, Vec<String>)> = Vec::new();
    for (i, draft) in drafts.iter().enumerate() {
        if !matches!(
            draft.kind,
            StepKind::Click | StepKind::Press | StepKind::Gesture
        ) {
            continue;
        }
        let posts: Vec<&ApiCall> = step_api[i]
            .iter()
            .map(|a| &api[*a])
            .filter(|c| c.method != "GET")
            .collect();
        if posts.is_empty() {
            continue;
        }
        let text = draft.target.as_ref().map_or(String::new(), button_text);
        let text_matches = has_payment_word(&text);
        let paying: Vec<String> = posts
            .iter()
            .filter(|c| text_matches || has_payment_word(&c.url_template))
            .map(|c| format!("{} {}", c.method, c.url_template))
            .collect();
        if !paying.is_empty() {
            matches.push((i, paying));
        }
    }
    let mut distinct: Vec<&String> = Vec::new();
    for (_, posts) in &matches {
        // A step's own window may hold several calls; its last one stands for the step.
        if let Some(post) = posts.last().filter(|p| !distinct.contains(p)) {
            distinct.push(post);
        }
    }
    let mut once: Vec<usize> = if distinct.len() > 1 {
        matches.iter().map(|(i, _)| *i).collect()
    } else {
        matches.last().map(|(i, _)| *i).into_iter().collect()
    };
    // Which of the two sent the request is unclear, so test stops before the click as well.
    let causes: Vec<usize> = once
        .iter()
        .filter(|g| drafts[**g].kind == StepKind::Gesture)
        .filter_map(|g| {
            let gesture = &drafts[*g];
            let click = drafts[..*g].iter().rposition(|d| {
                d.tab == gesture.tab && matches!(d.kind, StepKind::Click | StepKind::Press)
            })?;
            (gesture.t - drafts[click].t <= CAUSE_WINDOW_MS).then_some(click)
        })
        .collect();
    once.extend(causes);
    once.sort_unstable();
    once.dedup();
    once
}

fn button_text(target: &Target) -> String {
    [&target.name, &target.text, &target.label]
        .iter()
        .filter_map(|v| v.as_deref())
        .collect::<Vec<_>>()
        .join(" ")
}

fn has_payment_word(text: &str) -> bool {
    if PAYMENT_WORDS_KO.iter().any(|w| text.contains(w)) {
        return true;
    }
    let lower = text.to_lowercase();
    lower
        .split(|c: char| !c.is_ascii_alphanumeric())
        .any(|word| PAYMENT_WORDS.contains(&word))
}

fn payment_response(calls: &[usize], api: &[ApiCall]) -> Option<Expect> {
    let top_posts: Vec<&ApiCall> = calls
        .iter()
        .map(|a| &api[*a])
        .filter(|c| c.method != "GET" && c.top)
        .collect();
    let call = top_posts
        .iter()
        .rev()
        .find(|c| has_payment_word(&c.url_template))
        .or(top_posts.last())?;
    Some(Expect::Response {
        id: call.id.clone(),
        method: call.method.clone(),
        url: call
            .url_template
            .split('?')
            .next()
            .unwrap_or("")
            .to_string(),
    })
}

fn step_value(
    draft: &Draft,
    inputs: &mut Vec<InputSpec>,
    params: &mut Vec<Param>,
) -> Option<StepValue> {
    let value = draft.value.as_ref()?;
    if !matches!(draft.kind, StepKind::Fill | StepKind::Select) {
        return Some(StepValue::Literal(value.clone()));
    }
    if let Some(key) = value
        .strip_prefix("{{secret:")
        .and_then(|v| v.strip_suffix("}}"))
    {
        if !inputs.iter().any(|i| i.key == key)
            && let Some(spec) = spec_for_key(key)
        {
            let suffix = key.strip_prefix(spec.key).unwrap_or("").replace('.', " ");
            inputs.push(InputSpec {
                key: key.to_string(),
                kind: spec.kind,
                label: format!("{}{suffix}", spec.label),
                when: spec.when,
                storage: spec.storage,
            });
        }
        return Some(StepValue::Secret(key.to_string()));
    }
    let target = draft.target.as_ref()?;
    let name = param_name(target, params);
    let label = [
        &target.label,
        &target.placeholder,
        &target.name_attr,
        &target.id,
    ]
    .iter()
    .find_map(|v| (*v).clone())
    .unwrap_or_else(|| name.clone());
    params.push(Param {
        name: name.clone(),
        label,
        recorded_value: value.clone(),
    });
    Some(StepValue::Param(name))
}

fn param_name(target: &Target, params: &[Param]) -> String {
    let id = target.id.as_deref().filter(|id| !is_generated_id(id));
    let source = [
        target.name_attr.as_deref(),
        id,
        target.label.as_deref(),
        target.placeholder.as_deref(),
    ]
    .into_iter()
    .flatten()
    .next()
    .unwrap_or("field");
    let base: String = source
        .chars()
        .map(|c| if c.is_alphanumeric() { c } else { '_' })
        .collect::<String>()
        .trim_matches('_')
        .to_lowercase();
    let base = if base.is_empty() {
        "field".to_string()
    } else {
        base
    };
    let taken = |n: &str| params.iter().any(|p| p.name == n);
    if !taken(&base) {
        return base;
    }
    (2..)
        .map(|n| format!("{base}_{n}"))
        .find(|n| !taken(n))
        .expect("unbounded range")
}

fn login_block(steps: &[Step]) -> Option<LoginBlock> {
    let is_login =
        |s: &Step| matches!(&s.value, Some(StepValue::Secret(k)) if k.starts_with("login."));
    let first = steps.iter().position(is_login)?;
    let last = steps.iter().rposition(is_login)?;
    let submit = steps[last + 1..]
        .iter()
        .find(|s| matches!(s.kind, StepKind::Click | StepKind::Press))?;
    let post_url = match &submit.expect {
        Some(Expect::Url(url)) => Some(url.clone()),
        _ => None,
    };
    Some(LoginBlock {
        from: steps[first].n,
        to: submit.n,
        post_url,
    })
}

fn locators(target: &Target) -> Vec<String> {
    let u = &target.unique;
    let mut out = Vec::new();
    if let Some(testid) = target.testid.as_deref().filter(|_| u.testid) {
        out.push(format!("loc=css:[data-testid=\"{}\"]", css_string(testid)));
    }
    if let (Some(role), Some(name)) = (
        target.role.as_deref(),
        target.name.as_deref().filter(|_| u.role),
    ) {
        out.extend(role_locator(role, name));
    }
    if let Some(id) = target
        .id
        .as_deref()
        .filter(|id| u.id && !is_generated_id(id))
    {
        out.push(format!("loc=css:[id=\"{}\"]", css_string(id)));
    }
    if let Some(name) = target.name_attr.as_deref().filter(|_| u.name_attr) {
        out.push(format!(
            "loc=css:{}[name=\"{}\"]",
            target.tag,
            css_string(name)
        ));
    }
    if let (Some(role), Some(label)) = (
        target.role.as_deref(),
        target.label.as_deref().filter(|_| u.label),
    ) && target.name.as_deref() != Some(label)
    {
        out.extend(role_locator(role, label));
    }
    if !target.css.is_empty() {
        out.push(format!("loc=css:{}", target.css));
    }
    out.retain(|l| !l.contains("{{"));
    out
}

fn role_locator(role: &str, name: &str) -> Option<String> {
    match (name.contains('\''), name.contains('"')) {
        (false, _) => Some(format!("loc=role:{role}[name='{name}']")),
        (true, false) => Some(format!("loc=role:{role}[name=\"{name}\"]")),
        (true, true) => None,
    }
}

fn css_string(value: &str) -> String {
    value.replace('\\', "\\\\").replace('"', "\\\"")
}

/// Framework-assigned ids change between page loads, so they make brittle locators.
fn is_generated_id(id: &str) -> bool {
    let digits = id.chars().filter(char::is_ascii_digit).count();
    let longest_digit_run = id
        .split(|c: char| !c.is_ascii_digit())
        .map(str::len)
        .max()
        .unwrap_or(0);
    id.contains(':')
        || longest_digit_run >= 3
        || (id.len() >= 8 && digits * 3 >= id.len())
        || [
            "ember",
            "react-",
            "mui-",
            "radix-",
            "headlessui-",
            "__next",
            "_r_",
            "_R_",
            "«r",
            "«R",
        ]
        .iter()
        .any(|p| id.starts_with(p))
}

/// Replaces per-run path segments and all query values with `{}`.
pub fn url_template(raw: &str) -> String {
    let Ok(url) = Url::parse(raw) else {
        return raw.to_string();
    };
    let origin = url.origin().ascii_serialization();
    let path: Vec<String> = url
        .path_segments()
        .into_iter()
        .flatten()
        .map(|segment| {
            if is_opaque_segment(segment) {
                "{}".to_string()
            } else {
                segment.to_string()
            }
        })
        .collect();
    let mut query: Vec<String> = url
        .query_pairs()
        .map(|(k, _)| format!("{k}={{}}"))
        .collect();
    query.dedup();
    let suffix = if query.is_empty() {
        String::new()
    } else {
        format!("?{}", query.join("&"))
    };
    format!("{origin}/{}{suffix}", path.join("/"))
}

fn is_opaque_segment(segment: &str) -> bool {
    let digits = segment.chars().filter(char::is_ascii_digit).count();
    let all_hex = segment.len() >= 16 && segment.chars().all(|c| c.is_ascii_hexdigit() || c == '-');
    // A code such as `2612020SDDH44E140X1`: a third or more digits among letters, no word.
    let coded = segment.len() >= 8
        && digits * 3 >= segment.len()
        && segment.chars().all(|c| c.is_ascii_alphanumeric());
    (!segment.is_empty() && digits == segment.len())
        || all_hex
        || coded
        || segment.contains("{{")
        || segment.contains("%7B%7B")
}

/// JSON type shape with no values.
pub fn json_shape(value: &serde_json::Value) -> serde_json::Value {
    use serde_json::{Value, json};
    match value {
        Value::Null => json!("null"),
        Value::Bool(_) => json!("bool"),
        Value::Number(_) => json!("number"),
        Value::String(_) => json!("string"),
        Value::Array(items) => match items.first() {
            Some(first) => json!([json_shape(first)]),
            None => json!([]),
        },
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(k, v)| (k.clone(), json_shape(v)))
                .collect(),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire::{Anchor, Unique};

    fn meta() -> Meta {
        Meta {
            id: "r1".into(),
            title: "t".into(),
            goal: None,
            start_url: "https://shop.test/login".into(),
            scope: "shop.test".into(),
            created_at: 0.0,
            schema: SCHEMA,
        }
    }

    fn target(css: &str, f: impl FnOnce(&mut Target)) -> Target {
        let mut t = Target {
            tag: "input".into(),
            css: css.into(),
            frame_url: "https://shop.test/".into(),
            ..Default::default()
        };
        f(&mut t);
        t
    }

    fn action(seq: u64, t: f64, kind: ActionKind, target: Target, value: Option<&str>) -> Stored {
        Stored::Action {
            seq,
            event: ActionEvent {
                t,
                tab: 1,
                kind,
                target,
                value: value.map(Into::into),
                key: None,
                hidden: vec![],
            },
        }
    }

    fn button(css: &str, name: &str) -> Target {
        target(css, |t| {
            t.tag = "button".into();
            t.role = Some("button".into());
            t.name = Some(name.into());
            t.unique = Unique {
                role: true,
                css: true,
                ..Default::default()
            };
        })
    }

    fn nav(seq: u64, t: f64, url: &str, transition: &str) -> Stored {
        nav_with(seq, t, url, transition, &[], None)
    }

    fn nav_with(
        seq: u64,
        t: f64,
        url: &str,
        transition: &str,
        qualifiers: &[&str],
        delta: Option<i32>,
    ) -> Stored {
        Stored::Nav {
            seq,
            event: NavEvent {
                t,
                tab: 1,
                url: url.into(),
                transition: transition.into(),
                qualifiers: qualifiers.iter().map(|q| q.to_string()).collect(),
                delta,
            },
        }
    }

    fn net(seq: u64, t: f64, method: &str, url: &str) -> Stored {
        Stored::Net(StoredNet {
            id: format!("n{seq}"),
            seq,
            t,
            tab: 1,
            top: true,
            method: method.into(),
            url: url.into(),
            resource_type: "Fetch".into(),
            req_headers: vec![],
            post_data: None,
            status: Some(200),
            mime: None,
            res_headers: vec![],
            blob: None,
            truncated: false,
            failed: None,
            initiator: None,
            tracker: false,
            req_shape: None,
            res_shape: None,
            deps: vec![],
        })
    }

    #[test]
    fn repeated_input_events_merge_into_one_final_fill() {
        let qty = target("#q", |t| t.name_attr = Some("qty".into()));
        let events = vec![
            action(1, 1.0, ActionKind::Click, qty.clone(), None),
            action(2, 2.0, ActionKind::Input, qty.clone(), Some("1")),
            action(3, 3.0, ActionKind::Input, qty.clone(), Some("12")),
            action(4, 4.0, ActionKind::Change, qty, Some("123")),
        ];
        let flow = derive(&meta(), &events, &[]);
        let kinds: Vec<StepKind> = flow.steps.iter().map(|s| s.kind).collect();
        assert_eq!(kinds, vec![StepKind::Goto, StepKind::Fill]);
        assert_eq!(flow.steps[1].value, Some(StepValue::Param("qty".into())));
        assert_eq!(flow.params[0].recorded_value, "123");
    }

    #[test]
    fn a_framework_id_never_names_a_param() {
        let search = target("#k", |t| {
            t.id = Some("_R_pdav5ubtqamiuumivb_-keyword".into());
            t.label = Some("고객 검색 *".into());
        });
        let events = vec![action(
            1,
            1.0,
            ActionKind::Input,
            search,
            Some("01012345678"),
        )];
        let flow = derive(&meta(), &events, &[]);
        assert_eq!(flow.params[0].name, "고객_검색");
    }

    #[test]
    fn steps_keep_the_recorded_pauses_between_them() {
        let qty = target("#q", |t| t.name_attr = Some("qty".into()));
        let events = vec![
            action(1, 1500.0, ActionKind::Input, qty.clone(), Some("1")),
            action(2, 2500.0, ActionKind::Input, qty, Some("12")),
            action(3, 4000.0, ActionKind::Click, button("#go", "Next"), None),
        ];
        let flow = derive(&meta(), &events, &[]);
        let gaps: Vec<u64> = flow.steps.iter().map(|s| s.gap_ms).collect();
        assert_eq!(
            gaps,
            vec![0, 1500, 2500],
            "the start page counts from the recording's start, a merged fill from its first keystroke"
        );
    }

    #[test]
    fn navigation_attaches_to_its_causing_click_as_expect() {
        let events = vec![
            action(1, 1.0, ActionKind::Click, button("#go", "Next"), None),
            nav(2, 2.0, "https://shop.test/a?x=1", "form_submit"),
            nav(3, 3.0, "https://shop.test/b/123?x=1", "link"),
        ];
        let flow = derive(&meta(), &events, &[]);
        assert_eq!(flow.steps.len(), 2);
        assert_eq!(
            flow.steps[1].expect,
            Some(Expect::Url("https://shop.test/b/{}".into()))
        );
    }

    #[test]
    fn navigation_no_step_explains_becomes_one_following_goto() {
        let events = vec![
            nav(1, 1.0, "https://shop.test/a", "link"),
            nav(2, 1.5, "https://shop.test/a?tab=2", "history"),
            nav(3, 2.0, "https://shop.test/a?tab=2", "link"),
            action(4, 3.0, ActionKind::Click, button("#go", "Next"), None),
            nav(5, 4.0, "https://shop.test/done", "link"),
        ];
        let flow = derive(&meta(), &events, &[]);
        let gotos: Vec<(Option<&StepValue>, bool)> = flow
            .steps
            .iter()
            .filter(|s| s.kind == StepKind::Goto)
            .map(|s| (s.value.as_ref(), s.follows))
            .collect();
        assert_eq!(
            gotos,
            vec![
                (
                    Some(&StepValue::Literal("https://shop.test/login".into())),
                    false
                ),
                (
                    Some(&StepValue::Literal("https://shop.test/a?tab=2".into())),
                    true
                ),
            ]
        );
        assert_eq!(
            flow.steps.last().unwrap().expect,
            Some(Expect::Url("https://shop.test/done".into()))
        );
    }

    #[test]
    fn typed_navigation_becomes_goto_and_start_url_is_not_duplicated() {
        let events = vec![
            nav(1, 1.0, "https://shop.test/login", "typed"),
            nav(2, 2.0, "https://shop.test/x", "typed"),
        ];
        let flow = derive(&meta(), &events, &[]);
        assert_eq!(
            flow.steps
                .iter()
                .filter(|s| s.kind == StepKind::Goto)
                .count(),
            2
        );
        assert_eq!(
            flow.steps[1].value,
            Some(StepValue::Literal("https://shop.test/x".into()))
        );
    }

    #[test]
    fn back_after_a_link_is_a_traverse_and_keeps_the_links_expect() {
        let events = vec![
            action(1, 1.0, ActionKind::Click, button("#go", "Next"), None),
            nav(2, 1.2, "https://shop.test/b", "link"),
            nav_with(
                3,
                1.5,
                "https://shop.test/login",
                "typed",
                &["forward_back"],
                Some(-1),
            ),
        ];
        let flow = derive(&meta(), &events, &[]);
        let kinds: Vec<StepKind> = flow.steps.iter().map(|s| s.kind).collect();
        assert_eq!(kinds, [StepKind::Goto, StepKind::Click, StepKind::Traverse]);
        assert_eq!(
            flow.steps[1].expect,
            Some(Expect::Url("https://shop.test/b".into()))
        );
        let back = &flow.steps[2];
        assert_eq!(
            (back.value.as_ref(), back.delta, back.follows),
            (
                Some(&StepValue::Literal("https://shop.test/login".into())),
                Some(-1),
                false
            )
        );
    }

    #[test]
    fn a_sites_own_back_button_is_its_click_and_a_late_back_is_the_users() {
        let back = |seq, t| {
            nav_with(
                seq,
                t,
                "https://shop.test/a",
                "link",
                &["forward_back"],
                Some(-1),
            )
        };
        let flow = derive(
            &meta(),
            &[
                action(1, 1.0, ActionKind::Click, button("#back", "뒤로"), None),
                back(2, 1.3),
            ],
            &[],
        );
        assert_eq!(flow.steps.len(), 2);
        assert_eq!(
            flow.steps[1].expect,
            Some(Expect::Url("https://shop.test/a".into()))
        );
        let flow = derive(
            &meta(),
            &[
                action(1, 1.0, ActionKind::Click, button("#tab", "Tab"), None),
                back(2, 4000.0),
            ],
            &[],
        );
        assert_eq!(flow.steps.last().unwrap().kind, StepKind::Traverse);
    }

    #[test]
    fn a_redirect_after_a_page_load_is_part_of_it() {
        let events = vec![
            nav(1, 1.0, "https://shop.test/x", "typed"),
            nav_with(
                2,
                1.1,
                "https://shop.test/y",
                "link",
                &["client_redirect"],
                Some(0),
            ),
            nav_with(
                3,
                2.0,
                "https://shop.test/login",
                "typed",
                &["forward_back"],
                Some(-1),
            ),
            nav_with(
                4,
                2.1,
                "https://shop.test/z",
                "link",
                &["server_redirect"],
                Some(0),
            ),
        ];
        let flow = derive(&meta(), &events, &[]);
        let kinds: Vec<StepKind> = flow.steps.iter().map(|s| s.kind).collect();
        assert_eq!(kinds, [StepKind::Goto, StepKind::Goto, StepKind::Traverse]);
    }

    #[test]
    fn analytics_and_static_calls_are_not_api() {
        let events = vec![
            net(1, 1.0, "POST", "https://www.google-analytics.com/g/collect"),
            net(2, 1.0, "GET", "https://shop.test/app.js"),
            net(3, 1.0, "POST", "https://shop.test/api/cart"),
        ];
        let flow = derive(&meta(), &events, &[]);
        let ids: Vec<&str> = flow.api.iter().map(|a| a.id.as_str()).collect();
        assert_eq!(ids, vec!["n3"]);
    }

    #[test]
    fn a_self_hosted_session_replay_is_not_api() {
        let events = vec![
            action(1, 1.0, ActionKind::Click, button("#pay", "결제하기"), None),
            net(2, 1.5, "POST", "https://shop.test/api/payments"),
            net(
                3,
                2.0,
                "POST",
                "https://openreplay.shop.test/ingest/v1/web/i",
            ),
        ];
        let flow = derive(&meta(), &events, &[]);
        let ids: Vec<&str> = flow.api.iter().map(|a| a.id.as_str()).collect();
        assert_eq!(ids, vec!["n2"]);
        assert!(flow.steps[1].at_most_once);
    }

    #[test]
    fn requests_long_after_the_last_action_are_background() {
        let events = vec![
            action(
                1,
                1000.0,
                ActionKind::Click,
                button("#pay", "결제하기"),
                None,
            ),
            net(2, 1500.0, "POST", "https://shop.test/api/payments"),
            // Polled on a timer: once outside the window, every call to it is background.
            net(3, 2000.0, "POST", "https://shop.test/api/heartbeat"),
            net(4, 30_000.0, "POST", "https://shop.test/api/heartbeat"),
            net(5, 40_000.0, "POST", "https://shop.test/api/order/log"),
        ];
        let flow = derive(&meta(), &events, &[]);
        let steps: Vec<(&str, Option<u32>)> =
            flow.api.iter().map(|a| (a.id.as_str(), a.step)).collect();
        assert_eq!(
            steps,
            vec![("n2", Some(2)), ("n3", None), ("n4", None), ("n5", None)]
        );
        assert_eq!(flow.steps[1].api, vec!["n2"]);
    }

    #[test]
    fn a_new_endpoint_chained_on_the_steps_last_request_stays_with_it() {
        let events = vec![
            action(
                1,
                1000.0,
                ActionKind::Click,
                button("#pay", "결제하기"),
                None,
            ),
            net(2, 1500.0, "POST", "https://shop.test/api/payments"),
            net(
                3,
                10_800.0,
                "POST",
                "https://shop.test/api/payments/1/confirm",
            ),
            // Past the window, but it follows the confirm, and the step has not called it yet.
            net(4, 12_000.0, "GET", "https://shop.test/api/orders/1"),
        ];
        let flow = derive(&meta(), &events, &[]);
        let steps: Vec<Option<u32>> = flow.api.iter().map(|a| a.step).collect();
        assert_eq!(steps, vec![Some(2), Some(2), Some(2)]);
    }

    #[test]
    fn a_scroll_keeps_the_requests_it_loads_on_the_click_before_it() {
        let events = vec![
            action(1, 1000.0, ActionKind::Click, button("#list", "목록"), None),
            wheel_over(2, 20_000.0, button("#list", "목록"), false),
            net(3, 20_200.0, "GET", "https://shop.test/api/items?page=2"),
        ];
        let flow = derive(&meta(), &events, &[]);
        assert_eq!(flow.api[0].step, Some(2));
    }

    #[test]
    fn only_the_last_payment_click_is_at_most_once_when_posts_repeat() {
        let events = vec![
            action(1, 1.0, ActionKind::Click, button("#a", "결제하기"), None),
            net(2, 1.5, "POST", "https://shop.test/api/charge"),
            action(3, 2.0, ActionKind::Click, button("#b", "결제하기"), None),
            net(4, 2.5, "POST", "https://shop.test/api/charge"),
        ];
        let flow = derive(&meta(), &events, &[]);
        let once: Vec<u32> = flow
            .steps
            .iter()
            .filter(|s| s.at_most_once)
            .map(|s| s.n)
            .collect();
        assert_eq!(once, vec![3]);
    }

    #[test]
    fn distinct_payment_posts_are_all_at_most_once() {
        let events = vec![
            action(1, 1.0, ActionKind::Click, button("#a", "Next"), None),
            net(2, 1.5, "POST", "https://shop.test/api/order"),
            action(3, 2.0, ActionKind::Click, button("#b", "Confirm"), None),
            net(4, 2.5, "POST", "https://shop.test/api/payments"),
        ];
        let flow = derive(&meta(), &events, &[]);
        let once: Vec<u32> = flow
            .steps
            .iter()
            .filter(|s| s.at_most_once)
            .map(|s| s.n)
            .collect();
        assert_eq!(once, vec![2, 3]);
    }

    #[test]
    fn payment_words_need_a_non_get_request_and_real_word_boundaries() {
        let events = vec![
            action(
                1,
                1.0,
                ActionKind::Click,
                button("#a", "결제 내역 보기"),
                None,
            ),
            net(2, 1.5, "GET", "https://shop.test/api/history"),
            action(3, 2.0, ActionKind::Click, button("#b", "Save"), None),
            net(4, 2.5, "POST", "https://shop.test/api/payload/border"),
        ];
        let flow = derive(&meta(), &events, &[]);
        assert!(flow.steps.iter().all(|s| !s.at_most_once));
    }

    #[test]
    fn payment_expect_is_the_top_frame_post_response() {
        let mut iframe = net(2, 1.2, "POST", "https://pg.test/tokenize");
        if let Stored::Net(n) = &mut iframe {
            n.top = false;
        }
        let events = vec![
            action(1, 1.0, ActionKind::Click, button("#pay", "Pay"), None),
            iframe,
            net(3, 1.4, "POST", "https://shop.test/api/charge?x=1"),
        ];
        let flow = derive(&meta(), &events, &[]);
        let step = &flow.steps[1];
        assert!(step.at_most_once);
        assert_eq!(step.api, vec!["n2", "n3"]);
        assert_eq!(
            step.expect,
            Some(Expect::Response {
                id: "n3".into(),
                method: "POST".into(),
                url: "https://shop.test/api/charge".into()
            })
        );
    }

    #[test]
    fn locators_rank_stable_candidates_and_reject_generated_ids() {
        let t = target("div > input", |t| {
            t.testid = Some("email".into());
            t.role = Some("textbox".into());
            t.name = Some("Email".into());
            t.id = Some("input-8123".into());
            t.name_attr = Some("email".into());
            t.unique = Unique {
                testid: true,
                role: true,
                id: true,
                name_attr: true,
                label: false,
                css: true,
            };
        });
        assert_eq!(
            locators(&t),
            vec![
                "loc=css:[data-testid=\"email\"]",
                "loc=role:textbox[name='Email']",
                "loc=css:input[name=\"email\"]",
                "loc=css:div > input",
            ]
        );
        for generated in [
            ":r1:",
            "ember123",
            "input-8123",
            "a1b2c3d4e5",
            "react-select-2",
            "_R_pdav5ubtqamiuumivb_-keyword",
        ] {
            assert!(is_generated_id(generated), "{generated}");
        }
        for stable in ["login-email", "cardNumber", "step2"] {
            assert!(!is_generated_id(stable), "{stable}");
        }
    }

    #[test]
    fn non_unique_candidates_are_skipped() {
        let t = target("form input", |t| {
            t.role = Some("textbox".into());
            t.name = Some("Email".into());
            t.name_attr = Some("email".into());
            t.unique.name_attr = true;
        });
        assert_eq!(
            locators(&t),
            vec!["loc=css:input[name=\"email\"]", "loc=css:form input"]
        );
    }

    #[test]
    fn login_block_spans_first_login_fill_through_submit() {
        let email = target("#e", |t| t.name_attr = Some("email".into()));
        let pw = target("#p", |t| t.name_attr = Some("password".into()));
        let events = vec![
            action(
                1,
                1.0,
                ActionKind::Input,
                email,
                Some("{{secret:login.username}}"),
            ),
            action(
                2,
                2.0,
                ActionKind::Input,
                pw,
                Some("{{secret:login.password}}"),
            ),
            action(3, 3.0, ActionKind::Click, button("#l", "Login"), None),
            nav(4, 4.0, "https://shop.test/checkout", "link"),
        ];
        let flow = derive(&meta(), &events, &[]);
        assert_eq!(
            flow.login,
            Some(LoginBlock {
                from: 2,
                to: 4,
                post_url: Some("https://shop.test/checkout".into())
            })
        );
        assert_eq!(
            flow.inputs
                .iter()
                .map(|i| i.key.as_str())
                .collect::<Vec<_>>(),
            vec!["login.username", "login.password"]
        );
    }

    #[test]
    fn split_card_fields_keep_their_own_input() {
        let a = target("#c1", |t| t.name_attr = Some("card1".into()));
        let b = target("#c2", |t| t.name_attr = Some("card2".into()));
        let events = vec![
            action(1, 1.0, ActionKind::Input, a, Some("{{secret:card.number}}")),
            action(
                2,
                2.0,
                ActionKind::Input,
                b,
                Some("{{secret:card.number.2}}"),
            ),
        ];
        let flow = derive(&meta(), &events, &[]);
        assert_eq!(flow.inputs.len(), 2);
        assert_eq!(flow.inputs[1].label, "카드번호 2");
    }

    #[test]
    fn change_after_tab_does_not_repeat_the_fill() {
        let qty = target("#q", |t| t.name_attr = Some("qty".into()));
        let mut tab = action(2, 2.0, ActionKind::Key, qty.clone(), None);
        if let Stored::Action { event, .. } = &mut tab {
            event.key = Some("Tab".into());
        }
        let flow = derive(
            &meta(),
            &[
                action(1, 1.0, ActionKind::Input, qty.clone(), Some("3")),
                tab,
                action(3, 3.0, ActionKind::Change, qty, Some("3")),
            ],
            &[],
        );
        assert_eq!(flow.params.len(), 1);
        let fills = flow
            .steps
            .iter()
            .filter(|s| s.kind == StepKind::Fill)
            .count();
        assert_eq!(fills, 1);
    }

    #[test]
    fn tab_is_dropped_only_when_it_just_moves_focus() {
        let field = target("#a", |t| t.name_attr = Some("a".into()));
        let mut tab = action(2, 2.0, ActionKind::Key, field.clone(), None);
        if let Stored::Action { event, .. } = &mut tab {
            event.key = Some("Tab".into());
        }
        let events = vec![
            action(1, 1.0, ActionKind::Input, field.clone(), Some("x")),
            tab,
            action(3, 3.0, ActionKind::Click, button("#b", "Go"), None),
        ];
        let flow = derive(&meta(), &events, &[]);
        assert!(flow.steps.iter().all(|s| s.kind != StepKind::Press));
    }

    fn drag(seq: u64, t: f64, css: &str) -> Stored {
        Stored::Drag {
            seq,
            event: crate::wire::DragGesture {
                t,
                tab: 1,
                target: target(css, |_| {}),
                at: Anchor {
                    x: 10.0,
                    y: 20.0,
                    fx: Some(0.5),
                    fy: Some(0.5),
                },
                samples: vec![crate::wire::PointerSample {
                    dt: 120.0,
                    x: 90.0,
                    y: 0.0,
                }],
            },
        }
    }

    #[test]
    fn gestures_never_take_a_clicks_request_navigation_or_shot() {
        let events = vec![
            action(1, 1.0, ActionKind::Click, button("#pay", "결제하기"), None),
            drag(2, 1.2, ".slider"),
            net(3, 1.5, "POST", "https://shop.test/api/charge"),
            nav(4, 1.8, "https://shop.test/done", "link"),
        ];
        let flow = derive(&meta(), &events, &[5]);
        let kinds: Vec<StepKind> = flow.steps.iter().map(|s| s.kind).collect();
        assert_eq!(
            kinds,
            vec![StepKind::Goto, StepKind::Click, StepKind::Gesture]
        );
        let pay = &flow.steps[1];
        assert!(
            pay.at_most_once,
            "the POST during the drag still belongs to the click"
        );
        assert_eq!(pay.api, vec!["n3"]);
        assert_eq!(
            pay.expect,
            Some(Expect::Url("https://shop.test/done".into()))
        );
        assert_eq!(pay.shot, Some(5));
        let gesture = &flow.steps[2];
        assert!(gesture.api.is_empty() && gesture.shot.is_none() && !gesture.at_most_once);
        assert_eq!(
            gesture.gesture.as_ref().map(|g| &g.input),
            Some(&GestureInput::Drag(vec![(120.0, 90.0, 0.0)]))
        );
    }

    #[test]
    fn a_gesture_between_keystrokes_keeps_one_fill() {
        let qty = target("#q", |t| t.name_attr = Some("qty".into()));
        let events = vec![
            action(1, 1.0, ActionKind::Input, qty.clone(), Some("1")),
            drag(2, 2.0, ".list"),
            action(3, 3.0, ActionKind::Input, qty, Some("12")),
        ];
        let flow = derive(&meta(), &events, &[]);
        let kinds: Vec<StepKind> = flow.steps.iter().map(|s| s.kind).collect();
        assert_eq!(
            kinds,
            vec![StepKind::Goto, StepKind::Fill, StepKind::Gesture]
        );
        assert_eq!(flow.params[0].recorded_value, "12");
    }

    #[test]
    fn a_gesture_in_a_frame_plays_at_its_point_without_locators() {
        let mut framed = drag(1, 1.0, ".map");
        if let Stored::Drag { event, .. } = &mut framed {
            event.at.fx = None;
            event.at.fy = None;
        }
        let flow = derive(&meta(), &[framed], &[]);
        assert!(flow.steps[1].locators.is_empty());
    }

    #[test]
    fn only_an_emulated_viewport_is_replayed() {
        let viewport = |seq: u64, t: f64, width: u32, screen_width: u32| Stored::Viewport {
            seq,
            event: crate::wire::ViewportEvent {
                t,
                tab: 1,
                width,
                height: 800,
                screen_width,
                screen_height: if width == screen_width { 800 } else { 1117 },
                dpr: 2.0,
                touch: 0,
                mobile: None,
                user_agent: None,
            },
        };
        let click = action(3, 3.0, ActionKind::Click, button("#go", "Go"), None);
        let plain = derive(&meta(), &[viewport(1, 1.0, 1200, 1728), click.clone()], &[]);
        assert_eq!(plain.viewport, None);
        let flow = derive(
            &meta(),
            &[
                viewport(1, 1.0, 1200, 1728),
                viewport(2, 2.0, 768, 768),
                click,
            ],
            &[],
        );
        let v = flow
            .viewport
            .expect("DevTools was emulating when the user clicked");
        assert_eq!((v.width, v.height, v.mobile), (768, 800, false));
    }

    #[test]
    fn touch_alone_is_desktop_layout_and_mobile_follows_the_device_type() {
        let viewport = |mobile: Option<bool>, user_agent: Option<&str>| Stored::Viewport {
            seq: 1,
            event: crate::wire::ViewportEvent {
                t: 1.0,
                tab: 1,
                width: 800,
                height: 600,
                screen_width: 800,
                screen_height: 600,
                dpr: 1.0,
                touch: 1,
                mobile,
                user_agent: user_agent.map(Into::into),
            },
        };
        let click = action(2, 2.0, ActionKind::Click, button("#go", "Go"), None);
        let mobile = |events: &[Stored]| derive(&meta(), events, &[]).viewport.map(|v| v.mobile);
        assert_eq!(mobile(&[viewport(None, None), click.clone()]), Some(false));
        assert_eq!(
            mobile(&[viewport(Some(false), Some("X Mobile Y")), click.clone()]),
            Some(false)
        );
        assert_eq!(
            mobile(&[viewport(None, Some("X Mobile Y")), click.clone()]),
            Some(true)
        );
        assert_eq!(mobile(&[viewport(Some(true), None), click]), Some(true));
    }

    #[test]
    fn a_slide_to_pay_release_takes_its_payment_and_test_stops_before_it() {
        let events = vec![
            drag(1, 1000.0, ".slide-to-pay"),
            net(2, 1150.0, "POST", "https://shop.test/api/payments"),
            action(
                3,
                5000.0,
                ActionKind::Click,
                button("#save", "Save receipt"),
                None,
            ),
            net(4, 5050.0, "POST", "https://shop.test/api/preferences"),
        ];
        let flow = derive(&meta(), &events, &[]);
        let slide = &flow.steps[1];
        assert_eq!(slide.kind, StepKind::Gesture);
        assert_eq!(slide.api, vec!["n2"]);
        assert!(slide.at_most_once);
        assert!(
            matches!(&slide.expect, Some(Expect::Response { url, .. }) if url.ends_with("/api/payments"))
        );
        assert!(!flow.steps[2].at_most_once);
        assert_eq!(crate::compile::test_stop_step(&flow), Some(2));
    }

    #[test]
    fn a_click_just_before_a_paying_slide_is_at_most_once_too() {
        let flow = |click_t: f64| {
            let events = vec![
                action(
                    1,
                    click_t,
                    ActionKind::Click,
                    button("#agree", "Agree"),
                    None,
                ),
                drag(2, 3000.0, ".slide"),
                net(3, 3200.0, "POST", "https://shop.test/api/payments"),
            ];
            derive(&meta(), &events, &[])
        };
        let close = flow(2500.0);
        assert!(close.steps[1].at_most_once && close.steps[2].at_most_once);
        assert_eq!(crate::compile::test_stop_step(&close), Some(2));
        let apart = flow(1000.0);
        assert!(!apart.steps[1].at_most_once && apart.steps[2].at_most_once);
    }

    #[test]
    fn a_wheel_never_takes_a_request() {
        let events = vec![
            action(
                1,
                1000.0,
                ActionKind::Click,
                button("#pay", "결제하기"),
                None,
            ),
            wheel_over(2, 1100.0, button(".list", "List"), false),
            net(3, 1500.0, "POST", "https://shop.test/api/charge"),
        ];
        let flow = derive(&meta(), &events, &[]);
        assert_eq!(flow.steps[1].api, vec!["n3"]);
        assert!(flow.steps[1].at_most_once && !flow.steps[2].at_most_once);
    }

    fn dialog(seq: u64, t: f64, kind: &str, message: &str, accept: bool) -> Stored {
        Stored::Dialog {
            seq,
            event: DialogEvent {
                t,
                tab: 1,
                kind: kind.into(),
                message: message.into(),
                accept,
                text: None,
            },
        }
    }

    #[test]
    fn dialogs_belong_to_the_step_that_opened_them_in_order() {
        let events = vec![
            action(1, 1000.0, ActionKind::Click, button("#save", "저장"), None),
            wheel_over(2, 1100.0, button(".list", "List"), false),
            dialog(3, 1200.0, "confirm", "저장하시겠습니까?", true),
            dialog(4, 2500.0, "alert", "저장되었습니다", true),
            action(5, 3000.0, ActionKind::Click, button("#back", "목록"), None),
            dialog(6, 3100.0, "confirm", "나가시겠습니까?", false),
        ];
        let flow = derive(&meta(), &events, &[]);
        let answers = |n: usize| -> Vec<(String, bool)> {
            flow.steps[n]
                .dialogs
                .iter()
                .map(|d| (d.message.clone(), d.accept))
                .collect()
        };
        assert_eq!(
            answers(1),
            vec![
                ("저장하시겠습니까?".into(), true),
                ("저장되었습니다".into(), true)
            ]
        );
        assert!(answers(2).is_empty());
        assert_eq!(answers(3), vec![("나가시겠습니까?".into(), false)]);
    }

    fn wheel_over(seq: u64, t: f64, target: Target, modified: bool) -> Stored {
        Stored::Wheel {
            seq,
            event: crate::wire::WheelGesture {
                t,
                tab: 1,
                target,
                at: Some(Anchor {
                    x: 10.0,
                    y: 20.0,
                    fx: Some(0.5),
                    fy: Some(0.5),
                }),
                samples: vec![WheelSample {
                    dt: 0.0,
                    dx: 0.0,
                    dy: 40.0,
                    wdx: None,
                    wdy: None,
                    mode: 0,
                    shift: false,
                    ctrl: false,
                    alt: modified,
                    meta: modified,
                    cancelable: true,
                }],
            },
        }
    }

    #[test]
    fn typing_after_a_wheel_over_the_field_is_a_fill() {
        let qty = target("#q", |t| t.name_attr = Some("qty".into()));
        let flow = derive(
            &meta(),
            &[
                wheel_over(1, 1.0, qty.clone(), true),
                action(2, 2.0, ActionKind::Input, qty.clone(), Some("5")),
            ],
            &[],
        );
        let kinds: Vec<StepKind> = flow.steps.iter().map(|s| s.kind).collect();
        assert_eq!(
            kinds,
            vec![StepKind::Goto, StepKind::Gesture, StepKind::Fill]
        );
        assert_eq!(flow.params[0].recorded_value, "5");
        assert_eq!(
            flow.steps[1].gesture.as_ref().map(|g| &g.input),
            Some(&GestureInput::Wheel(vec![(0.0, 0.0, 40.0, 5)])),
            "Alt and Meta are CDP bits 1 and 4"
        );

        let flow = derive(
            &meta(),
            &[
                action(1, 1.0, ActionKind::Input, qty.clone(), Some("1")),
                wheel_over(2, 2.0, qty.clone(), false),
                action(3, 3.0, ActionKind::Input, qty, Some("12")),
            ],
            &[],
        );
        let kinds: Vec<StepKind> = flow.steps.iter().map(|s| s.kind).collect();
        assert_eq!(
            kinds,
            vec![StepKind::Goto, StepKind::Fill, StepKind::Gesture]
        );
        assert_eq!(flow.params[0].recorded_value, "12");
    }

    #[test]
    fn shapes_hold_no_values() {
        let shape = json_shape(&serde_json::json!({"a": "secret", "b": [{"c": 1}], "d": null}));
        assert_eq!(
            shape,
            serde_json::json!({"a": "string", "b": [{"c": "number"}], "d": "null"})
        );
    }

    #[test]
    fn templates_mask_ids_and_query_values() {
        assert_eq!(
            url_template("https://a.test/o/123/x?k=v&z=1"),
            "https://a.test/o/{}/x?k={}&z={}"
        );
        assert_eq!(
            url_template("https://a.test/ko/tickets/2612020SDDH44E140X1"),
            "https://a.test/ko/tickets/{}"
        );
        assert_eq!(
            url_template("https://a.test/v2/orders/new"),
            "https://a.test/v2/orders/new"
        );
    }
}
