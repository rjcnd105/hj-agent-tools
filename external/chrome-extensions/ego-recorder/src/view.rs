//! What people and agents read about a recording: list, prompt, and compact `show` text.

use crate::compile::test_stop_step;
use crate::flow::*;
use crate::keychain::{self, Vault};
use crate::runner::{self, Ledger, RunStatus};
use crate::store::{Store, now_ms, write_private};
use crate::wire::{Effect, InputField, RecordingSummary, RunState};
use anyhow::{Context, Result, bail};
use std::collections::HashSet;
use std::fmt::Write;
use std::fs;
use std::path::PathBuf;

const PROMPT_BUDGET: usize = 1200;

pub fn slug(meta: &Meta) -> String {
    let scope: String = meta
        .scope
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    let start = meta.id.len().saturating_sub(4);
    format!("{scope}-{}", &meta.id[start..])
}

/// What the popup's copy button copies. Once a script is linked, it asks for changes to that file.
pub fn prompt(store: &Store, meta: &Meta) -> Result<String> {
    let id = &meta.id;
    let linked = runner::linked_script(store, id)?;
    let gone = match runner::broken_link(store, id)? {
        Some(path) => format!(
            "The script linked before, {}, is gone or no longer this recording's; compiling links the new one.\n",
            path.display()
        ),
        None => String::new(),
    };
    let ledger = runner::recording_ledger(store, meta, linked.as_deref())?;
    let last_run = match run_state(&ledger) {
        Some(run) if !run.running && run.status != RunStatus::Ok => {
            format!("Last run: {}. Its output: {}\n", status_text(&run), run.log)
        }
        _ => String::new(),
    };
    let render = |goal: &str| match &linked {
        None => {
            let slug = slug(meta);
            format!(
                "Build the automation from ego-rec recording {id}. Goal: {goal}.\n\
                 1. ego-rec compile {id} -o automations/{slug}.mjs\n\
                 2. Change only TODOs. For detail: ego-rec show {id} --step N [--net]\n\
                 3. Verify: ego-rec test automations/{slug}.mjs (stops before payment)\n\
                 Compiling links the script to the recording: the extension's run button runs it, and `ego-rec list` shows it.\n\
                 {gone}{last_run}\
                 Never read recording files directly. Never run `ego-rec run` unless the user asks: it makes the real payment. Secrets resolve at runtime; you don't need them.\n"
            )
        }
        Some(script) => {
            let script = script.display();
            format!(
                "Update the automation linked to ego-rec recording {id}. Goal: {goal}.\n\
                 The linked script is {script}; the extension's run button runs it.\n\
                 1. Edit that file in place. For detail: ego-rec show {id} --step N [--net]\n\
                 2. Verify: ego-rec test {script} (stops before payment)\n\
                 `ego-rec compile {id} -o {script}` regenerates it from the recording and drops the edits.\n\
                 {last_run}\
                 Never read recording files directly. Never run `ego-rec run` unless the user asks: it makes the real payment. Secrets resolve at runtime; you don't need them.\n"
            )
        }
    };
    let goal = meta
        .goal
        .as_deref()
        .unwrap_or("replay the recording")
        .replace('\n', " ");
    let room = PROMPT_BUDGET.saturating_sub(render("").len());
    let cut = (0..=room.min(goal.len()))
        .rev()
        .find(|i| goal.is_char_boundary(*i))
        .unwrap_or(0);
    Ok(render(&goal[..cut]))
}

fn effect(flow: &Flow) -> Effect {
    if flow.steps.iter().any(|s| s.at_most_once) {
        Effect::Pays
    } else if test_stop_step(flow).is_some() {
        Effect::Changes
    } else {
        Effect::None
    }
}

fn run_state(ledger: &Ledger) -> Option<RunState> {
    let running = ledger.running();
    // A run holds its lock a moment before it writes `started`.
    let (t, status) = ledger
        .last_entry()
        .or(running.then(|| (now_ms(), RunStatus::Started)))?;
    Some(RunState {
        status,
        running,
        t,
        note: (status != RunStatus::Ok).then(|| ledger.note()).flatten(),
        log: ledger.log.display().to_string(),
    })
}

fn status_text(run: &RunState) -> &'static str {
    match (run.status, run.running) {
        (_, true) => "running",
        (RunStatus::Started, false) => "cut off, payment outcome unknown",
        (RunStatus::Unknown, false) => "payment outcome unknown",
        (RunStatus::Failed, false) => "failed",
        (RunStatus::Ok, false) => "ok",
    }
}

