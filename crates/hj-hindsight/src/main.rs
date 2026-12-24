//! hj-hindsight — Zero-dependency native Rust hot-path accelerator for Hindsight coding-agent hooks.
//!
//! Handles SessionStart, UserPromptSubmit/PreInvocation (warm BM25 index + Turn 2+ refined delta +
//! machine-prompt skip), and Stop (async coalesced enqueue + per-bank single-flight spawn) in ~3-6ms
//! and ~2.5 MiB peak RSS with 0 B idle RAM. Delegates rare cold-sync & background HTTP workers to
//! `~/.local/scripts/hindsight-hook-wrapper.mjs` sharing the exact same cache directory & schema.

mod binindex;
mod config;
mod json;
mod rank;
mod sha256;

use crate::binindex::{
    build_binary_index, query_binary_index, read_bin_header, write_binary_index_atomic,
};
use crate::config::{home_dir, resolve_config_and_bank, ResolvedConfig};
use crate::json::{escape_json_str, parse, serialize_str_array, Value};
use crate::rank::{
    dedupe_bullets, format_recall_block, is_skippable_prompt, normalize_ws, rank_memories_local,
    strip_injected_memory, unwrap_user_request, MemoryItem,
};
use crate::sha256::safe_key;

use std::env;
use std::fs::{self, OpenOptions};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

const LOCAL_INDEX_LEAD: &str =
    "(These workspace memories were ranked locally from the synced bank index for this goal.)";
const REFINED_INJECT_LEAD: &str =
    "(Additional semantically matched memories recalled asynchronously from the bank for this task.)";

extern "C" {
    fn kill(pid: i32, sig: i32) -> i32;
    fn setsid() -> i32;
}

fn pid_alive(pid: i32) -> bool {
    if pid <= 0 {
        return false;
    }
    let rc = unsafe { kill(pid, 0) };
    if rc == 0 {
        return true;
    }
    matches!(io::Error::last_os_error().raw_os_error(), Some(1)) // EPERM
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn env_u64(name: &str, fallback: u64) -> u64 {
    env::var(name)
        .ok()
        .and_then(|s| s.trim().parse::<u64>().ok())
        .unwrap_or(fallback)
}

fn env_f64(name: &str, fallback: f64) -> f64 {
    env::var(name)
        .ok()
        .and_then(|s| s.trim().parse::<f64>().ok())
        .filter(|n| n.is_finite() && *n >= 0.0)
        .unwrap_or(fallback)
}

fn cache_root() -> PathBuf {
    env::var("HINDSIGHT_PREFETCH_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| home_dir().join(".cache").join("hindsight-prefetch"))
}

fn wrapper_script_path() -> PathBuf {
    env::var("HINDSIGHT_WRAPPER_SCRIPT")
        .map(PathBuf::from)
        .unwrap_or_else(|_| {
            home_dir()
                .join(".local")
                .join("scripts")
                .join("hindsight-hook-wrapper.mjs")
        })
}

fn node_bin() -> String {
    if let Ok(v) = env::var("HINDSIGHT_NODE_BIN") {
        if !v.is_empty() {
            return v;
        }
    }
    for candidate in [
        home_dir().join(".local/share/mise/shims/node"),
        PathBuf::from("/opt/homebrew/bin/node"),
        PathBuf::from("/run/current-system/sw/bin/node"),
        PathBuf::from("/usr/local/bin/node"),
    ] {
        if candidate.is_file() {
            return candidate.to_string_lossy().to_string();
        }
    }
    "node".to_string()
}

fn diag_file_path() -> PathBuf {
    env::var("HINDSIGHT_DIAG_FILE")
        .map(PathBuf::from)
        .unwrap_or_else(|_| {
            home_dir()
                .join(".hindsight")
                .join("coding-agents-logs")
                .join("diag.jsonl")
        })
}

fn ensure_private_dir(dir: &Path) {
    let mut b = fs::DirBuilder::new();
    b.recursive(true).mode(0o700);
    let _ = b.create(dir);
}

fn write_file_atomic(path: &Path, body: &str) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        ensure_private_dir(parent);
    }
    let tmp = path.with_extension(format!(
        "{}.{}.{}.tmp",
        path.extension().and_then(|e| e.to_str()).unwrap_or("dat"),
        std::process::id(),
        now_ms() & 0xffff
    ));
    let res = (|| -> io::Result<()> {
        let mut f = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&tmp)?;
        f.write_all(body.as_bytes())?;
        fs::rename(&tmp, path)?;
        Ok(())
    })();
    if res.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    res
}

fn read_json_file(path: &Path) -> Option<Value> {
    let raw = fs::read_to_string(path).ok()?;
    parse(&raw)
}

fn append_diag(harness: &str, event: &str, extra_json_fields: &str) {
    let p = diag_file_path();
    if let Some(parent) = p.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let line = if extra_json_fields.is_empty() {
        format!(
            "{{\"ts\":{},\"harness\":{},\"event\":{},\"engine\":\"rust\"}}\n",
            now_ms(),
            escape_json_str(harness),
            escape_json_str(event)
        )
    } else {
        format!(
            "{{\"ts\":{},\"harness\":{},\"event\":{},\"engine\":\"rust\",{}}}\n",
            now_ms(),
            escape_json_str(harness),
            escape_json_str(event),
            extra_json_fields
        )
    };
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(&p) {
        let _ = f.write_all(line.as_bytes());
    }
}

