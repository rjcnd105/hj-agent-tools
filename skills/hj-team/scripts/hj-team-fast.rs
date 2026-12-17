// Zero-dependency ultra-fast Rust UDS binary client + smart frontdoor for hj-team.
// Compiles cleanly with:
//   rustc --edition 2021 -C opt-level=z -C lto=fat -C codegen-units=1 -C panic=abort -C strip=symbols \
//     skills/hj-team/scripts/hj-team-fast.rs -o hj-team-fast
//
// Safety invariants:
// - Supports `--flag=value` identically to Node CLI; rejects/falls back on any unknown flag.
// - Separates pre-send connect failure (safe fallback to Node) from post-send I/O timeout
//   so mutating operations (`report`, `lease acquire|renew|release`, `work enqueue|claim|complete|renew`)
//   are NEVER double-executed on a slow broker!

use std::env;
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{self, Command};
use std::time::Duration;

#[path = "hj_team_mcp.rs"]
mod hj_team_mcp;

const COMPILED_FALLBACK_SCRIPT: Option<&str> = option_env!("HJ_TEAM_BUILD_FALLBACK_SCRIPT");
const COMPILED_NODE_BIN: Option<&str> = option_env!("HJ_TEAM_BUILD_NODE_BIN");

pub(crate) fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn json_str_array(items: &[String]) -> String {
    let mut out = String::from("[");
    for (i, item) in items.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str(&json_escape(item));
    }
    out.push(']');
    out
}

fn default_socket() -> String {
    if let Ok(s) = env::var("HJ_TEAM_BROKER_SOCKET") {
        if !s.is_empty() {
            return s;
        }
    }
    let home = env::var("HOME").unwrap_or_else(|_| "/tmp".to_string());
    format!("{home}/.local/state/hj-team/broker.sock")
}

pub(crate) enum SendErr {
    NotConnected(String),
    AfterSend(String),
}

impl SendErr {
    fn msg(&self) -> &str {
        match self {
            SendErr::NotConnected(s) | SendErr::AfterSend(s) => s,
        }
    }
}

fn send_frame(sock_path: &str, payload: &str) -> Result<String, SendErr> {
    let mut stream = UnixStream::connect(sock_path)
        .map_err(|e| SendErr::NotConnected(format!("connect {sock_path} failed: {e}")))?;
    let timeout = Some(Duration::from_millis(500));
    let _ = stream.set_read_timeout(timeout);
    let _ = stream.set_write_timeout(timeout);
    let bytes = payload.as_bytes();
    let len = (bytes.len() as u32).to_be_bytes();
    stream
        .write_all(&len)
        .map_err(|e| SendErr::AfterSend(e.to_string()))?;
    stream
        .write_all(bytes)
        .map_err(|e| SendErr::AfterSend(e.to_string()))?;
    stream
        .flush()
        .map_err(|e| SendErr::AfterSend(e.to_string()))?;

    let mut hdr = [0u8; 4];
    stream
        .read_exact(&mut hdr)
        .map_err(|e| SendErr::AfterSend(e.to_string()))?;
    let resp_len = u32::from_be_bytes(hdr) as usize;
    if resp_len > 32 * 1024 * 1024 {
        return Err(SendErr::AfterSend(format!(
            "response frame too large: {resp_len}"
        )));
    }
    let mut resp = vec![0u8; resp_len];
    stream
        .read_exact(&mut resp)
        .map_err(|e| SendErr::AfterSend(e.to_string()))?;
    String::from_utf8(resp).map_err(|e| SendErr::AfterSend(e.to_string()))
}

// Normalize `--key=value` into `["--key", "value"]` (stops at `--`).
fn normalize_flags(args: &[String]) -> Vec<String> {
    let mut out = Vec::with_capacity(args.len());
    let mut passthrough = false;
    for a in args {
        if passthrough {
            out.push(a.clone());
            continue;
        }
        if a == "--" {
            passthrough = true;
            out.push(a.clone());
            continue;
        }
        if a.starts_with("--") {
            if let Some(eq) = a.find('=') {
                out.push(a[..eq].to_string());
                out.push(a[eq + 1..].to_string());
                continue;
            }
        }
        out.push(a.clone());
    }
    out
}

fn extract_ok_data(resp: &str) -> Option<&str> {
    if !resp.contains("\"ok\":true") {
        return None;
    }
    let idx = resp.find("\"data\":")?;
    let rest = &resp[idx + 7..];
    rest.strip_suffix('}')
}

fn extract_err_msg(resp: &str) -> Option<String> {
    if !resp.contains("\"ok\":false") {
        return None;
    }
    find_json_str(resp, "error")
}

fn find_json_str(haystack: &str, key: &str) -> Option<String> {
    let needle = format!("\"{key}\":\"");
    let start = haystack.find(&needle)? + needle.len();
    let bytes = haystack.as_bytes();
    let mut i = start;
    let mut out: Vec<u8> = Vec::new();
    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 1 < bytes.len() {
            match bytes[i + 1] {
                b'"' => out.push(b'"'),
                b'\\' => out.push(b'\\'),
                b'n' => out.push(b'\n'),
                b'r' => out.push(b'\r'),
                b't' => out.push(b'\t'),
                b'/' => out.push(b'/'),
                b'u' if i + 5 < bytes.len() => {
                    if let Ok(hex) = std::str::from_utf8(&bytes[i + 2..i + 6]) {
                        if let Ok(code) = u32::from_str_radix(hex, 16) {
                            if let Some(ch) = char::from_u32(code) {
                                let mut buf = [0u8; 4];
                                out.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
                                i += 6;
                                continue;
                            }
                        }
                    }
                    out.push(b'u');
                }
                other => out.push(other),
            }
            i += 2;
        } else if bytes[i] == b'"' {
            return String::from_utf8(out).ok();
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    None
}

fn extract_json_object_slice<'a>(haystack: &'a str, key: &str) -> Option<&'a str> {
    let needle = format!("\"{key}\":{{");
    let pos = haystack.find(&needle)?;
    let obj_start = pos + needle.len() - 1;
    let bytes = haystack.as_bytes();
    let mut i = obj_start;
    let mut in_str = false;
    let mut esc = false;
    let mut depth = 0i32;
    while i < bytes.len() {
        let b = bytes[i];
        if in_str {
            if esc {
                esc = false;
            } else if b == b'\\' {
                esc = true;
            } else if b == b'"' {
                in_str = false;
            }
        } else {
            match b {
                b'"' => in_str = true,
                b'{' => depth += 1,
                b'}' => {
                    depth -= 1;
                    if depth == 0 {
                        return Some(&haystack[obj_start..=i]);
                    }
                }
                _ => {}
            }
        }
        i += 1;
    }
    None
}