pub fn input_fields(flow: &Flow, vault: &dyn Vault) -> Result<Vec<InputField>> {
    flow.inputs
        .iter()
        .map(|input| {
            let once = keychain::has_once(vault, &flow.scope, &input.key)?;
            let saved = input.storage == Storage::Keychain
                && keychain::has_saved(vault, &flow.scope, &input.key)?;
            Ok(InputField {
                key: input.key.clone(),
                kind: input.kind,
                label: input.label.clone(),
                storage: input.storage,
                present: once || saved,
            })
        })
        .collect()
}

pub fn summaries(store: &Store, vault: &dyn Vault) -> Result<Vec<RecordingSummary>> {
    let mut items = Vec::new();
    for id in store.ids()? {
        let meta = store.meta(&id)?;
        let recording = store.is_recording(&id)?;
        let flow = if recording {
            None
        } else {
            Some(store.flow(&id)?)
        };
        let inputs = flow
            .as_ref()
            .map_or(Ok(Vec::new()), |f| input_fields(f, vault))?;
        let (script, run) = if recording {
            (None, None)
        } else {
            let linked = runner::linked_script(store, &id)?;
            let ledger = runner::recording_ledger(store, &meta, linked.as_deref())?;
            (linked.map(|p| p.display().to_string()), run_state(&ledger))
        };
        items.push(RecordingSummary {
            id,
            title: meta.title,
            site: site(&meta.scope),
            scope: meta.scope,
            created_at: meta.created_at,
            steps: flow.as_ref().map_or(0, |f| f.steps.len() as u32),
            recording,
            inputs,
            script,
            effect: flow.as_ref().map_or(Effect::None, effect),
            run,
        });
    }
    Ok(items)
}

/// The registrable domain that groups a host's recordings, so `local.shop.com` and
/// `www.shop.com` share `shop.com`. An IP address or a bare name such as `localhost` has none.
pub fn site(scope: &str) -> String {
    let unbracketed = scope.trim_start_matches('[').trim_end_matches(']');
    if unbracketed.parse::<std::net::IpAddr>().is_ok() {
        return scope.to_string();
    }
    psl::domain_str(scope).unwrap_or(scope).to_string()
}

pub fn delete(store: &Store, vault: &dyn Vault, rec: &str) -> Result<()> {
    let dir = store.existing_dir(rec)?;
    if store.is_recording(rec)? {
        bail!("recording {rec} is still running");
    }
    let flow = store.flow(rec)?;
    let mut in_use: HashSet<String> = HashSet::new();
    for other in store.ids()?.iter().filter(|id| *id != rec) {
        if store.is_recording(other)? {
            continue;
        }
        if let Ok(other_flow) = store.flow(other)
            && other_flow.scope == flow.scope
        {
            in_use.extend(other_flow.inputs.into_iter().map(|i| i.key));
        }
    }
    for input in flow.inputs.iter().filter(|i| !in_use.contains(&i.key)) {
        keychain::forget(vault, &flow.scope, &input.key)?;
    }
    Ok(fs::remove_dir_all(dir)?)
}

/// `meta.json` holds the name. `flow.json` copies it, so it is dropped and rebuilt on next read.
pub fn rename(store: &Store, rec: &str, title: &str) -> Result<()> {
    let dir = store.existing_dir(rec)?;
    if store.is_recording(rec)? {
        bail!("recording {rec} is still running");
    }
    let title = title.split_whitespace().collect::<Vec<_>>().join(" ");
    if title.is_empty() {
        bail!("a recording's name can't be empty");
    }
    let mut meta = store.meta(rec)?;
    meta.title = title;
    write_private(&dir.join("meta.json"), &serde_json::to_vec_pretty(&meta)?)?;
    match fs::remove_file(dir.join("flow.json")) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error.into()),
        _ => Ok(()),
    }
}

pub fn list_text(store: &Store, vault: &dyn Vault) -> Result<String> {
    let mut out = String::new();
    for item in summaries(store, vault)? {
        let missing = item.inputs.iter().filter(|i| !i.present).count();
        let state = if item.recording {
            "recording".to_string()
        } else {
            format!("{} steps, {missing} inputs missing", item.steps)
        };
        writeln!(
            out,
            "{}  {}  {}",
            item.id,
            state,
            item.title.replace('\n', " ")
        )?;
        if let Some(script) = &item.script {
            writeln!(out, "  script {script}")?;
        }
        if let Some(run) = &item.run {
            write!(out, "  last run: {}", status_text(run))?;
            if let Some(note) = &run.note {
                write!(out, ": {note}")?;
            }
            writeln!(out, " (log {})", run.log)?;
        }
    }
    Ok(out)
}

fn value_text(value: &StepValue) -> String {
    match value {
        StepValue::Secret(key) => format!("secret({key})"),
        StepValue::Param(name) => format!("param({name})"),
        StepValue::Literal(text) => text.clone(),
    }
}

fn expect_text(expect: &Expect) -> String {
    match expect {
        Expect::Url(url) => format!("url {url}"),
        Expect::Response { id, method, url } => format!("response {id} {method} {url}"),
    }
}

