#[path = "../../mcp-lazy/src/json_mini.rs"]
pub(crate) mod json_mini;

mod analyze;
mod event;
mod gitmeta;
mod lex;

use std::io::{self, Read, Write};
use std::process;
use std::sync::atomic::{AtomicBool, Ordering};

use json_mini::json_escape;

const MAX_INPUT_BYTES: usize = 1024 * 1024;

static MODE_IS_AGY: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Mode {
    Claude,
    Antigravity,
}

pub(crate) enum Verdict {
    Pass,
    Ask(String),
    Deny(String),
}

fn emit_and_exit(mode: Mode, verdict: Verdict) -> ! {
    let mut out = io::stdout().lock();
    match (mode, verdict) {
        (Mode::Claude, Verdict::Pass) => {}
        (Mode::Antigravity, Verdict::Pass) => {
            let _ = out.write_all(b"{\"decision\":\"allow\"}\n");
        }
        (Mode::Claude, Verdict::Ask(reason)) => {
            let msg = format!(
                "{{\"hookSpecificOutput\":{{\"hookEventName\":\"PreToolUse\",\"permissionDecision\":\"ask\",\"permissionDecisionReason\":{}}}}}\n",
                json_escape(&reason)
            );
            let _ = out.write_all(msg.as_bytes());
        }
        (Mode::Antigravity, Verdict::Ask(reason)) => {
            let msg = format!(
                "{{\"decision\":\"force_ask\",\"reason\":{}}}\n",
                json_escape(&reason)
            );
            let _ = out.write_all(msg.as_bytes());
        }
        (Mode::Claude, Verdict::Deny(reason)) => {
            let msg = format!(
                "{{\"hookSpecificOutput\":{{\"hookEventName\":\"PreToolUse\",\"permissionDecision\":\"deny\",\"permissionDecisionReason\":{}}}}}\n",
                json_escape(&reason)
            );
            let _ = out.write_all(msg.as_bytes());
        }
        (Mode::Antigravity, Verdict::Deny(reason)) => {
            let msg = format!(
                "{{\"decision\":\"force_ask\",\"reason\":{}}}\n",
                json_escape(&reason)
            );
            let _ = out.write_all(msg.as_bytes());
        }
    }
    let _ = out.flush();
    process::exit(0);
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut mode = Mode::Claude;
    let mut with_cd_guard = false;
    let mut cd_only = false;

    for a in &args {
        match a.as_str() {
            "--antigravity" => mode = Mode::Antigravity,
            "--with-cd-guard" => with_cd_guard = true,
            "--cd-only" => {
                with_cd_guard = true;
                cd_only = true;
            }
            _ => {}
        }
    }
    MODE_IS_AGY.store(mode == Mode::Antigravity, Ordering::Relaxed);

    // Fail-closed panic hook: any unexpected panic outputs ASK JSON and exits 0.
    std::panic::set_hook(Box::new(|_| {
        let is_agy = MODE_IS_AGY.load(Ordering::Relaxed);
        let fallback = if is_agy {
            "{\"decision\":\"force_ask\",\"reason\":\"hj-guard 내부 오류로 안전을 위해 확인이 필요합니다.\"}\n"
        } else {
            "{\"hookSpecificOutput\":{\"hookEventName\":\"PreToolUse\",\"permissionDecision\":\"ask\",\"permissionDecisionReason\":\"hj-guard 내부 오류로 안전을 위해 확인이 필요합니다.\"}}\n"
        };
        let _ = io::stdout().write_all(fallback.as_bytes());
        let _ = io::stdout().flush();
        process::exit(0);
    }));

    let mut buf = Vec::with_capacity(4096);
    let read_res = io::stdin()
        .lock()
        .take((MAX_INPUT_BYTES + 1) as u64)
        .read_to_end(&mut buf);
    if read_res.is_err() {
        emit_and_exit(
            mode,
            Verdict::Ask("명령 입력을 읽지 못해 안전을 위해 확인이 필요합니다.".into()),
        );
    }
    if buf.len() > MAX_INPUT_BYTES {
        emit_and_exit(
            mode,
            Verdict::Ask("명령 입력이 1MiB를 초과하여 안전을 위해 확인이 필요합니다.".into()),
        );
    }
    let Ok(input) = std::str::from_utf8(&buf) else {
        emit_and_exit(
            mode,
            Verdict::Ask("유효하지 않은 UTF-8 입력이라 안전을 위해 확인이 필요합니다.".into()),
        );
    };

    let verdict = match event::parse_event(mode, input, cd_only) {
        Ok(Some(ev)) => analyze::evaluate(&ev, with_cd_guard, cd_only),
        Ok(None) => Verdict::Pass,
        Err(reason) => Verdict::Ask(reason),
    };
    emit_and_exit(mode, verdict);
}