fn acquire_lock(lock_dir: &Path, stale_ms: u64) -> bool {
    if let Some(parent) = lock_dir.parent() {
        ensure_private_dir(parent);
    }
    for _ in 0..2 {
        let mut b = fs::DirBuilder::new();
        b.mode(0o700);
        match b.create(lock_dir) {
            Ok(()) => {
                let owner = format!("{{\"pid\":{},\"ts\":{}}}", std::process::id(), now_ms());
                let _ = write_file_atomic(&lock_dir.join("owner.json"), &owner);
                return true;
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                let mut is_stale = false;
                if let Some(owner) = read_json_file(&lock_dir.join("owner.json")) {
                    let ts = owner.get("ts").and_then(|v| v.as_u64()).unwrap_or(0);
                    let pid = owner.get("pid").and_then(|v| v.as_i64()).unwrap_or(0) as i32;
                    let age = now_ms().saturating_sub(ts);
                    if age > stale_ms || (pid > 0 && !pid_alive(pid)) {
                        is_stale = true;
                    }
                } else if let Ok(meta) = fs::metadata(lock_dir) {
                    if let Ok(mtime) = meta.modified() {
                        let age = SystemTime::now()
                            .duration_since(mtime)
                            .map(|d| d.as_millis() as u64)
                            .unwrap_or(0);
                        if age > stale_ms.min(5000) {
                            is_stale = true;
                        }
                    }
                } else {
                    continue;
                }
                if !is_stale {
                    return false;
                }
                let trash = lock_dir.with_extension(format!(
                    "reap.{}.{}",
                    std::process::id(),
                    now_ms() & 0xffff
                ));
                if fs::rename(lock_dir, &trash).is_ok() {
                    let _ = fs::remove_dir_all(&trash);
                }
            }
            Err(_) => return false,
        }
    }
    false
}

fn spawn_detached_node_worker(flag: &str, arg: &str) {
    let script = wrapper_script_path();
    if !script.is_file() {
        return;
    }
    let mut cmd = Command::new(node_bin());
    cmd.arg(&script)
        .arg(flag)
        .arg(arg)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    unsafe {
        cmd.pre_exec(|| {
            let _ = setsid();
            Ok(())
        });
    }
    let _ = cmd.spawn();
}

fn handoff_to_node_wrapper(harness_arg: &str, kind: &str, raw_stdin: &str) -> i32 {
    let script = wrapper_script_path();
    if !script.is_file() {
        return 0;
    }
    let Ok(mut child) = Command::new(node_bin())
        .arg(&script)
        .arg(harness_arg)
        .arg(kind)
        .stdin(Stdio::piped())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .spawn()
    else {
        return 0;
    };
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(raw_stdin.as_bytes());
    }
    child.wait().ok().and_then(|s| s.code()).unwrap_or(0)
}

fn canonical_harness(arg: &str) -> Option<&'static str> {
    match arg {
        "claude" | "claude-code" => Some("claude-code"),
        "codex" => Some("codex"),
        "antigravity" | "antigravity-cli" => Some("antigravity-cli"),
        _ => None,
    }
}

struct BankPaths {
    bank_key: String,
    session_key: String,
    bank_index_file: PathBuf,
    bank_bin_file: PathBuf,
    sync_lock: PathBuf,
    live_lock: PathBuf,
    stop_lock: PathBuf,
    stop_queue_dir: PathBuf,
    session_state_file: PathBuf,
    refined_file: PathBuf,
    jobs_dir: PathBuf,
}

fn paths_for(bank_id: &str, harness: &str, session_id: &str) -> BankPaths {
    let root = cache_root();
    let bank_key = safe_key(bank_id);
    let sid = if session_id.is_empty() {
        "no-session"
    } else {
        session_id
    };
    let session_key = safe_key(&format!("{}:{}", harness, sid));
    BankPaths {
        bank_index_file: root.join("banks").join(format!("{}.index.json", bank_key)),
        bank_bin_file: root.join("banks").join(format!("{}.inv.bin", bank_key)),
        sync_lock: root.join("locks").join(format!("sync-{}.lock", bank_key)),
        live_lock: root.join("locks").join(format!("live-{}.lock", bank_key)),
        stop_lock: root.join("locks").join(format!("stop-{}.lock", bank_key)),
        stop_queue_dir: root.join("retain-queue").join(&bank_key),
        session_state_file: root.join("sessions").join(format!("{}.json", session_key)),
        refined_file: root
            .join("sessions")
            .join(format!("{}.refined.json", session_key)),
        jobs_dir: root.join("jobs"),
        bank_key,
        session_key,
    }
}

fn maybe_spawn_bank_sync(harness: &str, cwd: &str, bank_id: &str, p: &BankPaths) -> bool {
    let fresh_ms = env_u64("HINDSIGHT_PREFETCH_FRESH_MS", 15 * 60 * 1000);
    if let Some(existing) = read_json_file(&p.bank_index_file) {
        let ver = existing.get("version").and_then(|v| v.as_u64()).unwrap_or(0);
        let fetched_at = existing
            .get("fetchedAt")
            .and_then(|v| v.as_u64())
            .unwrap_or(0);
        if ver == 2 && existing.get("items").and_then(|v| v.as_arr()).is_some() {
            if now_ms().saturating_sub(fetched_at) <= fresh_ms {
                return false;
            }
        }
    }
    if !acquire_lock(&p.sync_lock, 20000) {
        return false;
    }
    let job_file = p.jobs_dir.join(format!(
        "sync-{}-{}-{}.json",
        p.bank_key,
        std::process::id(),
        now_ms() & 0xffff
    ));
    let job_body = format!(
        "{{\"canonicalHarness\":{},\"cwd\":{},\"bankId\":{},\"bankIndexFile\":{},\"lockDir\":{}}}",
        escape_json_str(harness),
        escape_json_str(cwd),
        escape_json_str(bank_id),
        escape_json_str(&p.bank_index_file.to_string_lossy()),
        escape_json_str(&p.sync_lock.to_string_lossy()),
    );
    if write_file_atomic(&job_file, &job_body).is_err() {
        return false;
    }
    let _ = write_file_atomic(
        &p.sync_lock.join("owner.json"),
        &format!("{{\"ts\":{}}}", now_ms()),
    );
    spawn_detached_node_worker("--worker-sync", &job_file.to_string_lossy());
    true
}