fn kind_text(kind: StepKind) -> &'static str {
    match kind {
        StepKind::Goto => "goto",
        StepKind::Click => "click",
        StepKind::Fill => "fill",
        StepKind::Select => "select",
        StepKind::Press => "press",
        StepKind::Gesture => "gesture",
        StepKind::Traverse => "traverse",
    }
}

fn step_line(step: &Step) -> String {
    let mut line = format!("{:>3} {}", step.n, kind_text(step.kind));
    if step.follows {
        line.push_str(" (follows)");
    }
    if let Some(delta) = step.delta {
        write!(line, " {delta:+}").unwrap();
    }
    if step.tab > 0 {
        write!(line, " tab{}", step.tab).unwrap();
    }
    if let Some(gesture) = &step.gesture {
        let (events, ms) = gesture.input.span();
        write!(line, " {} {events} events {ms:.0}ms", gesture.input.name()).unwrap();
        if step.locators.is_empty() {
            write!(line, " at {},{}", gesture.at.x, gesture.at.y).unwrap();
        }
    }
    if let Some(locator) = step.locators.first() {
        write!(line, " {locator}").unwrap();
    }
    if let Some(value) = &step.value {
        write!(line, " = {}", value_text(value)).unwrap();
    }
    if let Some(expect) = &step.expect {
        write!(line, " -> {}", expect_text(expect)).unwrap();
    }
    for dialog in &step.dialogs {
        let answer = match (&dialog.text, dialog.accept) {
            (Some(text), true) => format!("OK {text:?}"),
            (None, true) => "OK".into(),
            (_, false) => "Cancel".into(),
        };
        write!(line, " [{} {:?} {answer}]", dialog.kind, dialog.message).unwrap();
    }
    if !step.api.is_empty() {
        write!(line, " [{}]", step.api.join(",")).unwrap();
    }
    if step.at_most_once {
        line.push_str(" AT_MOST_ONCE");
    }
    line
}

fn api_text(call: &ApiCall) -> String {
    let mut out = format!(
        "{} {} {} {} {}{}\n",
        call.id,
        call.step
            .map_or("background".to_string(), |n| format!("step{n}")),
        call.method,
        call.url_template,
        call.status.map_or("-".to_string(), |s| s.to_string()),
        if call.top { "" } else { " iframe" },
    );
    if let Some(shape) = &call.req_shape {
        writeln!(out, "  req {shape}").unwrap();
    }
    if let Some(shape) = &call.res_shape {
        writeln!(out, "  res {shape}").unwrap();
    }
    for dep in &call.deps {
        writeln!(
            out,
            "  dep {} <- {}.{}",
            dep.field, dep.from.id, dep.from.path
        )
        .unwrap();
    }
    out
}

pub fn show_flow(flow: &Flow) -> String {
    let mut out = format!(
        "{} {}\nscope {}\n",
        flow.rec,
        flow.title.replace('\n', " "),
        flow.scope
    );
    if let Some(goal) = &flow.goal {
        writeln!(out, "goal {goal}").unwrap();
    }
    if !flow.inputs.is_empty() {
        let inputs: Vec<&str> = flow.inputs.iter().map(|i| i.key.as_str()).collect();
        writeln!(out, "inputs {}", inputs.join(" ")).unwrap();
    }
    for param in &flow.params {
        writeln!(out, "param {}={:?}", param.name, param.recorded_value).unwrap();
    }
    if let Some(login) = &flow.login {
        writeln!(out, "login steps {}-{}", login.from, login.to).unwrap();
    }
    if let Some(v) = &flow.viewport {
        write!(out, "viewport {}x{} dpr {}", v.width, v.height, v.dpr).unwrap();
        if v.mobile {
            out.push_str(" mobile");
        }
        if v.touch > 0 {
            write!(out, " touch {}", v.touch).unwrap();
        }
        out.push('\n');
    }
    for step in &flow.steps {
        writeln!(out, "{}", step_line(step)).unwrap();
    }
    out
}

pub fn show_step(flow: &Flow, n: u32) -> Result<String> {
    let step = flow
        .steps
        .iter()
        .find(|s| s.n == n)
        .with_context(|| format!("no step {n}"))?;
    let mut out = format!("{}\n", step_line(step));
    for locator in &step.locators {
        writeln!(out, "  loc {locator}")?;
    }
    if step.shot.is_some() {
        writeln!(out, "  shot: ego-rec show {} --shot {n}", flow.rec)?;
    }
    Ok(out)
}

pub fn show_net(flow: &Flow, step: Option<u32>) -> String {
    flow.api
        .iter()
        .filter(|call| step.is_none_or(|n| call.step == Some(n)))
        .map(api_text)
        .collect()
}