fn find_json_int(haystack: &str, key: &str) -> Option<i64> {
    let needle = format!("\"{key}\":");
    let start = haystack.find(&needle)? + needle.len();
    let rest = haystack[start..].trim_start();
    let end = rest
        .find(|c: char| !c.is_ascii_digit() && c != '-')
        .unwrap_or(rest.len());
    rest[..end].parse::<i64>().ok()
}

fn extract_json_str_array(haystack: &str, key: &str) -> Vec<String> {
    let needle = format!("\"{key}\":[");
    let Some(pos) = haystack.find(&needle) else {
        return Vec::new();
    };
    let bytes = haystack.as_bytes();
    let mut i = pos + needle.len();
    let mut out = Vec::new();
    while i < bytes.len() {
        while i < bytes.len() && matches!(bytes[i], b' ' | b'\t' | b'\n' | b'\r' | b',') {
            i += 1;
        }
        if i >= bytes.len() || bytes[i] == b']' {
            break;
        }
        if bytes[i] != b'"' {
            break;
        }
        i += 1;
        let mut buf: Vec<u8> = Vec::new();
        while i < bytes.len() {
            if bytes[i] == b'\\' && i + 1 < bytes.len() {
                match bytes[i + 1] {
                    b'"' => buf.push(b'"'),
                    b'\\' => buf.push(b'\\'),
                    b'n' => buf.push(b'\n'),
                    b'r' => buf.push(b'\r'),
                    b't' => buf.push(b'\t'),
                    other => buf.push(other),
                }
                i += 2;
            } else if bytes[i] == b'"' {
                i += 1;
                break;
            } else {
                buf.push(bytes[i]);
                i += 1;
            }
        }
        if let Ok(s) = String::from_utf8(buf) {
            out.push(s);
        }
    }
    out
}