fn maybe_spawn_semantic_augment(
    harness: &str,
    cwd: &str,
    bank_id: &str,
    p: &BankPaths,
    prompt: &str,
    baseline_bullets: &[String],
) -> bool {
    if !acquire_lock(&p.live_lock, 20000) {
        return false;
    }
    let job_file = p.jobs_dir.join(format!(
        "sem-{}-{}-{}.json",
        p.session_key,
        std::process::id(),
        now_ms() & 0xffff
    ));
    let job_body = format!(
        "{{\"canonicalHarness\":{},\"cwd\":{},\"bankId\":{},\"prompt\":{},\"baselineBullets\":{},\"refinedFile\":{},\"lockDir\":{}}}",
        escape_json_str(harness),
        escape_json_str(cwd),
        escape_json_str(bank_id),
        escape_json_str(prompt),
        serialize_str_array(baseline_bullets),
        escape_json_str(&p.refined_file.to_string_lossy()),
        escape_json_str(&p.live_lock.to_string_lossy()),
    );
    if write_file_atomic(&job_file, &job_body).is_err() {
        return false;
    }
    let _ = write_file_atomic(
        &p.live_lock.join("owner.json"),
        &format!("{{\"ts\":{}}}", now_ms()),
    );
    spawn_detached_node_worker("--worker-semantic", &job_file.to_string_lossy());
    true
}

fn build_notice(prompt: &str, bullets: &[String], mode: &str) -> String {
    let q = normalize_ws(prompt);
    let excerpt: String = if q.chars().count() > 48 {
        let mut s: String = q.chars().take(48).collect();
        s.push('…');
        s
    } else {
        q
    };
    let joined = normalize_ws(&bullets.join(" · "));
    let preview: String = if joined.chars().count() > 140 {
        let mut s: String = joined.chars().take(140).collect();
        s.push('…');
        s
    } else {
        joined
    };
    format!(
        "Hindsight ({}) · goal: recall this repo's past decisions about “{}”\n↳ {}",
        mode, excerpt, preview
    )
}

fn emit_prompt_output(harness: &str, context: &str, notice: Option<&str>) {
    if context.is_empty() && notice.is_none() {
        return;
    }
    let payload = if harness == "antigravity-cli" {
        if context.is_empty() {
            return;
        }
        format!(
            "{{\"injectSteps\":[{{\"systemMessage\":{{\"systemMessage\":{}}}}}]}}",
            escape_json_str(context)
        )
    } else if let Some(n) = notice {
        format!(
            "{{\"systemMessage\":{},\"hookSpecificOutput\":{{\"hookEventName\":\"UserPromptSubmit\",\"additionalContext\":{}}}}}",
            escape_json_str(n),
            escape_json_str(context)
        )
    } else {
        format!(
            "{{\"hookSpecificOutput\":{{\"hookEventName\":\"UserPromptSubmit\",\"additionalContext\":{}}}}}",
            escape_json_str(context)
        )
    };
    let _ = io::stdout().write_all(payload.as_bytes());
}

fn build_fast_session_start(harness: &str, bank_id: &str, cfg: &ResolvedConfig) -> String {
    let brand = if harness == "claude-code" {
        "\x1b[38;2;0;116;217mH\x1b[38;2;0;120;209mi\x1b[38;2;0;124;200mn\x1b[38;2;0;127;192md\x1b[38;2;0;131;184ms\x1b[38;2;0;135;175mi\x1b[38;2;0;139;167mg\x1b[38;2;0;142;158mh\x1b[38;2;0;146;150mt\x1b[0m"
    } else {
        "Hindsight"
    };
    let sys_msg = format!(
        "{} is tracking the decisions, conventions and history of this repo\n  ↳ memory bank “{}”",
        brand, bank_id
    );
    let mut lines: Vec<&str> = vec![
        "<hindsight_pages>",
        "This project has a Hindsight memory + pages (curated, continuously-updated pages plus the raw memory behind them). The tools below are registered, but you must actually CALL them at the right moments:",
        "- hindsight_reflect(query) — when pages are too shallow and you need the WHY: deep reasoning over the project's full memory for the past decision and exact values that explain a behavior or bug (slower — use deliberately, and credit results with a blockquote header \"> 🧠 **From Hindsight memory** — <summary>\").",
        "- hindsight_capture_initiative(title, summary) — right after the user approves a plan or finishes brainstorming a new feature/capability and you are about to start implementing (BEFORE you write any code), call this to record it as a tracked page; then call it AGAIN with page_id set to that page whenever the goal, scope, or rationale materially changes mid-work, so the page tracks the current plan and not the opening one. Skip bug fixes, small tweaks, chores, and trivial course-corrections.",
        "- hindsight_ingest_document(title, content) — save an external document or durable notes/findings you want remembered (not the current conversation — that is captured automatically at session end).",
    ];
    let extra_trimmed;
    if let Some(ref extra) = cfg.tool_guide_extra {
        extra_trimmed = extra.trim().to_string();
        if !extra_trimmed.is_empty() {
            lines.push(&extra_trimmed);
        }
    }
    lines.push("ALSO your correction tool: when you verify a Hindsight memory is wrong or stale, ingest a \"Correction: <topic>\" doc stating what memory claimed, what is true now, and the evidence — newer facts supersede older ones.");
    lines.push("No pages yet — Hindsight is still learning this project; they'll appear as it processes.");
    lines.push("A short reminder of these tools is re-injected for you periodically as things change.");
    lines.push("</hindsight_pages>");
    let ctx = lines.join("\n");
    format!(
        "{{\"systemMessage\":{},\"hookSpecificOutput\":{{\"hookEventName\":\"SessionStart\",\"additionalContext\":{}}}}}",
        escape_json_str(&sys_msg),
        escape_json_str(&ctx)
    )
}