fn number(value: Option<f64>) -> String {
    value.map_or("-".to_string(), |v| v.to_string())
}

/// Every sample of every wheel gesture, timed from the recording's first event.
pub fn show_wheel(events: &[Stored]) -> String {
    let start = events.iter().map(Stored::t).fold(f64::INFINITY, f64::min);
    let mut out = String::new();
    let gestures = events.iter().filter_map(|e| match e {
        Stored::Wheel { event, .. } => Some(event),
        _ => None,
    });
    for (i, gesture) in gestures.enumerate() {
        let span = gesture.samples.last().map_or(0.0, |s| s.dt);
        writeln!(
            out,
            "wheel {} +{:.1}s {} events {span:.0}ms {}",
            i + 1,
            (gesture.t - start) / 1000.0,
            gesture.samples.len(),
            gesture.target.css
        )
        .unwrap();
        out.push_str("  dt dx dy wdx wdy mode flags\n");
        for s in &gesture.samples {
            let flags: String = [(s.shift, 's'), (s.ctrl, 'c'), (!s.cancelable, 'n')]
                .iter()
                .filter_map(|(on, c)| on.then_some(*c))
                .collect();
            writeln!(
                out,
                "  {:.1} {} {} {} {} {} {}",
                s.dt,
                s.dx,
                s.dy,
                number(s.wdx),
                number(s.wdy),
                s.mode,
                if flags.is_empty() { "-" } else { &flags }
            )
            .unwrap();
        }
    }
    if out.is_empty() {
        out.push_str("no wheel gestures\n");
    }
    out
}

pub fn shot_path(store: &Store, flow: &Flow, n: u32) -> Result<PathBuf> {
    let step = flow
        .steps
        .iter()
        .find(|s| s.n == n)
        .with_context(|| format!("no step {n}"))?;
    let seq = step
        .shot
        .with_context(|| format!("step {n} has no screenshot"))?;
    Ok(store
        .existing_dir(&flow.rec)?
        .join("shots")
        .join(format!("{seq}.jpg")))
}

pub fn start_keys(flow: &Flow) -> Vec<&str> {
    flow.inputs
        .iter()
        .filter(|i| i.when == When::Start)
        .map(|i| i.key.as_str())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> (tempfile::TempDir, Store) {
        let tmp = tempfile::tempdir().unwrap();
        let store = Store::at(tmp.path().join("home")).unwrap();
        crate::store::mkdir_private(&store.rec_dir("6a1b2c3d").unwrap()).unwrap();
        (tmp, store)
    }

    fn meta(goal: Option<String>) -> Meta {
        Meta {
            id: "6a1b2c3d".into(),
            title: "t".into(),
            goal,
            start_url: "https://a.test".into(),
            scope: "a.test".into(),
            created_at: 0.0,
            schema: SCHEMA,
        }
    }

    #[test]
    fn prompt_names_the_commands_and_stays_in_budget() {
        let (_tmp, store) = store();
        let short = prompt(&store, &meta(None)).unwrap();
        assert!(short.contains("ego-rec compile 6a1b2c3d -o automations/a-test-2c3d.mjs"));
        assert!(short.contains("Goal: replay the recording."));
        assert!(short.len() <= PROMPT_BUDGET);
        let long = prompt(&store, &meta(Some("결제".repeat(2000)))).unwrap();
        assert!(
            long.len() <= PROMPT_BUDGET,
            "long goal yields {} bytes",
            long.len()
        );
        assert!(long.is_char_boundary(long.len()));
    }

    #[test]
    fn prompt_points_at_the_linked_script_only_while_it_belongs_to_the_recording() {
        let (tmp, store) = store();
        let script = tmp.path().join("pay.mjs");
        fs::write(&script, "const REC = \"6a1b2c3d\";\n").unwrap();
        store.link_script("6a1b2c3d", &script).unwrap();
        let text = prompt(&store, &meta(None)).unwrap();
        assert!(text.contains(&format!("ego-rec test {}", script.display())));
        assert!(!text.contains("Change only TODOs"));

        fs::write(&script, "const REC = \"ffff0000\";\n").unwrap();
        let text = prompt(&store, &meta(None)).unwrap();
        assert!(text.contains("ego-rec compile 6a1b2c3d -o automations/a-test-2c3d.mjs"));
    }

    #[test]
    fn every_subdomain_shares_its_registrable_domain() {
        for host in [
            "www.gentlemonster.com",
            "renewal-dev.gentlemonster.com",
            "local.gentlemonster.com",
            "gentlemonster.com",
        ] {
            assert_eq!(site(host), "gentlemonster.com", "{host}");
        }
        assert_eq!(site("shop.example.co.kr"), "example.co.kr");
        for bare in ["localhost", "127.0.0.1", "[::1]", ""] {
            assert_eq!(site(bare), bare);
        }
    }
}