fn one_line(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn format_board_slice_line(s: &str) -> String {
    let id = find_json_str(s, "id").unwrap_or_else(|| "?".into());
    let outcome = find_json_str(s, "outcome").unwrap_or_default();
    if outcome == "closed" {
        let reason = find_json_str(s, "closeReason")
            .map(|r| one_line(&r))
            .filter(|r| !r.is_empty())
            .map(|r| format!(" ({r})"))
            .unwrap_or_default();
        return format!("{id} closed{reason}");
    }
    let phase = find_json_str(s, "phase").unwrap_or_default();
    let state = find_json_str(s, "state").unwrap_or_default();
    let owner = find_json_str(s, "owner").unwrap_or_else(|| "?".into());
    let round = find_json_int(s, "round").unwrap_or(0);
    if phase == "awaiting-po" {
        let missing = extract_json_str_array(s, "missingReviewers");
        let m = if missing.is_empty() {
            "reviewer".to_string()
        } else {
            missing.join(", ")
        };
        return format!("{id} r{round} awaiting-po (missing: {m})");
    }
    if state == "blocked-dep" {
        let deps = extract_json_str_array(s, "dependsOn").join(",");
        return format!("{id} waiting ({owner}; deps: {deps})");
    }
    if state == "queued" {
        return format!("{id} queued ({owner})");
    }
    if state == "active" {
        return format!("{id} active ({owner})");
    }
    let verifiers = extract_json_str_array(s, "verifiers");
    let verdicts_obj = extract_json_object_slice(s, "verdicts").unwrap_or("");
    let checks: Vec<String> = verifiers
        .iter()
        .map(|role_id| {
            let v = extract_json_object_slice(verdicts_obj, role_id)
                .and_then(|vo| find_json_str(vo, "verdict"))
                .unwrap_or_default();
            let sym = match v.as_str() {
                "pass" => "✓",
                "fail" => "✗",
                _ => "…",
            };
            format!("{role_id} {sym}")
        })
        .collect();
    let state_label = if phase == "fixing" {
        format!("fixing ({owner})")
    } else if phase == "needs-human" {
        let br = find_json_str(s, "blockedReason")
            .map(|r| one_line(&r))
            .filter(|r| !r.is_empty())
            .map(|r| format!(": {r}"))
            .unwrap_or_default();
        format!("needs-human ({owner}{br})")
    } else {
        state
    };
    if checks.is_empty() {
        format!("{id} r{round} {state_label}")
    } else {
        format!("{id} r{round} {state_label} · {}", checks.join(" · "))
    }
}

fn render_board_text(data: &str) -> Option<String> {
    let rid = find_json_str(data, "runId")?;
    let preset_id = find_json_str(data, "presetId").unwrap_or_else(|| "team".into());
    let mode = find_json_str(data, "mode").unwrap_or_else(|| "ram-hit".into());
    let event_count = find_json_int(data, "eventCount").unwrap_or(0);
    let po_notify = find_json_str(data, "poNotify").unwrap_or_else(|| "all".into());
    let peer_deliv = find_json_str(data, "peerDelivery").unwrap_or_else(|| "direct".into());
    let open_cnt = find_json_int(data, "openSliceCount").unwrap_or(0);
    let done_cnt = find_json_int(data, "doneSliceCount").unwrap_or(0);
    let closed_cnt = find_json_int(data, "closedSliceCount").unwrap_or(0);

    let mut lines = Vec::new();
    lines.push(format!(
        "Board #{rid} ({preset_id} · {mode} · {event_count} events · poNotify={po_notify} · peer={peer_deliv})"
    ));
    lines.push(format!(
        "slices: {open_cnt} open, {done_cnt} done, {closed_cnt} closed"
    ));
    for s in extract_json_array_objects(data, "slices") {
        lines.push(format!("  {}", format_board_slice_line(&s)));
    }
    let facts = extract_json_array_objects(data, "facts");
    if !facts.is_empty() {
        let formatted: Vec<String> = facts
            .iter()
            .map(|f| {
                let fid = find_json_str(f, "id").unwrap_or_default();
                let key = find_json_str(f, "key")
                    .filter(|k| !k.is_empty())
                    .map(|k| format!("[{k}]"))
                    .unwrap_or_default();
                let sum = one_line(&find_json_str(f, "summary").unwrap_or_default());
                format!("{fid}{key}: {sum}")
            })
            .collect();
        lines.push(format!("facts ({}): {}", facts.len(), formatted.join(" | ")));
    }
    let waivers = extract_json_array_objects(data, "waivers");
    if !waivers.is_empty() {
        let formatted: Vec<String> = waivers
            .iter()
            .map(|w| {
                let wid = find_json_str(w, "id").unwrap_or_default();
                let own = find_json_str(w, "ownerSlice")
                    .filter(|o| !o.is_empty())
                    .unwrap_or_else(|| "run".into());
                let pat = find_json_str(w, "pattern").unwrap_or_default();
                format!("{wid}({own}): {pat}")
            })
            .collect();
        lines.push(format!(
            "waivers ({}): {}",
            waivers.len(),
            formatted.join(" | ")
        ));
    }
    if let Some(po_obj) = extract_json_object_slice(data, "poInbox") {
        let po_items = extract_json_array_objects(po_obj, "items");
        if !po_items.is_empty() {
            let raw = find_json_int(po_obj, "rawCount").unwrap_or(po_items.len() as i64);
            lines.push(format!(
                "po-inbox: {} coalesced ({raw} raw) → hj-team inbox --pop --run {rid}",
                po_items.len()
            ));
        }
    }
    Some(lines.join("\n"))
}

fn extract_json_array_objects(haystack: &str, key: &str) -> Vec<String> {
    let needle = format!("\"{key}\":[");
    let Some(pos) = haystack.find(&needle) else {
        return Vec::new();
    };
    let bytes = haystack.as_bytes();
    let mut i = pos + needle.len();
    let mut in_str = false;
    let mut esc = false;
    let mut depth = 0i32;
    let mut obj_start: Option<usize> = None;
    let mut out = Vec::new();
    while i < bytes.len() {
        let b = bytes[i];
        if in_str {
            if esc {
                esc = false;
            } else if b == b'\\' {
                esc = true;
            } else if b == b'"' {
                in_str = false;
            }
        } else {
            match b {
                b'"' => in_str = true,
                b'{' => {
                    if depth == 0 {
                        obj_start = Some(i);
                    }
                    depth += 1;
                }
                b'}' => {
                    depth -= 1;
                    if depth == 0 {
                        if let Some(s) = obj_start.take() {
                            out.push(haystack[s..=i].to_string());
                        }
                    }
                }
                b']' if depth == 0 => break,
                _ => {}
            }
        }
        i += 1;
    }
    out
}

fn infer_self_from_broker(sock_path: &str) -> Option<(String, String)> {
    let term_id = env::var("HC_TERMINAL_ID").ok()?;
    if term_id.is_empty() {
        return None;
    }
    let req = format!(
        "{{\"id\":1,\"op\":\"terminals.list\",\"params\":{{\"address\":{}}}}}",
        json_escape(&term_id)
    );
    let resp = send_frame(sock_path, &req).ok()?;
    // Strict structural match: accept identity ONLY when exactly one terminal matches HC_TERMINAL_ID!
    let matched: Vec<String> = extract_json_array_objects(&resp, "terminals")
        .into_iter()
        .filter(|obj| find_json_str(obj, "address").as_deref() == Some(term_id.as_str()))
        .collect();
    if matched.len() != 1 {
        return None;
    }
    let obj = &matched[0];
    let run_id = find_json_str(obj, "hc.team.run")?;
    let role = find_json_str(obj, "hc.team.role").unwrap_or_else(|| "parent".into());
    Some((run_id, role))
}

fn find_in_path(bin: &str) -> Option<String> {
    let path_var = env::var("PATH").ok()?;
    for dir in path_var.split(':') {
        if dir.is_empty() {
            continue;
        }
        let cand = Path::new(dir).join(bin);
        if cand.is_file() {
            return Some(cand.to_string_lossy().into_owned());
        }
    }
    None
}

pub(crate) fn resolve_node_bin() -> String {
    // Honor an explicit HJ_TEAM_NODE_BIN verbatim (never silently fall back to PATH if set).
    if let Ok(explicit) = env::var("HJ_TEAM_NODE_BIN") {
        if !explicit.is_empty() {
            return explicit;
        }
    }
    let home = env::var("HOME").unwrap_or_default();
    let mise_shim = if !home.is_empty() {
        Some(format!("{home}/.local/share/mise/shims/node"))
    } else {
        None
    };
    // Prefer the build-pinned / mise Node (>=22 with node:sqlite) before PATH, which in
    // GUI/Herdr holders may resolve an older system /usr/local/bin/node (v20).
    COMPILED_NODE_BIN
        .filter(|p| !p.is_empty() && Path::new(p).exists())
        .map(String::from)
        .or_else(|| mise_shim.filter(|p| Path::new(p).exists()))
        .or_else(|| find_in_path("node"))
        .unwrap_or_else(|| "node".to_string())
}

fn exec_node_fallback(script: &str, raw_args: &[String]) -> ! {
    let node_bin = resolve_node_bin();
    let err = Command::new(&node_bin).arg(script).args(raw_args).exec();
    eprintln!("hj-team: failed to exec {node_bin} {script}: {err}");
    process::exit(127);
}

fn fail_json_or_text(want_json: bool, msg: &str) -> i32 {
    if want_json {
        println!("{{\"error\":{{\"message\":{},\"issues\":[]}}}}", json_escape(msg));
    } else {
        eprintln!("Error: {msg}");
    }
    1
}


fn frontdoor_dispatch(sock_path: &str, raw_args: &[String]) -> Option<i32> {
    if raw_args.is_empty() {
        return None;
    }
    // Honor HJ_TEAM_NO_BROKER=1 identically to Node CLI.
    if env::var("HJ_TEAM_NO_BROKER").ok().as_deref() == Some("1") {
        return None;
    }
    let args = normalize_flags(raw_args);
    // Leading `--json` support matching `hj-team --json <cmd>`
    let (leading_json, slice_args) = if args[0] == "--json" && args.len() > 1 {
        (true, &args[1..])
    } else {
        (false, &args[..])
    };
    let want_json = leading_json || slice_args.iter().any(|a| a == "--json");

    match slice_args[0].as_str() {
        "broker-stats" => {
            if slice_args.iter().skip(1).any(|a| a != "--json") {
                return None;
            }
            let resp = send_frame(sock_path, r#"{"id":1,"op":"ping","params":{}}"#).ok()?;
            let data = extract_ok_data(&resp)?;
            println!("{data}");
            Some(0)
        }
        "terminals" => {
            let mut run_id: Option<String> = None;
            let mut i = 1;
            while i < slice_args.len() {
                match slice_args[i].as_str() {
                    "--run" if i + 1 < slice_args.len() => {
                        run_id = Some(slice_args[i + 1].clone());
                        i += 2;
                    }
                    "--json" => i += 1,
                    s if !s.starts_with('-') && run_id.is_none() => {
                        run_id = Some(s.to_string());
                        i += 1;
                    }
                    _ => return None, // Unknown flag -> let Node validate & report
                }
            }
            let rid_field = run_id
                .map(|r| format!("\"runId\":{}", json_escape(&r)))
                .unwrap_or_default();
            let req = format!("{{\"id\":1,\"op\":\"terminals.list\",\"params\":{{{rid_field}}}}}");
            let resp = send_frame(sock_path, &req).ok()?;
            let data = extract_ok_data(&resp)?;
            if !data.contains("\"source\":\"hc-events-ram\"") {
                return None;
            }
            println!("{data}");
            Some(0)
        }
        "board" => {
            let mut run_id: Option<String> = None;
            let mut slice: Option<String> = None;
            let mut all = false;
            let mut i = 1;
            while i < slice_args.len() {
                match slice_args[i].as_str() {
                    "--run" if i + 1 < slice_args.len() => {
                        run_id = Some(slice_args[i + 1].clone());
                        i += 2;
                    }
                    "--slice" if i + 1 < slice_args.len() => {
                        slice = Some(slice_args[i + 1].clone());
                        i += 2;
                    }
                    "--all" => {
                        all = true;
                        i += 1;
                    }
                    "--json" => i += 1,
                    s if !s.starts_with('-') && run_id.is_none() => {
                        run_id = Some(s.to_string());
                        i += 1;
                    }
                    _ => return None,
                }
            }
            // `--all` or `--slice` require full state.json; only open-board hits ~0.14ms zero-AST path!
            if all || slice.is_some() {
                return None;
            }
            let rid = match run_id {
                Some(r) => r,
                None => infer_self_from_broker(sock_path)?.0,
            };
            let req = format!(
                "{{\"id\":1,\"op\":\"board.get\",\"params\":{{\"runId\":{},\"all\":false}}}}",
                json_escape(&rid)
            );
            let resp = send_frame(sock_path, &req).ok()?;
            if let Some(err) = extract_err_msg(&resp) {
                return Some(fail_json_or_text(want_json, &err));
            }
            let data = extract_ok_data(&resp)?;
            if data.contains("\"stale\":true") {
                return None;
            }
            if want_json {
                println!("{data}");
            } else {
                let text = render_board_text(data)?;
                println!("{text}");
            }
            Some(0)
        }
        "inbox" => {
            // Fast-path non-mutating worker inbox reads (311 calls / 2.7h on #c7ff6c!)
            if slice_args.iter().any(|a| a == "--pop") {
                return None;
            }
            let mut run_id: Option<String> = None;
            let mut role: Option<String> = None;
            let mut i = 1;
            while i < slice_args.len() {
                match slice_args[i].as_str() {
                    "--run" if i + 1 < slice_args.len() => {
                        run_id = Some(slice_args[i + 1].clone());
                        i += 2;
                    }
                    "--role" if i + 1 < slice_args.len() => {
                        role = Some(slice_args[i + 1].clone());
                        i += 2;
                    }
                    "--json" => i += 1,
                    _ => return None,
                }
            }
            let inferred = if run_id.is_none() || role.is_none() {
                infer_self_from_broker(sock_path)
            } else {
                None
            };
            let rid = run_id.or_else(|| inferred.as_ref().map(|x| x.0.clone()))?;
            let target_role = role.or_else(|| inferred.map(|x| x.1))?;
            if target_role == "parent" {
                return None; // Let Node format full PO digest
            }
            let req = format!(
                "{{\"id\":1,\"op\":\"board.get\",\"params\":{{\"runId\":{},\"all\":false}}}}",
                json_escape(&rid)
            );
            let resp = send_frame(sock_path, &req).ok()?;
            if let Some(err) = extract_err_msg(&resp) {
                return Some(fail_json_or_text(want_json, &err));
            }
            let data = extract_ok_data(&resp)?;
            if data.contains("\"stale\":true") {
                return None;
            }
            let peer_obj = extract_json_object_slice(data, "peerInboxes")?;
            let items = extract_json_array_objects(peer_obj, &target_role);
            if want_json {
                let items_json = format!("[{}]", items.join(","));
                println!(
                    "{{\"runId\":{},\"role\":{},\"popped\":false,\"items\":{},\"count\":{}}}",
                    json_escape(&rid),
                    json_escape(&target_role),
                    items_json,
                    items.len()
                );
            } else if items.is_empty() {
                println!("{target_role} mailbox is empty");
            } else {
                for item in &items {
                    let from = find_json_str(item, "from").unwrap_or_else(|| "worker".into());
                    let kind = find_json_str(item, "kind").unwrap_or_else(|| "result".into());
                    let summary = find_json_str(item, "summary")
                        .unwrap_or_default()
                        .split_whitespace()
                        .collect::<Vec<_>>()
                        .join(" ");
                    let slice = find_json_str(item, "slice")
                        .filter(|s| !s.is_empty())
                        .map(|s| format!(" {s}"))
                        .unwrap_or_default();
                    println!("[{from}{slice} {kind}] {summary}");
                }
            }
            Some(0)
        }
        "report" => {
            if slice_args
                .iter()
                .any(|a| a == "--stdin" || a == "--file" || a == "--artifact")
            {
                return None;
            }
            let mut summary: Option<String> = None;
            let mut run_id: Option<String> = None;
            let mut from: Option<String> = None;
            let mut slice: Option<String> = None;
            let mut kind: Option<String> = None;
            let mut tags: Vec<String> = Vec::new();
            let mut i = 1;
            while i < slice_args.len() {
                match slice_args[i].as_str() {
                    "--run" if i + 1 < slice_args.len() => {
                        run_id = Some(slice_args[i + 1].clone());
                        i += 2;
                    }
                    "--from" if i + 1 < slice_args.len() => {
                        from = Some(slice_args[i + 1].clone());
                        i += 2;
                    }
                    "--slice" if i + 1 < slice_args.len() => {
                        slice = Some(slice_args[i + 1].clone());
                        i += 2;
                    }
                    "--kind" if i + 1 < slice_args.len() => {
                        kind = Some(slice_args[i + 1].clone());
                        i += 2;
                    }
                    "--tag" if i + 1 < slice_args.len() => {
                        tags.push(slice_args[i + 1].clone());
                        i += 2;
                    }
                    "--json" => i += 1,
                    s if !s.starts_with('-') && summary.is_none() => {
                        summary = Some(s.to_string());
                        i += 1;
                    }
                    _ => return None,
                }
            }
            let sum = summary?;
            let term_caller = env::var("HC_TERMINAL_ID").ok().filter(|s| !s.is_empty());
            let require_auth = term_caller.is_some();
            if !require_auth && (run_id.is_none() || from.is_none()) {
                return None;
            }
            let op = if require_auth { "board.report_auth" } else { "board.report" };
            let mut pfields = Vec::new();
            if let Some(ref rid) = run_id {
                pfields.push(format!("\"runId\":{}", json_escape(rid)));
            }
            if let Some(ref frm) = from {
                pfields.push(format!("\"from\":{}", json_escape(frm)));
            }
            pfields.push(format!("\"summary\":{}", json_escape(&sum)));
            if let Some(ref s) = slice {
                pfields.push(format!("\"slice\":{}", json_escape(s)));
            }
            if let Some(ref k) = kind {
                pfields.push(format!("\"kind\":{}", json_escape(k)));
            }
            if !tags.is_empty() {
                let items: Vec<String> = tags.iter().map(|t| json_escape(t)).collect();
                pfields.push(format!("\"tags\":[{}]", items.join(",")));
            }
            if let Some(ref tc) = term_caller {
                pfields.push(format!("\"callerTerminal\":{}", json_escape(tc)));
            }
            let req = format!(
                "{{\"id\":1,\"op\":{},\"params\":{{{}}}}}",
                json_escape(op),
                pfields.join(",")
            );
            match send_frame(sock_path, &req) {
                Ok(resp) => {
                    if let Some(err) = extract_err_msg(&resp) {
                        if require_auth && err.starts_with("FALLBACK_AUTH:") {
                            return None;
                        }
                        return Some(fail_json_or_text(want_json, &err));
                    }
                    let data = extract_ok_data(&resp)?;
                    if require_auth && !data.contains("\"authVerified\":true") {
                        return None;
                    }
                    if want_json {
                        println!("{data}");
                    } else {
                        let actual_from = find_json_str(data, "from")
                            .or(from)
                            .unwrap_or_else(|| "worker".into());
                        let actual_rid = find_json_str(data, "runId")
                            .or(run_id)
                            .unwrap_or_default();
                        let sl = slice.as_deref().map(|s| format!(" ({s})")).unwrap_or_default();
                        println!("Reported {actual_from}{sl} on #{actual_rid} (0 interrupts)");
                    }
                    Some(0)
                }
                Err(SendErr::NotConnected(_)) => None, // Safe fallback before send
                Err(SendErr::AfterSend(e)) => {
                    // NEVER duplicate a mutation after bytes were already sent to broker!
                    Some(fail_json_or_text(want_json, &format!("broker timeout/error after send (not retried to avoid duplicate): {e}")))
                }
            }
        }
        "lease" => {
            let sub = slice_args.get(1).map(|s| s.as_str())?;
            let mut run_id: Option<String> = None;
            let mut owner: Option<String> = None;
            let mut kind = String::from("file");
            let mut has_kind = false;
            let mut exclusive = true;
            let mut ttl_ms: i64 = 300_000;
            let mut reason = String::new();
            let mut pos: Vec<String> = Vec::new();
            let mut i = 2;
            while i < slice_args.len() {
                match slice_args[i].as_str() {
                    "--run" if i + 1 < slice_args.len() => {
                        run_id = Some(slice_args[i + 1].clone());
                        i += 2;
                    }
                    "--owner" | "--from" if i + 1 < slice_args.len() => {
                        owner = Some(slice_args[i + 1].clone());
                        i += 2;
                    }
                    "--kind" if i + 1 < slice_args.len() => {
                        kind = slice_args[i + 1].clone();
                        has_kind = true;
                        i += 2;
                    }
                    "--ttl" if i + 1 < slice_args.len() => {
                        let Ok(sec) = slice_args[i + 1].parse::<i64>() else {
                            return None;
                        };
                        ttl_ms = sec * 1000;
                        i += 2;
                    }
                    "--reason" if i + 1 < slice_args.len() => {
                        reason = slice_args[i + 1].clone();
                        i += 2;
                    }
                    "--shared" => {
                        exclusive = false;
                        i += 1;
                    }
                    "--json" => i += 1,
                    s if !s.starts_with('-') => {
                        pos.push(s.to_string());
                        i += 1;
                    }
                    _ => return None, // Unknown flag -> let Node validate & report error
                }
            }
            let inferred = if run_id.is_none() || owner.is_none() {
                infer_self_from_broker(sock_path)
            } else {
                None
            };
            let rid = run_id.or_else(|| inferred.as_ref().map(|x| x.0.clone()))?;
            let own = owner
                .or_else(|| inferred.map(|x| x.1))
                .unwrap_or_else(|| "parent".into());
            let mutating = matches!(sub, "acquire" | "renew" | "release");
            let req = match sub {
                "acquire" | "renew" => {
                    let pat = pos.first()?;
                    let op = if sub == "renew" {
                        "lease.renew"
                    } else {
                        "lease.acquire"
                    };
                    format!(
                        "{{\"id\":1,\"op\":{},\"params\":{{\"runId\":{},\"kind\":{},\"pattern\":{},\"owner\":{},\"exclusive\":{},\"ttlMs\":{},\"reason\":{}}}}}",
                        json_escape(op),
                        json_escape(&rid),
                        json_escape(&kind),
                        json_escape(pat),
                        json_escape(&own),
                        exclusive,
                        ttl_ms,
                        json_escape(&reason)
                    )
                }
                "release" => {
                    let pat = pos
                        .first()
                        .map(|p| format!(",\"pattern\":{}", json_escape(p)))
                        .unwrap_or_default();
                    let kind_f = if has_kind {
                        format!(",\"kind\":{}", json_escape(&kind))
                    } else {
                        String::new()
                    };
                    format!(
                        "{{\"id\":1,\"op\":\"lease.release\",\"params\":{{\"runId\":{},\"owner\":{}{}{}}}}}",
                        json_escape(&rid),
                        json_escape(&own),
                        kind_f,
                        pat
                    )
                }
                "list" => {
                    let kind_f = if has_kind {
                        format!(",\"kind\":{}", json_escape(&kind))
                    } else {
                        String::new()
                    };
                    format!(
                        "{{\"id\":1,\"op\":\"lease.list\",\"params\":{{\"runId\":{}{}}}}}",
                        json_escape(&rid),
                        kind_f
                    )
                }
                "check" => format!(
                    "{{\"id\":1,\"op\":\"lease.check\",\"params\":{{\"runId\":{},\"owner\":{},\"paths\":{}}}}}",
                    json_escape(&rid),
                    json_escape(&own),
                    json_str_array(&pos)
                ),
                _ => return None,
            };
            match send_frame(sock_path, &req) {
                Ok(resp) => {
                    if let Some(err) = extract_err_msg(&resp) {
                        return Some(fail_json_or_text(want_json, &err));
                    }
                    let data = extract_ok_data(&resp)?;
                    println!("{data}");
                    let code = if sub == "acquire" && data.contains("\"acquired\":false")
                        || sub == "renew" && data.contains("\"renewed\":false")
                        || sub == "check" && data.contains("\"ok\":false")
                    {
                        1
                    } else {
                        0
                    };
                    Some(code)
                }
                Err(SendErr::NotConnected(_)) => None,
                Err(SendErr::AfterSend(e)) if mutating => {
                    Some(fail_json_or_text(want_json, &format!("broker timeout/error after send: {e}")))
                }
                Err(SendErr::AfterSend(_)) => None,
            }
        }
        "work" => {
            let sub = slice_args.get(1).map(|s| s.as_str())?;
            let mut run_id: Option<String> = None;
            let mut worker: Option<String> = None;
            let mut gen: Option<i64> = None;
            let mut force = false;
            let mut priority: i64 = 5;
            let mut ttl_ms: i64 = 600_000;
            let mut deps: Vec<String> = Vec::new();
            let mut owns: Vec<String> = Vec::new();
            let mut tags: Vec<String> = Vec::new();
            let mut pos: Vec<String> = Vec::new();
            let mut i = 2;
            while i < slice_args.len() {
                match slice_args[i].as_str() {
                    "--run" if i + 1 < slice_args.len() => {
                        run_id = Some(slice_args[i + 1].clone());
                        i += 2;
                    }
                    "--worker" | "--from" if i + 1 < slice_args.len() => {
                        worker = Some(slice_args[i + 1].clone());
                        i += 2;
                    }
                    "--priority" if i + 1 < slice_args.len() => {
                        priority = slice_args[i + 1].parse().ok()?;
                        i += 2;
                    }
                    "--ttl" if i + 1 < slice_args.len() => {
                        ttl_ms = slice_args[i + 1].parse::<i64>().ok()? * 1000;
                        i += 2;
                    }
                    "--depends-on" if i + 1 < slice_args.len() => {
                        deps.extend(slice_args[i + 1].split(',').filter(|s| !s.is_empty()).map(String::from));
                        i += 2;
                    }
                    "--owns" if i + 1 < slice_args.len() => {
                        owns.extend(slice_args[i + 1].split(',').filter(|s| !s.is_empty()).map(String::from));
                        i += 2;
                    }
                    "--tags" if i + 1 < slice_args.len() => {
                        tags.extend(slice_args[i + 1].split(',').filter(|s| !s.is_empty()).map(String::from));
                        i += 2;
                    }
                    "--gen" if i + 1 < slice_args.len() => {
                        gen = Some(slice_args[i + 1].parse::<i64>().ok()?);
                        i += 2;
                    }
                    "--force" => {
                        force = true;
                        i += 1;
                    }
                    "--json" => i += 1,
                    s if !s.starts_with('-') => {
                        pos.push(s.to_string());
                        i += 1;
                    }
                    _ => return None,
                }
            }
            let inferred = if run_id.is_none() || worker.is_none() {
                infer_self_from_broker(sock_path)
            } else {
                None
            };
            let rid = run_id.or_else(|| inferred.as_ref().map(|x| x.0.clone()))?;
            let wkr = worker
                .or_else(|| inferred.map(|x| x.1))
                .unwrap_or_else(|| "dev".into());
            let mutating = matches!(sub, "enqueue" | "claim" | "renew" | "complete");
            let req = match sub {
                "enqueue" => {
                    let sid = pos.first()?;
                    let goal = pos.get(1).map(|s| s.as_str()).unwrap_or("");
                    format!(
                        "{{\"id\":1,\"op\":\"work.enqueue\",\"params\":{{\"runId\":{},\"sliceId\":{},\"priority\":{},\"dependsOn\":{},\"owns\":{},\"tags\":{},\"payload\":{{\"goal\":{}}}}}}}",
                        json_escape(&rid),
                        json_escape(sid),
                        priority,
                        json_str_array(&deps),
                        json_str_array(&owns),
                        json_str_array(&tags),
                        json_escape(goal)
                    )
                }
                "claim" => format!(
                    "{{\"id\":1,\"op\":\"work.claim\",\"params\":{{\"runId\":{},\"worker\":{},\"leaseMs\":{}}}}}",
                    json_escape(&rid),
                    json_escape(&wkr),
                    ttl_ms
                ),
                "renew" => {
                    let sid = pos.first()?;
                    let gen_f = gen.map(|g| format!(",\"gen\":{g}")).unwrap_or_default();
                    format!(
                        "{{\"id\":1,\"op\":\"work.renew\",\"params\":{{\"runId\":{},\"sliceId\":{},\"worker\":{},\"leaseMs\":{}{}}}}}",
                        json_escape(&rid),
                        json_escape(sid),
                        json_escape(&wkr),
                        ttl_ms,
                        gen_f
                    )
                }
                "complete" => {
                    let sid = pos.first()?;
                    let gen_f = gen.map(|g| format!(",\"gen\":{g}")).unwrap_or_default();
                    let force_f = if force { ",\"force\":true" } else { "" };
                    format!(
                        "{{\"id\":1,\"op\":\"work.complete\",\"params\":{{\"runId\":{},\"sliceId\":{},\"worker\":{}{}{}}}}}",
                        json_escape(&rid),
                        json_escape(sid),
                        json_escape(&wkr),
                        gen_f,
                        force_f
                    )
                }
                "list" => format!(
                    "{{\"id\":1,\"op\":\"work.list\",\"params\":{{\"runId\":{}}}}}",
                    json_escape(&rid)
                ),
                _ => return None,
            };
            match send_frame(sock_path, &req) {
                Ok(resp) => {
                    if let Some(err) = extract_err_msg(&resp) {
                        return Some(fail_json_or_text(want_json, &err));
                    }
                    let data = extract_ok_data(&resp)?;
                    println!("{data}");
                    Some(0)
                }
                Err(SendErr::NotConnected(_)) => None,
                Err(SendErr::AfterSend(e)) if mutating => {
                    Some(fail_json_or_text(want_json, &format!("broker timeout/error after send: {e}")))
                }
                Err(SendErr::AfterSend(_)) => None,
            }
        }
        _ => None,
    }
}

fn main() {
    let raw_args: Vec<String> = env::args().skip(1).collect();
    let sock_path = default_socket();

    // Smart Frontdoor Mode: active when HJ_TEAM_FALLBACK_SCRIPT is set at runtime OR baked in at compile time.
    let fallback_script = env::var("HJ_TEAM_FALLBACK_SCRIPT")
        .ok()
        .filter(|s| !s.is_empty())
        .or_else(|| {
            COMPILED_FALLBACK_SCRIPT
                .filter(|s| !s.is_empty())
                .map(String::from)
        });
    if let Some(script) = fallback_script {
        if raw_args.len() == 1
            && raw_args[0] == "mcp"
            && env::var("HJ_TEAM_MCP_NODE").ok().as_deref() != Some("1")
        {
            process::exit(hj_team_mcp::run_mcp_stdio(&sock_path, &script));
        }
        // Keep validation, locking and cache repair in the projection owner.
        // Custom fallback scripts and all other flag combinations use the full CLI.
        if (raw_args == ["human", "list", "--cards", "--state", "all", "--json"]
            || raw_args == ["human", "list", "--cards", "--state", "active", "--json"])
            && COMPILED_FALLBACK_SCRIPT == Some(script.as_str())
        {
            let index = Path::new(&script).with_file_name("lib").join("human-index.mjs");
            if index.is_file() {
                if let Some(path) = index.to_str() {
                    exec_node_fallback(path, &raw_args[4..5]);
                }
            }
        }
        if let Some(code) = frontdoor_dispatch(&sock_path, &raw_args) {
            process::exit(code);
        }
        exec_node_fallback(&script, &raw_args);
    }

    // Standalone `hj-team-fast` direct RPC mode
    let mut args = raw_args;
    let mut sock = sock_path;
    if args.len() >= 2 && args[0] == "--socket" {
        sock = args[1].clone();
        args = args.into_iter().skip(2).collect();
    }

    if args.is_empty() {
        eprintln!(
            "Usage: hj-team-fast [--socket <path>] <ping|board|report|mq-push|mq-pull|mq-digest|work-claim|work-renew|work-complete|work-list|lease-acquire|lease-release|lease-list|lease-check|terminals|raw> [args...]"
        );
        process::exit(2);
    }

    let payload = match args[0].as_str() {
        "ping" => r#"{"id":1,"op":"ping","params":{}}"#.to_string(),
        "board" => {
            let run_id = args.get(1).map(|s| s.as_str()).unwrap_or("");
            let slice = args
                .get(2)
                .map(|s| format!(",\"slice\":{}", json_escape(s)))
                .unwrap_or_default();
            format!(
                "{{\"id\":1,\"op\":\"board.get\",\"params\":{{\"runId\":{}{}}}}}",
                json_escape(run_id),
                slice
            )
        }
        "report" => {
            let run_id = args.get(1).map(|s| s.as_str()).unwrap_or("");
            let from = args.get(2).map(|s| s.as_str()).unwrap_or("worker");
            let summary = args.get(3).map(|s| s.as_str()).unwrap_or("");
            let slice = args
                .get(4)
                .map(|s| format!(",\"slice\":{}", json_escape(s)))
                .unwrap_or_default();
            format!(
                "{{\"id\":1,\"op\":\"board.report\",\"params\":{{\"runId\":{},\"from\":{},\"summary\":{}{}}}}}",
                json_escape(run_id),
                json_escape(from),
                json_escape(summary),
                slice
            )
        }
        "mq-push" => {
            let run_id = args.get(1).map(|s| s.as_str()).unwrap_or("");
            let target = args.get(2).map(|s| s.as_str()).unwrap_or("parent");
            let prio = args.get(3).and_then(|s| s.parse::<i32>().ok()).unwrap_or(2);
            let topic = args.get(4).map(|s| s.as_str()).unwrap_or("msg");
            let raw_json = args.get(5).map(|s| s.as_str()).unwrap_or("{}");
            let dedupe = args
                .get(6)
                .map(|s| format!(",\"dedupeKey\":{}", json_escape(s)))
                .unwrap_or_default();
            format!(
                "{{\"id\":1,\"op\":\"mq.push\",\"params\":{{\"runId\":{},\"target\":{},\"priority\":{},\"topic\":{},\"payload\":{}{}}}}}",
                json_escape(run_id),
                json_escape(target),
                prio,
                json_escape(topic),
                raw_json,
                dedupe
            )
        }
        "mq-pull" => {
            let run_id = args.get(1).map(|s| s.as_str()).unwrap_or("");
            let target = args.get(2).map(|s| s.as_str()).unwrap_or("parent");
            let pop = args.iter().any(|a| a == "--pop");
            format!(
                "{{\"id\":1,\"op\":\"mq.pull\",\"params\":{{\"runId\":{},\"target\":{},\"pop\":{}}}}}",
                json_escape(run_id),
                json_escape(target),
                pop
            )
        }
        "mq-digest" => {
            let run_id = args.get(1).map(|s| s.as_str()).unwrap_or("");
            let pop = args.iter().any(|a| a == "--pop");
            format!(
                "{{\"id\":1,\"op\":\"mq.digest\",\"params\":{{\"runId\":{},\"pop\":{}}}}}",
                json_escape(run_id),
                pop
            )
        }
        "work-claim" => {
            let run_id = args.get(1).map(|s| s.as_str()).unwrap_or("");
            let worker = args.get(2).map(|s| s.as_str()).unwrap_or("dev");
            format!(
                "{{\"id\":1,\"op\":\"work.claim\",\"params\":{{\"runId\":{},\"worker\":{}}}}}",
                json_escape(run_id),
                json_escape(worker)
            )
        }
        "work-renew" => {
            let run_id = args.get(1).map(|s| s.as_str()).unwrap_or("");
            let slice_id = args.get(2).map(|s| s.as_str()).unwrap_or("");
            let worker = args.get(3).map(|s| s.as_str()).unwrap_or("dev");
            format!(
                "{{\"id\":1,\"op\":\"work.renew\",\"params\":{{\"runId\":{},\"sliceId\":{},\"worker\":{}}}}}",
                json_escape(run_id),
                json_escape(slice_id),
                json_escape(worker)
            )
        }
        "work-complete" => {
            let run_id = args.get(1).map(|s| s.as_str()).unwrap_or("");
            let slice_id = args.get(2).map(|s| s.as_str()).unwrap_or("");
            let worker = args.get(3).map(|s| s.as_str()).unwrap_or("dev");
            let gen_f = args
                .get(4)
                .and_then(|s| s.parse::<i64>().ok())
                .map(|g| format!(",\"gen\":{g}"))
                .unwrap_or_default();
            format!(
                "{{\"id\":1,\"op\":\"work.complete\",\"params\":{{\"runId\":{},\"sliceId\":{},\"worker\":{}{}}}}}",
                json_escape(run_id),
                json_escape(slice_id),
                json_escape(worker),
                gen_f
            )
        }
        "work-list" => {
            let run_id = args.get(1).map(|s| s.as_str()).unwrap_or("");
            format!(
                "{{\"id\":1,\"op\":\"work.list\",\"params\":{{\"runId\":{}}}}}",
                json_escape(run_id)
            )
        }
        "lease-acquire" => {
            let run_id = args.get(1).map(|s| s.as_str()).unwrap_or("");
            let kind = args.get(2).map(|s| s.as_str()).unwrap_or("file");
            let pattern = args.get(3).map(|s| s.as_str()).unwrap_or("");
            let owner = args.get(4).map(|s| s.as_str()).unwrap_or("dev");
            let ttl_ms = args.get(5).and_then(|s| s.parse::<i64>().ok()).unwrap_or(300_000);
            format!(
                "{{\"id\":1,\"op\":\"lease.acquire\",\"params\":{{\"runId\":{},\"kind\":{},\"pattern\":{},\"owner\":{},\"ttlMs\":{}}}}}",
                json_escape(run_id),
                json_escape(kind),
                json_escape(pattern),
                json_escape(owner),
                ttl_ms
            )
        }
        "lease-release" => {
            let run_id = args.get(1).map(|s| s.as_str()).unwrap_or("");
            let owner = args.get(2).map(|s| s.as_str()).unwrap_or("dev");
            let pattern = args
                .get(3)
                .map(|p| format!(",\"pattern\":{}", json_escape(p)))
                .unwrap_or_default();
            format!(
                "{{\"id\":1,\"op\":\"lease.release\",\"params\":{{\"runId\":{},\"owner\":{}{}}}}}",
                json_escape(run_id),
                json_escape(owner),
                pattern
            )
        }
        "lease-list" => {
            let run_id = args.get(1).map(|s| s.as_str()).unwrap_or("");
            format!(
                "{{\"id\":1,\"op\":\"lease.list\",\"params\":{{\"runId\":{}}}}}",
                json_escape(run_id)
            )
        }
        "lease-check" => {
            let run_id = args.get(1).map(|s| s.as_str()).unwrap_or("");
            let owner = args.get(2).map(|s| s.as_str()).unwrap_or("");
            let paths = if args.len() > 3 { &args[3..] } else { &[] };
            format!(
                "{{\"id\":1,\"op\":\"lease.check\",\"params\":{{\"runId\":{},\"owner\":{},\"paths\":{}}}}}",
                json_escape(run_id),
                json_escape(owner),
                json_str_array(paths)
            )
        }
        "terminals" => {
            let run_id = args
                .get(1)
                .map(|s| format!("\"runId\":{}", json_escape(s)))
                .unwrap_or_default();
            format!("{{\"id\":1,\"op\":\"terminals.list\",\"params\":{{{run_id}}}}}")
        }
        "raw" => {
            let op = args.get(1).map(|s| s.as_str()).unwrap_or("ping");
            let params = args.get(2).map(|s| s.as_str()).unwrap_or("{}");
            format!("{{\"id\":1,\"op\":{},\"params\":{params}}}", json_escape(op))
        }
        other => {
            eprintln!("Unknown subcommand: {other}");
            process::exit(2);
        }
    };

    match send_frame(&sock, &payload) {
        Ok(resp) => {
            let mut out = std::io::stdout().lock();
            let _ = out.write_all(resp.as_bytes());
            let _ = out.write_all(b"\n");
        }
        Err(err) => {
            eprintln!("{{\"ok\":false,\"error\":{}}}", json_escape(err.msg()));
            process::exit(1);
        }
    }
}