fn read_antigravity_prompt_turn(path: &str) -> Option<(String, i64)> {
    let f = fs::File::open(path).ok()?;
    let reader = BufReader::new(f);
    let mut latest: Option<(String, i64)> = None;
    for (idx, line_res) in reader.lines().enumerate() {
        let Ok(line) = line_res else { continue };
        let Some(ev) = parse(&line) else { continue };
        let role = ev
            .get("role")
            .and_then(|v| v.as_str())
            .or_else(|| ev.get("message").and_then(|m| m.get("role")).and_then(|v| v.as_str()))
            .or_else(|| ev.get("type").and_then(|v| v.as_str()));
        if role != Some("user") && role != Some("USER_INPUT") {
            continue;
        }
        let content = ev
            .get("content")
            .and_then(|v| v.as_str())
            .or_else(|| ev.get("text").and_then(|v| v.as_str()))
            .or_else(|| ev.get("message").and_then(|m| m.get("content")).and_then(|v| v.as_str()))
            .or_else(|| ev.get("message").and_then(|m| m.get("text")).and_then(|v| v.as_str()));
        if let Some(raw) = content {
            let stripped = strip_injected_memory(raw);
            let clean = unwrap_user_request(&stripped).trim().to_string();
            if !clean.is_empty() {
                latest = Some((clean, idx as i64));
            }
        }
    }
    latest
}

fn sync_official_agy_mark(session_id: &str, line: i64) {
    let dir = env::temp_dir().join("hindsight-antigravity-cli");
    let _ = fs::create_dir_all(&dir);
    let _ = write_file_atomic(&dir.join(format!("{}.recalled", session_id)), &line.to_string());
}

struct SessionState {
    turns: u64,
    injected_turn1: bool,
    injected_at_turn: Option<u64>,
    last_line: i64,
    injected_bullets: Vec<String>,
}

impl SessionState {
    fn load(path: &Path) -> Self {
        let Some(v) = read_json_file(path) else {
            return Self {
                turns: 0,
                injected_turn1: false,
                injected_at_turn: None,
                last_line: -1,
                injected_bullets: Vec::new(),
            };
        };
        let bullets = v
            .get("injectedBullets")
            .and_then(|a| a.as_arr())
            .map(|arr| {
                arr.iter()
                    .filter_map(|x| x.as_str().map(|s| s.to_string()))
                    .collect()
            })
            .unwrap_or_default();
        Self {
            turns: v.get("turns").and_then(|x| x.as_u64()).unwrap_or(0),
            injected_turn1: v
                .get("injectedTurn1")
                .and_then(|x| x.as_bool())
                .unwrap_or(false),
            injected_at_turn: v.get("injectedAtTurn").and_then(|x| x.as_u64()),
            last_line: v.get("lastLine").and_then(|x| x.as_i64()).unwrap_or(-1),
            injected_bullets: bullets,
        }
    }

    fn save(&self, path: &Path) {
        let iat = match self.injected_at_turn {
            Some(n) => format!(",\"injectedAtTurn\":{}", n),
            None => String::new(),
        };
        let body = format!(
            "{{\"turns\":{},\"injectedTurn1\":{}{},\"lastLine\":{},\"injectedBullets\":{}}}",
            self.turns,
            self.injected_turn1,
            iat,
            self.last_line,
            serialize_str_array(&self.injected_bullets)
        );
        let _ = write_file_atomic(path, &body);
    }
}

fn try_deliver_refined(
    harness: &str,
    bank_id: &str,
    prompt: &str,
    cfg: &ResolvedConfig,
    p: &BankPaths,
    state: &mut SessionState,
) -> bool {
    let Some(refined) = read_json_file(&p.refined_file) else {
        return false;
    };
    let _ = fs::remove_file(&p.refined_file);
    let new_bullets: Vec<String> = refined
        .get("bullets")
        .and_then(|v| v.as_arr())
        .map(|arr| {
            arr.iter()
                .filter_map(|x| x.as_str().map(|s| s.to_string()))
                .collect()
        })
        .unwrap_or_default();
    let delta = dedupe_bullets(&new_bullets, &state.injected_bullets);
    if delta.is_empty() {
        return false;
    }
    state.injected_bullets.extend(delta.iter().cloned());
    state.save(&p.session_state_file);
    let ctx = format_recall_block(&delta, REFINED_INJECT_LEAD, cfg.write_tools);
    let excerpt = refined
        .get("promptExcerpt")
        .and_then(|v| v.as_str())
        .unwrap_or(prompt);
    let notice = if harness == "antigravity-cli" {
        None
    } else {
        Some(build_notice(excerpt, &delta, "async-semantic"))
    };
    emit_prompt_output(harness, &ctx, notice.as_deref());
    append_diag(
        harness,
        "swr_refined_inject",
        &format!(
            "\"bank\":{},\"count\":{},\"chars\":{}",
            escape_json_str(bank_id),
            delta.len(),
            ctx.len()
        ),
    );
    true
}

fn handle_session_start(harness_arg: &str, harness: &str, raw_stdin: &str, ev: &Value) -> i32 {
    let cwd = ev
        .get("cwd")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
        .unwrap_or_else(|| {
            env::current_dir()
                .map(|p| p.to_string_lossy().to_string())
                .unwrap_or_default()
        });
    let session_id = ev.get("session_id").and_then(|v| v.as_str()).unwrap_or("");
    let hook_name = ev
        .get("hook_event_name")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let source = ev.get("source").and_then(|v| v.as_str()).unwrap_or("");
    let is_compact = hook_name == "PostCompact" || hook_name == "preCompact" || source == "compact";

    let cfg = resolve_config_and_bank(harness, &cwd);
    if let Some(ref bank_id) = cfg.bank_id {
        let p = paths_for(bank_id, harness, session_id);
        if is_compact && !session_id.is_empty() {
            let _ = fs::remove_file(&p.session_state_file);
            let _ = fs::remove_file(&p.refined_file);
        }
        if !cfg.disabled
            && cfg.auto_inject == "recall"
            && hook_name != "PostCompact"
            && hook_name != "preCompact"
        {
            maybe_spawn_bank_sync(harness, &cwd, bank_id, &p);
        }
        if !is_compact
            && !cfg.disabled
            && cfg.page_refresh_every_turns >= 10000
            && !cfg.auto_seed
            && !cfg.manage_bank_config
            && !cfg.has_session_context
        {
            let payload = build_fast_session_start(harness, bank_id, &cfg);
            let _ = io::stdout().write_all(payload.as_bytes());
            append_diag(
                harness,
                "session_start_fast",
                &format!("\"bank\":{},\"pages\":0", escape_json_str(bank_id)),
            );
            return 0;
        }
    }
    handoff_to_node_wrapper(harness_arg, "session-start", raw_stdin)
}

fn handle_prompt(harness_arg: &str, harness: &str, raw_stdin: &str, ev: &Value) -> i32 {
    let (cwd, session_id, prompt, agy_line) = if harness == "antigravity-cli" {
        let Some(cwd) = ev
            .get("workspacePaths")
            .and_then(|v| v.as_arr())
            .and_then(|a| a.first())
            .and_then(|v| v.as_str())
        else {
            return 0;
        };
        let Some(sid) = ev.get("conversationId").and_then(|v| v.as_str()) else {
            return 0;
        };
        let Some(tp) = ev.get("transcriptPath").and_then(|v| v.as_str()) else {
            return 0;
        };
        let Some((prompt, line)) = read_antigravity_prompt_turn(tp) else {
            return 0;
        };
        (cwd.to_string(), sid.to_string(), prompt, line)
    } else {
        let cwd = ev
            .get("cwd")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
            .unwrap_or_else(|| {
                env::current_dir()
                    .map(|p| p.to_string_lossy().to_string())
                    .unwrap_or_default()
            });
        let sid = ev
            .get("session_id")
            .and_then(|v| v.as_str())
            .unwrap_or("no-session")
            .to_string();
        let raw_p = ev
            .get("prompt")
            .and_then(|v| v.as_str())
            .or_else(|| ev.get("user_prompt").and_then(|v| v.as_str()))
            .unwrap_or("");
        let prompt = strip_injected_memory(raw_p).trim().to_string();
        (cwd, sid, prompt, -1)
    };

    if prompt.is_empty() {
        return 0;
    }

    if is_skippable_prompt(&prompt) {
        if harness == "antigravity-cli" && !session_id.is_empty() && agy_line >= 0 {
            sync_official_agy_mark(&session_id, agy_line);
        }
        append_diag(
            harness,
            "prompt_skipped_noise",
            &format!("\"chars\":{}", prompt.chars().count()),
        );
        return 0;
    }

    let cfg = resolve_config_and_bank(harness, &cwd);
    if cfg.disabled {
        return 0;
    }
    let Some(ref bank_id) = cfg.bank_id else {
        return 0;
    };
    if cfg.auto_inject != "recall" {
        return handoff_to_node_wrapper(harness_arg, "prompt", raw_stdin);
    }

    let p = paths_for(bank_id, harness, &session_id);
    let mut state = SessionState::load(&p.session_state_file);

    if harness == "antigravity-cli" {
        if agy_line <= state.last_line {
            try_deliver_refined(harness, bank_id, &prompt, &cfg, &p, &mut state);
            return 0;
        }
        state.last_line = agy_line;
        sync_official_agy_mark(&session_id, agy_line);
    }

    state.turns += 1;
    let should_refresh = cfg.auto_inject_every_turns > 0
        && state
            .injected_at_turn
            .map(|at| state.turns.saturating_sub(at) >= cfg.auto_inject_every_turns)
            .unwrap_or(false);

    if state.injected_turn1 && !should_refresh {
        if try_deliver_refined(harness, bank_id, &prompt, &cfg, &p, &mut state) {
            return 0;
        }
        state.save(&p.session_state_file);
        if cfg.page_refresh_every_turns > 0
            && cfg.page_refresh_every_turns < 10000
            && state.turns % cfg.page_refresh_every_turns == 0
        {
            return handoff_to_node_wrapper(harness_arg, "prompt", raw_stdin);
        }
        return 0;
    }

    // Turn 1: fast path via pre-tokenized binary inverted index (*.inv.bin, ~0.3ms, zero JSON parse!)
    let fresh_ms = env_u64("HINDSIGHT_PREFETCH_FRESH_MS", 15 * 60 * 1000);
    let stale_ms = env_u64("HINDSIGHT_PREFETCH_STALE_MS", 24 * 60 * 60 * 1000);
    let min_conf_score = env_f64("HINDSIGHT_LOCAL_CONF_SCORE", 28.0);
    let min_conf_strong = env_u64("HINDSIGHT_LOCAL_CONF_STRONG", 3) as usize;

    // If bank index is cold while SessionStart or peer #1 already holds sync_lock,
    // coalesce right inside Rust (~2 MiB RSS, 0 Node spawns!) instead of spawning 99 Node processes.
    if !p.bank_bin_file.exists() && !p.bank_index_file.exists() && p.sync_lock.exists() {
        let cold_join_ms = env_u64("HINDSIGHT_COLD_JOIN_MS", 3000);
        let deadline = now_ms().saturating_add(cold_join_ms);
        while now_ms() < deadline {
            if p.bank_bin_file.exists() || p.bank_index_file.exists() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
    }

    // Check if binary index exists and is at least as new as .index.json mtime
    let json_mtime = fs::metadata(&p.bank_index_file)
        .and_then(|m| m.modified())
        .ok();
    let bin_mtime = fs::metadata(&p.bank_bin_file)
        .and_then(|m| m.modified())
        .ok();
    let bin_is_current = match (json_mtime, bin_mtime) {
        (Some(jm), Some(bm)) => bm >= jm,
        (None, Some(_)) => true,
        _ => false,
    };

    let t0 = now_ms();
    let mut fast_result: Option<(rank::RankResult, usize, usize, u64)> = None;
    if bin_is_current {
        if let Ok(bin_bytes) = fs::read(&p.bank_bin_file) {
            if let Some(hdr) = read_bin_header(&bin_bytes) {
                let age = now_ms().saturating_sub(hdr.fetched_at);
                if age <= stale_ms {
                    if let Some((rr, meta)) = query_binary_index(
                        &bin_bytes,
                        &prompt,
                        cfg.recall_max_tokens,
                        cfg.inject_query_max_chars.unwrap_or(400),
                        8,
                        now_ms() / 1000,
                    ) {
                        fast_result = Some((rr, meta.num_docs, meta.total_server, age));
                    }
                }
            }
        }
    }

    let (ranked, items_len, total_server, age) = if let Some(res) = fast_result {
        res
    } else {
        let Some(bank_idx) = read_json_file(&p.bank_index_file) else {
            return handoff_to_node_wrapper(harness_arg, "prompt", raw_stdin);
        };
        let ver = bank_idx.get("version").and_then(|v| v.as_u64()).unwrap_or(0);
        let fetched_at = bank_idx
            .get("fetchedAt")
            .and_then(|v| v.as_u64())
            .unwrap_or(0);
        let age = now_ms().saturating_sub(fetched_at);
        let Some(raw_items) = bank_idx.get("items").and_then(|v| v.as_arr()) else {
            return handoff_to_node_wrapper(harness_arg, "prompt", raw_stdin);
        };
        if ver != 2 || age > stale_ms {
            return handoff_to_node_wrapper(harness_arg, "prompt", raw_stdin);
        }
        if raw_items.is_empty() {
            return 0;
        }
        let total_server = bank_idx
            .get("totalServer")
            .and_then(|v| v.as_u64())
            .unwrap_or(raw_items.len() as u64) as usize;
        let mut items = Vec::with_capacity(raw_items.len());
        for v in raw_items {
            let Some(text) = v.get("text").and_then(|x| x.as_str()) else {
                continue;
            };
            let entities: Vec<String> = v
                .get("entities")
                .and_then(|x| x.as_arr())
                .map(|a| {
                    a.iter()
                        .filter_map(|e| e.as_str().map(|s| s.to_string()))
                        .collect()
                })
                .unwrap_or_default();
            let date = v
                .get("date")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .to_string();
            let proof_count = v.get("proofCount").and_then(|x| x.as_u64()).unwrap_or(0);
            items.push(MemoryItem {
                text: text.to_string(),
                entities,
                date,
                proof_count,
            });
        }
        // Compile binary inverted index once so every subsequent session runs in ~0.3ms!
        let bin = build_binary_index(&items, fetched_at, total_server as u32);
        write_binary_index_atomic(&p.bank_bin_file, &bin);
        let rr = rank_memories_local(
            &items,
            &prompt,
            cfg.recall_max_tokens,
            cfg.inject_query_max_chars.unwrap_or(400),
            8,
            now_ms() / 1000,
        );
        (rr, items.len(), total_server, age)
    };

    if age > fresh_ms {
        maybe_spawn_bank_sync(harness, &cwd, bank_id, &p);
    }
    if items_len == 0 || ranked.bullets.is_empty() {
        return 0;
    }

    let rank_ms = now_ms().saturating_sub(t0);

    state.injected_turn1 = true;
    state.injected_at_turn = Some(state.turns);
    state.injected_bullets = ranked.bullets.clone();
    state.save(&p.session_state_file);

    let ctx = format_recall_block(&ranked.bullets, LOCAL_INDEX_LEAD, cfg.write_tools);
    let notice = if harness == "antigravity-cli" {
        None
    } else {
        Some(build_notice(&prompt, &ranked.bullets, "local-bm25"))
    };
    emit_prompt_output(harness, &ctx, notice.as_deref());

    let truncated = total_server > items_len;
    let thresh = if truncated {
        min_conf_score + 10.0
    } else {
        min_conf_score
    };
    let is_high_conf = ranked.strong_matches >= min_conf_strong && ranked.top_score >= thresh;
    let mut semantic_spawned = false;
    if !is_high_conf && env::var("HINDSIGHT_DISABLE_SEMANTIC_AUGMENT").as_deref() != Ok("1") {
        semantic_spawned =
            maybe_spawn_semantic_augment(harness, &cwd, bank_id, &p, &prompt, &ranked.bullets);
    }

    append_diag(
        harness,
        "local_bm25_hit",
        &format!(
            "\"bank\":{},\"rankMs\":{},\"count\":{},\"topScore\":{:.1},\"strongMatches\":{},\"highConf\":{},\"semanticSpawned\":{}",
            escape_json_str(bank_id),
            rank_ms,
            ranked.bullets.len(),
            ranked.top_score,
            ranked.strong_matches,
            is_high_conf,
            semantic_spawned
        ),
    );
    0
}

fn handle_stop(harness: &str, raw_stdin: &str, ev: &Value) -> i32 {
    let (cwd, session_id, transcript_path) = if harness == "antigravity-cli" {
        let cwd = ev
            .get("workspacePaths")
            .and_then(|v| v.as_arr())
            .and_then(|a| a.first())
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
            .unwrap_or_else(|| {
                env::current_dir()
                    .map(|p| p.to_string_lossy().to_string())
                    .unwrap_or_default()
            });
        let sid = ev
            .get("conversationId")
            .and_then(|v| v.as_str())
            .unwrap_or("no-session")
            .to_string();
        let tp = ev
            .get("transcriptPath")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        (cwd, sid, tp)
    } else {
        let cwd = ev
            .get("cwd")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
            .unwrap_or_else(|| {
                env::current_dir()
                    .map(|p| p.to_string_lossy().to_string())
                    .unwrap_or_default()
            });
        let sid = ev
            .get("session_id")
            .and_then(|v| v.as_str())
            .unwrap_or("no-session")
            .to_string();
        let tp = ev
            .get("transcript_path")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        (cwd, sid, tp)
    };

    if transcript_path.is_empty() {
        return 0;
    }

    let cfg = resolve_config_and_bank(harness, &cwd);
    if cfg.disabled || !cfg.retain_sessions {
        return 0;
    }
    let Some(ref bank_id) = cfg.bank_id else {
        return 0;
    };

    let p = paths_for(bank_id, harness, &session_id);
    ensure_private_dir(&p.stop_queue_dir);
    let q_file = p.stop_queue_dir.join(format!("{}.json", p.session_key));
    let q_body = format!(
        "{{\"canonicalHarness\":{},\"cwd\":{},\"bankId\":{},\"sessionId\":{},\"rawStdin\":{},\"enqueuedAt\":{}}}",
        escape_json_str(harness),
        escape_json_str(&cwd),
        escape_json_str(bank_id),
        escape_json_str(&session_id),
        escape_json_str(raw_stdin),
        now_ms()
    );
    if write_file_atomic(&q_file, &q_body).is_err() {
        return 0;
    }

    let mut spawned = false;
    if acquire_lock(&p.stop_lock, 120000) {
        let _ = write_file_atomic(
            &p.stop_lock.join("owner.json"),
            &format!("{{\"ts\":{}}}", now_ms()),
        );
        spawn_detached_node_worker("--worker-stop", &p.bank_key);
        spawned = true;
    }

    append_diag(
        harness,
        "stop_enqueued_async",
        &format!(
            "\"bank\":{},\"session\":{},\"spawned\":{}",
            escape_json_str(bank_id),
            escape_json_str(&session_id),
            spawned
        ),
    );
    0
}

fn build_index_cli(json_path: &str, bin_path: &str) -> i32 {
    let Some(bank_idx) = read_json_file(Path::new(json_path)) else {
        return 1;
    };
    let fetched_at = bank_idx
        .get("fetchedAt")
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    let Some(raw_items) = bank_idx.get("items").and_then(|v| v.as_arr()) else {
        return 1;
    };
    let total_server = bank_idx
        .get("totalServer")
        .and_then(|v| v.as_u64())
        .unwrap_or(raw_items.len() as u64) as u32;
    let mut items = Vec::with_capacity(raw_items.len());
    for v in raw_items {
        let Some(text) = v.get("text").and_then(|x| x.as_str()) else {
            continue;
        };
        let entities: Vec<String> = v
            .get("entities")
            .and_then(|x| x.as_arr())
            .map(|a| {
                a.iter()
                    .filter_map(|e| e.as_str().map(|s| s.to_string()))
                    .collect()
            })
            .unwrap_or_default();
        let date = v
            .get("date")
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .to_string();
        let proof_count = v.get("proofCount").and_then(|x| x.as_u64()).unwrap_or(0);
        items.push(MemoryItem {
            text: text.to_string(),
            entities,
            date,
            proof_count,
        });
    }
    let bin = build_binary_index(&items, fetched_at, total_server);
    write_binary_index_atomic(Path::new(bin_path), &bin);
    0
}

fn main() {
    if env::var("HINDSIGHT_DISABLE_HOOKS")
        .map(|v| !v.is_empty())
        .unwrap_or(false)
    {
        return;
    }
    let args: Vec<String> = env::args().collect();
    if args.len() >= 4 && args[1] == "--build-index" {
        let code = build_index_cli(&args[2], &args[3]);
        if code != 0 {
            std::process::exit(code);
        }
        return;
    }
    if args.len() < 3 {
        return;
    }
    let harness_arg = &args[1];
    let kind = &args[2];
    let Some(harness) = canonical_harness(harness_arg) else {
        return;
    };

    let mut raw_stdin = String::new();
    if io::stdin().read_to_string(&mut raw_stdin).is_err() || raw_stdin.trim().is_empty() {
        return;
    }
    let Some(ev) = parse(&raw_stdin) else {
        return;
    };

    let code = match kind.as_str() {
        "session-start" => handle_session_start(harness_arg, harness, &raw_stdin, &ev),
        "prompt" => handle_prompt(harness_arg, harness, &raw_stdin, &ev),
        "stop" => handle_stop(harness, &raw_stdin, &ev),
        _ => 0,
    };
    if code != 0 {
        std::process::exit(code);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_sha256_and_safe_key_parity_with_node() {
        // Verified against Node crypto.createHash('sha256'):
        // gentle-renewal -> sha256 starts with 00d645f4c4 (matches live ~/.cache/hindsight-prefetch/banks/gentle-renewal-00d645f4c4.json!)
        assert_eq!(safe_key("gentle-renewal"), "gentle-renewal-00d645f4c4");
        assert_eq!(
            sha256::sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
    }

    #[test]
    fn test_json_unicode_and_surrogates() {
        let v = parse(r#"{"msg":"🧠 한글 \"quoted\"\nline2","arr":[1,true,null,"ok"]}"#).unwrap();
        assert_eq!(
            v.get("msg").unwrap().as_str().unwrap(),
            "🧠 한글 \"quoted\"\nline2"
        );
        assert_eq!(v.get("arr").unwrap().as_arr().unwrap().len(), 4);

        let v2 = parse(r#"{"emoji":"\uD83E\uDDE0"}"#).unwrap();
        assert_eq!(v2.get("emoji").unwrap().as_str().unwrap(), "🧠");
    }

    #[test]
    fn test_skippable_prompts() {
        assert!(is_skippable_prompt(r#"<hc from="t7jn">ok</hc>"#));
        assert!(is_skippable_prompt("[PO Digest #afb728]"));
        assert!(is_skippable_prompt("Decision: inbox.H21-1"));
        assert!(is_skippable_prompt("계속"));
        assert!(is_skippable_prompt("continue"));
        assert!(is_skippable_prompt("/compact"));
        assert!(!is_skippable_prompt("tsc 에러?"));
        assert!(!is_skippable_prompt("443 왜죽음?"));
        assert!(!is_skippable_prompt("CompareSheet 백드롭 클릭 통과 규칙"));
    }

    #[test]
    fn test_rank_memories_korean_particles_and_camelcase() {
        let items = vec![
            MemoryItem {
                text: "CompareSheet 백드롭 클릭 통과를 막으려면 popover 대신 inert 경계를 써야 한다.".into(),
                entities: vec!["CompareSheet".into()],
                date: "2026-12-24".into(),
                proof_count: 0,
            },
            MemoryItem {
                text: "XRayBlinkLab.bridge.ts 브리지 단차 1px 기준과 45도 단컷 정책.".into(),
                entities: vec!["XRayBlinkLab".into()],
                date: "2026-12-24".into(),
                proof_count: 0,
            },
        ];
        let r1 = rank_memories_local(
            &items,
            "백드롭을 클릭했을 때 CompareSheet 규칙?",
            1000,
            300,
            8,
            1798089955,
        );
        assert!(r1.bullets[0].contains("CompareSheet"));
        assert!(r1.strong_matches >= 2);

        let r2 = rank_memories_local(
            &items,
            "XRay 브리지 1px 단차 정책 알려줘",
            1000,
            300,
            8,
            1798089955,
        );
        assert!(r2.bullets[0].contains("XRayBlinkLab"));
        assert!(r2.strong_matches >= 3);

        // Exact parity between in-memory rank_memories_local and binary inverted index!
        let bin = build_binary_index(&items, 1798089955000, 2);
        let (br1, meta) = query_binary_index(
            &bin,
            "백드롭을 클릭했을 때 CompareSheet 규칙?",
            1000,
            300,
            8,
            1798089955,
        )
        .unwrap();
        assert_eq!(meta.num_docs, 2);
        assert_eq!(br1.bullets, r1.bullets);
        assert!((br1.top_score - r1.top_score).abs() < 1e-4);
        assert_eq!(br1.strong_matches, r1.strong_matches);

        let (br2, _) = query_binary_index(
            &bin,
            "XRay 브리지 1px 단차 정책 알려줘",
            1000,
            300,
            8,
            1798089955,
        )
        .unwrap();
        assert_eq!(br2.bullets, r2.bullets);
        assert!((br2.top_score - r2.top_score).abs() < 1e-4);
    }

    #[test]
    fn test_dedupe_and_lock() {
        let d = dedupe_bullets(
            &["Rule   A".into(), "Rule B".into()],
            &["Rule A".into()],
        );
        assert_eq!(d, vec!["Rule B".to_string()]);

        let dir = env::temp_dir().join(format!("hj-hs-lock-test-{}", std::process::id()));
        let lock = dir.join("test.lock");
        assert!(acquire_lock(&lock, 5000));
        assert!(!acquire_lock(&lock, 5000));
        // Dead PID reaping
        write_file_atomic(
            &lock.join("owner.json"),
            &format!("{{\"pid\":99999999,\"ts\":{}}}", now_ms()),
        )
        .unwrap();
        assert!(acquire_lock(&lock, 5000));
        let _ = fs::remove_dir_all(&dir);
    }
}
