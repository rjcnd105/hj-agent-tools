// Zero-dependency native Rust stdio JSON-RPC 2.0 MCP server for `hj-team mcp`.
// Eliminates idle 62 MiB Node.js processes per agent session (~1.5 MiB RSS in Rust):
// - Serves `initialize`, `ping`, `notifications/*`, `tools/list` in-process (0 Node spawns).
// - Serves broker-native tools (`team_board`, `team_report`, `team_work_queue`, `team_lease`)
//   directly over `hj-teamd` UDS while preserving `stale` fallback and `afterSend` non-retry.
// - Delegates remaining tools and fallbacks to one-shot `node hj-team-mcp.mjs --call-once`
//   on bounded worker threads (preserving caller cwd/env/HC_TERMINAL_ID, 70s timeout, 16 MiB cap).

use std::borrow::Cow;
use std::collections::HashMap;
use std::env;
use std::io::{self, Read, Write};
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::{json_escape, resolve_node_bin, SendErr};

const MCP_TOOLS_JSON: &str = include_str!("hj_team_mcp_tools.json");
const SUPPORTED_PROTOCOL_VERSIONS: &[&str] = &["2024-11-05", "2025-03-26", "2025-06-18", "2025-11-25"];
const DEFAULT_PROTOCOL_VERSION: &str = "2025-03-26";
const MAX_FRAME_BYTES: usize = 4 * 1024 * 1024;
const MAX_HEADER_BYTES: usize = 8192;
const MAX_CLI_STDOUT_BYTES: usize = 16 * 1024 * 1024;
const MAX_CLI_STDERR_BYTES: usize = 64 * 1024;
const CLI_TIMEOUT: Duration = Duration::from_secs(70);
const BROKER_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_INFLIGHT_WORKERS: usize = 16;
const MAX_BATCH_ITEMS: usize = 64;
const MAX_BATCH_RESPONSE_BYTES: usize = 8 * 1024 * 1024;

static REQ_SEQ: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Framing {
    Ndjson,
    ContentLength,
}

// ============================================================================
// Minimal zero-dependency JSON parser preserving exact raw slices
// ============================================================================

#[derive(Debug, Clone)]
enum JsonVal<'a> {
    Null,
    Bool(bool),
    Number,
    Str(String),
    Array(Vec<JsonVal<'a>>),
    Object(HashMap<String, (JsonVal<'a>, &'a str)>),
}

impl<'a> JsonVal<'a> {
    fn as_str(&self) -> Option<&str> {
        match self {
            JsonVal::Str(s) => Some(s.as_str()),
            _ => None,
        }
    }

    fn as_bool(&self) -> Option<bool> {
        match self {
            JsonVal::Bool(b) => Some(*b),
            _ => None,
        }
    }

    fn obj_get(&self, key: &str) -> Option<(&JsonVal<'a>, &'a str)> {
        match self {
            JsonVal::Object(map) => map.get(key).map(|(v, raw)| (v, *raw)),
            _ => None,
        }
    }

    fn obj_str(&self, key: &str) -> Option<&str> {
        self.obj_get(key).and_then(|(v, _)| v.as_str())
    }

    fn obj_bool(&self, key: &str) -> Option<bool> {
        self.obj_get(key).and_then(|(v, _)| v.as_bool())
    }
}

struct JsonParser<'a> {
    src: &'a str,
    bytes: &'a [u8],
    pos: usize,
    depth: usize,
}

impl<'a> JsonParser<'a> {
    fn new(src: &'a str) -> Self {
        Self {
            src,
            bytes: src.as_bytes(),
            pos: 0,
            depth: 0,
        }
    }

    fn skip_ws(&mut self) {
        while self.pos < self.bytes.len()
            && matches!(self.bytes[self.pos], b' ' | b'\t' | b'\n' | b'\r')
        {
            self.pos += 1;
        }
    }

    fn parse_root(mut self) -> Option<(JsonVal<'a>, &'a str)> {
        self.skip_ws();
        let res = self.parse_value()?;
        self.skip_ws();
        if self.pos == self.bytes.len() {
            Some(res)
        } else {
            None
        }
    }

    fn parse_value(&mut self) -> Option<(JsonVal<'a>, &'a str)> {
        self.skip_ws();
        if self.pos >= self.bytes.len() || self.depth > 64 {
            return None;
        }
        let start = self.pos;
        match self.bytes[self.pos] {
            b'n' => {
                if self.src[self.pos..].starts_with("null") {
                    self.pos += 4;
                    Some((JsonVal::Null, &self.src[start..self.pos]))
                } else {
                    None
                }
            }
            b't' => {
                if self.src[self.pos..].starts_with("true") {
                    self.pos += 4;
                    Some((JsonVal::Bool(true), &self.src[start..self.pos]))
                } else {
                    None
                }
            }
            b'f' => {
                if self.src[self.pos..].starts_with("false") {
                    self.pos += 5;
                    Some((JsonVal::Bool(false), &self.src[start..self.pos]))
                } else {
                    None
                }
            }
            b'"' => {
                let s = self.parse_string()?;
                Some((JsonVal::Str(s), &self.src[start..self.pos]))
            }
            b'[' => {
                self.depth += 1;
                self.pos += 1;
                let mut items = Vec::new();
                self.skip_ws();
                if self.pos < self.bytes.len() && self.bytes[self.pos] == b']' {
                    self.pos += 1;
                    self.depth -= 1;
                    return Some((JsonVal::Array(items), &self.src[start..self.pos]));
                }
                loop {
                    let (v, _) = self.parse_value()?;
                    items.push(v);
                    self.skip_ws();
                    if self.pos >= self.bytes.len() {
                        return None;
                    }
                    match self.bytes[self.pos] {
                        b',' => self.pos += 1,
                        b']' => {
                            self.pos += 1;
                            self.depth -= 1;
                            let raw = &self.src[start..self.pos];
                            return Some((JsonVal::Array(items), raw));
                        }
                        _ => return None,
                    }
                }
            }
            b'{' => {
                self.depth += 1;
                self.pos += 1;
                let mut map = HashMap::new();
                self.skip_ws();
                if self.pos < self.bytes.len() && self.bytes[self.pos] == b'}' {
                    self.pos += 1;
                    self.depth -= 1;
                    let raw = &self.src[start..self.pos];
                    return Some((JsonVal::Object(map), raw));
                }
                loop {
                    self.skip_ws();
                    let k = self.parse_string()?;
                    self.skip_ws();
                    if self.pos >= self.bytes.len() || self.bytes[self.pos] != b':' {
                        return None;
                    }
                    self.pos += 1;
                    let (v, vraw) = self.parse_value()?;
                    map.insert(k, (v, vraw));
                    self.skip_ws();
                    if self.pos >= self.bytes.len() {
                        return None;
                    }
                    match self.bytes[self.pos] {
                        b',' => self.pos += 1,
                        b'}' => {
                            self.pos += 1;
                            self.depth -= 1;
                            let raw = &self.src[start..self.pos];
                            return Some((JsonVal::Object(map), raw));
                        }
                        _ => return None,
                    }
                }
            }
            b'-' | b'0'..=b'9' => {
                if self.bytes[self.pos] == b'-' {
                    self.pos += 1;
                }
                let dstart = self.pos;
                while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_digit() {
                    self.pos += 1;
                }
                if self.pos == dstart {
                    return None;
                }
                if self.pos < self.bytes.len() && self.bytes[self.pos] == b'.' {
                    self.pos += 1;
                    let fstart = self.pos;
                    while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_digit() {
                        self.pos += 1;
                    }
                    if self.pos == fstart {
                        return None;
                    }
                }
                if self.pos < self.bytes.len() && matches!(self.bytes[self.pos], b'e' | b'E') {
                    self.pos += 1;
                    if self.pos < self.bytes.len() && matches!(self.bytes[self.pos], b'+' | b'-') {
                        self.pos += 1;
                    }
                    let estart = self.pos;
                    while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_digit() {
                        self.pos += 1;
                    }
                    if self.pos == estart {
                        return None;
                    }
                }
                let raw = &self.src[start..self.pos];
                Some((JsonVal::Number, raw))
            }
            _ => None,
        }
    }

    fn parse_string(&mut self) -> Option<String> {
        if self.pos >= self.bytes.len() || self.bytes[self.pos] != b'"' {
            return None;
        }
        self.pos += 1;
        let mut out = String::new();
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            if b == b'"' {
                self.pos += 1;
                return Some(out);
            }
            if b == b'\\' {
                self.pos += 1;
                if self.pos >= self.bytes.len() {
                    return None;
                }
                match self.bytes[self.pos] {
                    b'"' => { out.push('"'); self.pos += 1; }
                    b'\\' => { out.push('\\'); self.pos += 1; }
                    b'/' => { out.push('/'); self.pos += 1; }
                    b'b' => { out.push('\u{0008}'); self.pos += 1; }
                    b'f' => { out.push('\u{000c}'); self.pos += 1; }
                    b'n' => { out.push('\n'); self.pos += 1; }
                    b'r' => { out.push('\r'); self.pos += 1; }
                    b't' => { out.push('\t'); self.pos += 1; }
                    b'u' => {
                        self.pos += 1;
                        if self.pos + 4 > self.bytes.len() {
                            return None;
                        }
                        let hex = std::str::from_utf8(&self.bytes[self.pos..self.pos + 4]).ok()?;
                        let code = u16::from_str_radix(hex, 16).ok()?;
                        self.pos += 4;
                        if (0xD800..=0xDBFF).contains(&code) {
                            if self.pos + 6 <= self.bytes.len()
                                && self.bytes[self.pos] == b'\\'
                                && self.bytes[self.pos + 1] == b'u'
                            {
                                let hex2 = std::str::from_utf8(&self.bytes[self.pos + 2..self.pos + 6]).ok()?;
                                let low = u16::from_str_radix(hex2, 16).ok()?;
                                if (0xDC00..=0xDFFF).contains(&low) {
                                    self.pos += 6;
                                    let cp = 0x10000
                                        + (((code as u32 - 0xD800) << 10) | (low as u32 - 0xDC00));
                                    out.push(char::from_u32(cp)?);
                                    continue;
                                }
                            }
                            return None;
                        }
                        out.push(char::from_u32(code as u32)?);
                    }
                    _ => return None,
                }
            } else {
                let ch = self.src[self.pos..].chars().next()?;
                out.push(ch);
                self.pos += ch.len_utf8();
            }
        }
        None
    }
}

fn parse_json(src: &str) -> Option<JsonVal<'_>> {
    JsonParser::new(src).parse_root().map(|(v, _)| v)
}

// ============================================================================
// Broker UDS helper (5s timeout, 16 MiB cap, safe pre/post-send split)
// ============================================================================

fn send_broker_frame(sock_path: &str, payload: &str) -> Result<String, SendErr> {
    if !Path::new(sock_path).exists() {
        return Err(SendErr::NotConnected(format!("socket missing: {sock_path}")));
    }
    let mut stream = UnixStream::connect(sock_path)
        .map_err(|e| SendErr::NotConnected(format!("connect {sock_path} failed: {e}")))?;
    let _ = stream.set_read_timeout(Some(BROKER_TIMEOUT));
    let _ = stream.set_write_timeout(Some(BROKER_TIMEOUT));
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
    if resp_len > MAX_CLI_STDOUT_BYTES {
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

enum BrokerOutcome {
    OkData(String),
    RpcError(String),
    Stale,
    NotConnected,
    AfterSendError(String),
}

fn call_broker(sock_path: &str, op: &str, params_json: &str, mutating: bool) -> BrokerOutcome {
    if env::var("HJ_TEAM_NO_BROKER").ok().as_deref() == Some("1") {
        return BrokerOutcome::NotConnected;
    }
    let payload = format!(
        "{{\"id\":1,\"op\":{},\"params\":{params_json}}}",
        json_escape(op)
    );
    match send_broker_frame(sock_path, &payload) {
        Ok(resp) => {
            let Some(val) = parse_json(&resp) else {
                return if mutating {
                    BrokerOutcome::AfterSendError("invalid JSON from broker".into())
                } else {
                    BrokerOutcome::NotConnected
                };
            };
            if val.obj_bool("ok") == Some(true) {
                if let Some((data_val, data_raw)) = val.obj_get("data") {
                    if data_val.obj_bool("stale") == Some(true) {
                        return BrokerOutcome::Stale;
                    }
                    return BrokerOutcome::OkData(data_raw.to_string());
                }
                return BrokerOutcome::OkData("null".to_string());
            }
            let err = val
                .obj_str("error")
                .unwrap_or("broker error")
                .to_string();
            BrokerOutcome::RpcError(err)
        }
        Err(SendErr::NotConnected(_)) => BrokerOutcome::NotConnected,
        Err(SendErr::AfterSend(e)) => {
            if mutating {
                BrokerOutcome::AfterSendError(format!(
                    "Broker error after send on {op} (not retried to avoid duplicate): {e}"
                ))
            } else {
                BrokerOutcome::NotConnected
            }
        }
    }
}

// ============================================================================
// One-shot Node `--call-once` delegation with 70s timeout and 16 MiB cap
// ============================================================================

fn read_capped<R: Read>(mut reader: R, cap: usize) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        match reader.read(&mut chunk) {
            Ok(0) => return Ok(out),
            Ok(n) => {
                if out.len() + n > cap {
                    return Err(format!("output exceeds {cap} bytes"));
                }
                out.extend_from_slice(&chunk[..n]);
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e.to_string()),
        }
    }
}

fn call_node_once(script_path: &str, tool_name: &str, args_raw: &str) -> Result<String, (String, Option<String>)> {
    let mcp_script = Path::new(script_path).with_file_name("hj-team-mcp.mjs");
    let node_bin = resolve_node_bin();
    let mut cmd = Command::new(&node_bin);
    cmd.arg(&mcp_script)
        .arg("--call-once")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(unix)]
    unsafe {
        cmd.pre_exec(|| {
            extern "C" {
                fn setpgid(pid: i32, pgid: i32) -> i32;
            }
            let _ = setpgid(0, 0);
            Ok(())
        });
    }
    let mut child = cmd
        .spawn()
        .map_err(|e| (format!("failed to spawn {node_bin} {}: {e}", mcp_script.display()), None))?;

    let deadline = Instant::now() + CLI_TIMEOUT;
    let req_body = format!(
        "{{\"name\":{},\"arguments\":{args_raw}}}\n",
        json_escape(tool_name)
    );
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(req_body.as_bytes());
    }

    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();
    let out_handle = thread::spawn(move || {
        stdout_pipe
            .map(|p| read_capped(p, MAX_CLI_STDOUT_BYTES))
            .unwrap_or_else(|| Ok(Vec::new()))
    });
    let err_handle = thread::spawn(move || {
        stderr_pipe
            .map(|p| read_capped(p, MAX_CLI_STDERR_BYTES))
            .unwrap_or_else(|| Ok(Vec::new()))
    });

    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) => {
                if Instant::now() >= deadline {
                    let pid = child.id() as i32;
                    #[cfg(unix)]
                    unsafe {
                        extern "C" {
                            fn kill(pid: i32, sig: i32) -> i32;
                        }
                        if pid > 0 {
                            kill(-pid, 9);
                        }
                    }
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err((
                        format!(
                            "Tool {tool_name} timed out after {}s. It may already have taken effect: check team_status or team_board before you repeat it.",
                            CLI_TIMEOUT.as_secs()
                        ),
                        None,
                    ));
                }
                thread::sleep(Duration::from_millis(10));
            }
            Err(e) => return Err((format!("wait failed: {e}"), None)),
        }
    };

    let out_bytes = out_handle
        .join()
        .map_err(|_| ("stdout reader panicked".to_string(), None))?
        .map_err(|e| (format!("stdout read failed: {e}"), None))?;
    let err_bytes = err_handle
        .join()
        .ok()
        .and_then(|r| r.ok())
        .unwrap_or_default();

    let out_str = String::from_utf8_lossy(&out_bytes).trim().to_string();
    if let Some(val) = parse_json(&out_str) {
        if val.obj_bool("ok") == Some(true) {
            let data_raw = val
                .obj_get("data")
                .map(|(_, raw)| raw.to_string())
                .unwrap_or_else(|| "null".to_string());
            return Ok(data_raw);
        }
        let msg = val
            .obj_str("error")
            .unwrap_or("Tool execution failed")
            .to_string();
        let detail = val.obj_get("detail").map(|(_, raw)| raw.to_string());
        return Err((msg, detail));
    }

    let err_str = String::from_utf8_lossy(&err_bytes).trim().to_string();
    let msg = if !err_str.is_empty() {
        err_str
    } else if !out_str.is_empty() {
        out_str
    } else {
        format!("hj-team-mcp --call-once exited with status {status}")
    };
    Err((msg, None))
}

// ============================================================================
// MCP response builders & tool dispatcher
// ============================================================================

/// MCP defines `structuredContent` as an object, and clients reject the whole result otherwise.
/// Same rule as `toolResult` in hj-team-mcp.mjs.
fn as_structured(data_raw: &str) -> Cow<'_, str> {
    match data_raw.trim_start().as_bytes().first() {
        Some(b'{') => Cow::Borrowed(data_raw),
        Some(b'[') => Cow::Owned(format!("{{\"items\":{data_raw}}}")),
        _ => Cow::Owned(format!("{{\"value\":{data_raw}}}")),
    }
}

fn build_tool_ok(id_raw: &str, data_raw: &str) -> String {
    let data_raw = as_structured(data_raw);
    format!(
        "{{\"jsonrpc\":\"2.0\",\"id\":{id_raw},\"result\":{{\"content\":[{{\"type\":\"text\",\"text\":{}}}],\"structuredContent\":{data_raw},\"isError\":false}}}}",
        json_escape(&data_raw)
    )
}

fn build_tool_err(id_raw: &str, msg: &str, detail_raw: Option<&str>) -> String {
    let payload = match detail_raw {
        Some(d) => format!("{{\"error\":{},\"detail\":{d}}}", json_escape(msg)),
        None => format!("{{\"error\":{}}}", json_escape(msg)),
    };
    format!(
        "{{\"jsonrpc\":\"2.0\",\"id\":{id_raw},\"result\":{{\"content\":[{{\"type\":\"text\",\"text\":{}}}],\"isError\":true}}}}",
        json_escape(&payload)
    )
}

fn build_rpc_err(id_raw: &str, code: i32, msg: &str) -> String {
    format!(
        "{{\"jsonrpc\":\"2.0\",\"id\":{id_raw},\"error\":{{\"code\":{code},\"message\":{}}}}}",
        json_escape(msg)
    )
}

enum ToolDispatch {
    Immediate(String),
    DelegateNode {
        id_raw: String,
        tool_name: String,
        args_raw: String,
    },
}

fn dispatch_tool_fast_or_plan(
    sock_path: &str,
    id_raw: &str,
    tool_name: &str,
    args_val: &JsonVal<'_>,
    args_raw: &str,
) -> ToolDispatch {
    match tool_name {
        "team_board" => {
            if let Some(run_id) = args_val.obj_str("runId").filter(|s| !s.is_empty()) {
                let mut params = format!("{{\"runId\":{}", json_escape(run_id));
                if let Some(sl) = args_val.obj_str("slice").filter(|s| !s.is_empty()) {
                    params.push_str(&format!(",\"slice\":{}", json_escape(sl)));
                }
                let all = args_val.obj_bool("all").unwrap_or(false);
                params.push_str(&format!(",\"all\":{all}}}"));
                match call_broker(sock_path, "board.get", &params, false) {
                    BrokerOutcome::OkData(d) => return ToolDispatch::Immediate(build_tool_ok(id_raw, &d)),
                    BrokerOutcome::RpcError(e) => return ToolDispatch::Immediate(build_tool_err(id_raw, &e, None)),
                    BrokerOutcome::Stale | BrokerOutcome::NotConnected | BrokerOutcome::AfterSendError(_) => {}
                }
            }
            ToolDispatch::DelegateNode {
                id_raw: id_raw.to_string(),
                tool_name: tool_name.to_string(),
                args_raw: args_raw.to_string(),
            }
        }
        "team_report" => {
            let run_id = args_val.obj_str("runId").filter(|s| !s.is_empty());
            let from = args_val.obj_str("from").filter(|s| !s.is_empty());
            let has_artifact = args_val
                .obj_str("artifact")
                .map(|s| !s.is_empty())
                .unwrap_or(false);
            let kind_opt = args_val.obj_str("kind").filter(|s| !s.is_empty());
            let has_custom_kind = kind_opt.is_some_and(|k| k != "report");
            let tags_raw = args_val
                .obj_get("tags")
                .and_then(|(v, raw)| matches!(v, JsonVal::Array(items) if !items.is_empty()).then_some(raw));
            let has_tags = tags_raw.is_some();
            let term_caller = env::var("HC_TERMINAL_ID").ok().filter(|s| !s.is_empty());
            let require_auth = term_caller.is_some();
            if !has_artifact && (require_auth || (run_id.is_some() && from.is_some() && !has_custom_kind && !has_tags)) {
                let summary = args_val.obj_str("summary").unwrap_or("");
                let slice_json = match args_val.obj_str("slice").filter(|s| !s.is_empty()) {
                    Some(s) => json_escape(s),
                    None => "null".to_string(),
                };
                let now_ms = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map(|d| d.as_millis())
                    .unwrap_or(0);
                let seq = REQ_SEQ.fetch_add(1, Ordering::Relaxed);
                let req_id = format!("mcp-{now_ms}-{}-{seq}", std::process::id());
                let mut fields = Vec::new();
                if let Some(rid) = run_id {
                    fields.push(format!("\"runId\":{}", json_escape(rid)));
                }
                if let Some(frm) = from {
                    fields.push(format!("\"from\":{}", json_escape(frm)));
                }
                fields.push(format!("\"slice\":{slice_json}"));
                fields.push(format!("\"summary\":{}", json_escape(summary)));
                fields.push(format!("\"requestId\":{}", json_escape(&req_id)));
                if let Some(k) = kind_opt {
                    fields.push(format!("\"kind\":{}", json_escape(k)));
                }
                if let Some(traw) = tags_raw {
                    fields.push(format!("\"tags\":{traw}"));
                }
                if let Some(ref tc) = term_caller {
                    fields.push(format!("\"callerTerminal\":{}", json_escape(tc)));
                }
                let params = format!("{{{}}}", fields.join(","));
                let op = if require_auth { "board.report_auth" } else { "board.report" };
                match call_broker(sock_path, op, &params, true) {
                    BrokerOutcome::OkData(d) => {
                        if !require_auth || d.contains("\"authVerified\":true") {
                            return ToolDispatch::Immediate(build_tool_ok(id_raw, &d));
                        }
                        // Broker did not attest kernel/hc identity (e.g. legacy or mock broker) -> fallback to Node.
                    }
                    BrokerOutcome::RpcError(e) => {
                        if !(require_auth && e.starts_with("FALLBACK_AUTH:")) {
                            return ToolDispatch::Immediate(build_tool_err(id_raw, &e, None));
                        }
                    }
                    BrokerOutcome::AfterSendError(e) => {
                        return ToolDispatch::Immediate(build_tool_err(id_raw, &e, None));
                    }
                    BrokerOutcome::Stale | BrokerOutcome::NotConnected => {}
                }
            }
            ToolDispatch::DelegateNode {
                id_raw: id_raw.to_string(),
                tool_name: tool_name.to_string(),
                args_raw: args_raw.to_string(),
            }
        }
        "team_work_queue" => {
            let action = args_val.obj_str("action").unwrap_or("");
            let op = match action {
                "enqueue" => "work.enqueue",
                "claim" => "work.claim",
                "renew" => "work.renew",
                "complete" => "work.complete",
                "list" => "work.list",
                other => {
                    return ToolDispatch::Immediate(build_tool_err(
                        id_raw,
                        &format!("Unknown work queue action: {other}"),
                        None,
                    ));
                }
            };
            let mutating = action != "list";
            match call_broker(sock_path, op, args_raw, mutating) {
                BrokerOutcome::OkData(d) => ToolDispatch::Immediate(build_tool_ok(id_raw, &d)),
                BrokerOutcome::RpcError(e) | BrokerOutcome::AfterSendError(e) => {
                    ToolDispatch::Immediate(build_tool_err(id_raw, &e, None))
                }
                BrokerOutcome::NotConnected | BrokerOutcome::Stale => ToolDispatch::Immediate(
                    build_tool_err(
                        id_raw,
                        "Local UDS broker is not running (start via `hj-teamd` or `hj-team broker`)",
                        None,
                    ),
                ),
            }
        }
        "team_lease" => {
            let action = args_val.obj_str("action").unwrap_or("");
            let op = match action {
                "acquire" => "lease.acquire",
                "renew" => "lease.renew",
                "release" => "lease.release",
                "list" => "lease.list",
                "check" => "lease.check",
                other => {
                    return ToolDispatch::Immediate(build_tool_err(
                        id_raw,
                        &format!("Unknown lease action: {other}"),
                        None,
                    ));
                }
            };
            let mutating = !matches!(action, "list" | "check");
            match call_broker(sock_path, op, args_raw, mutating) {
                BrokerOutcome::OkData(d) => ToolDispatch::Immediate(build_tool_ok(id_raw, &d)),
                BrokerOutcome::RpcError(e) | BrokerOutcome::AfterSendError(e) => {
                    ToolDispatch::Immediate(build_tool_err(id_raw, &e, None))
                }
                BrokerOutcome::NotConnected | BrokerOutcome::Stale => ToolDispatch::Immediate(
                    build_tool_err(
                        id_raw,
                        "Local UDS broker is not running (start via `hj-teamd` or `hj-team broker`)",
                        None,
                    ),
                ),
            }
        }
        _ => ToolDispatch::DelegateNode {
            id_raw: id_raw.to_string(),
            tool_name: tool_name.to_string(),
            args_raw: args_raw.to_string(),
        },
    }
}

fn write_framed(out: &Arc<Mutex<io::Stdout>>, framing: Framing, payload: &str) {
    let Ok(mut guard) = out.lock() else {
        return;
    };
    let res = match framing {
        Framing::ContentLength => {
            write!(guard, "Content-Length: {}\r\n\r\n{payload}", payload.len())
        }
        Framing::Ndjson => writeln!(guard, "{payload}"),
    };
    if res.is_ok() {
        let _ = guard.flush();
    }
}

fn negotiate_protocol(requested: Option<&str>) -> &'static str {
    if let Some(req) = requested {
        for &v in SUPPORTED_PROTOCOL_VERSIONS {
            if v == req {
                return v;
            }
        }
    }
    DEFAULT_PROTOCOL_VERSION
}

fn find_header_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n")
}

fn parse_content_length_header(head: &str) -> Option<usize> {
    for line in head.split("\r\n") {
        let mut parts = line.splitn(2, ':');
        let k = parts.next()?.trim();
        let v = parts.next()?.trim();
        if k.eq_ignore_ascii_case("content-length") {
            return v.parse::<usize>().ok();
        }
    }
    None
}

fn starts_with_content_length(buf: &[u8]) -> bool {
    let prefix_len = buf.len().min(32);
    let Ok(s) = std::str::from_utf8(&buf[..prefix_len]) else {
        return false;
    };
    let lower = s.to_ascii_lowercase();
    lower.starts_with("content-length:")
}

enum SingleAction {
    None,
    Immediate(String),
    DelegateNode {
        id_raw: String,
        tool_name: String,
        args_raw: String,
    },
}

fn plan_single_request(sock_path: &str, msg: &JsonVal<'_>) -> SingleAction {
    if !matches!(msg, JsonVal::Object(_)) {
        return SingleAction::Immediate(build_rpc_err("null", -32600, "Invalid Request"));
    }
    let id_raw = msg.obj_get("id").map(|(_, raw)| raw);
    let Some(method) = msg.obj_str("method") else {
        return SingleAction::Immediate(build_rpc_err(
            id_raw.unwrap_or("null"),
            -32600,
            "Invalid Request",
        ));
    };
    if id_raw.is_none() {
        return SingleAction::None;
    }
    let id_raw = id_raw.unwrap();

    match method {
        "initialize" => {
            let req_ver = msg
                .obj_get("params")
                .and_then(|(p, _)| p.obj_str("protocolVersion"));
            let version = negotiate_protocol(req_ver);
            SingleAction::Immediate(format!(
                "{{\"jsonrpc\":\"2.0\",\"id\":{id_raw},\"result\":{{\"protocolVersion\":{},\"capabilities\":{{\"tools\":{{}}}},\"serverInfo\":{{\"name\":\"hj-team\",\"version\":\"2.0.0\"}}}}}}",
                json_escape(version)
            ))
        }
        "ping" => SingleAction::Immediate(format!(
            "{{\"jsonrpc\":\"2.0\",\"id\":{id_raw},\"result\":{{}}}}"
        )),
        "tools/list" => SingleAction::Immediate(format!(
            "{{\"jsonrpc\":\"2.0\",\"id\":{id_raw},\"result\":{{\"tools\":{MCP_TOOLS_JSON}}}}}"
        )),
        "tools/call" => {
            let params_val = msg.obj_get("params").map(|(v, _)| v);
            let tool_name = params_val.and_then(|p| p.obj_str("name")).unwrap_or("");
            let empty_obj = JsonVal::Object(HashMap::new());
            let (args_val, args_raw) = params_val
                .and_then(|p| p.obj_get("arguments"))
                .unwrap_or((&empty_obj, "{}"));
            match dispatch_tool_fast_or_plan(sock_path, id_raw, tool_name, args_val, args_raw) {
                ToolDispatch::Immediate(resp) => SingleAction::Immediate(resp),
                ToolDispatch::DelegateNode {
                    id_raw,
                    tool_name,
                    args_raw,
                } => SingleAction::DelegateNode {
                    id_raw,
                    tool_name,
                    args_raw,
                },
            }
        }
        other => SingleAction::Immediate(build_rpc_err(
            id_raw,
            -32601,
            &format!("Method not found: {other}"),
        )),
    }
}

pub fn run_mcp_stdio(sock_path: &str, script_path: &str) -> i32 {
    let stdout = Arc::new(Mutex::new(io::stdout()));
    let inflight = Arc::new(AtomicUsize::new(0));
    let mut worker_handles: Vec<thread::JoinHandle<()>> = Vec::new();
    let mut framing = Framing::Ndjson;
    let mut buf: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 8192];
    let stdin = io::stdin();
    let mut reader = stdin.lock();

    let handle_message = |raw_json: &str, framing: Framing, handles: &mut Vec<thread::JoinHandle<()>>| {
        let Some(msg) = parse_json(raw_json) else {
            let resp = build_rpc_err("null", -32700, "Parse error");
            write_framed(&stdout, framing, &resp);
            return;
        };
        if let JsonVal::Array(items) = msg {
            if items.is_empty() {
                let resp = build_rpc_err("null", -32600, "Invalid Request");
                write_framed(&stdout, framing, &resp);
                return;
            }
            if items.len() > MAX_BATCH_ITEMS {
                let resp = build_rpc_err(
                    "null",
                    -32600,
                    &format!("MCP batch exceeds limit ({MAX_BATCH_ITEMS} items)"),
                );
                write_framed(&stdout, framing, &resp);
                return;
            }
            let mut planned = Vec::with_capacity(items.len());
            let mut has_delegated = false;
            let mut approx_bytes = 2usize;
            for item in &items {
                let action = plan_single_request(sock_path, item);
                match &action {
                    SingleAction::Immediate(s) => {
                        approx_bytes = approx_bytes.saturating_add(s.len() + 1);
                        if approx_bytes > MAX_BATCH_RESPONSE_BYTES {
                            let resp = build_rpc_err(
                                "null",
                                -32600,
                                "MCP batch response exceeds limit",
                            );
                            write_framed(&stdout, framing, &resp);
                            return;
                        }
                    }
                    SingleAction::DelegateNode { .. } => has_delegated = true,
                    SingleAction::None => {}
                }
                planned.push(action);
            }
            if !has_delegated {
                let responses: Vec<String> = planned
                    .into_iter()
                    .filter_map(|a| match a {
                        SingleAction::Immediate(s) => Some(s),
                        _ => None,
                    })
                    .collect();
                if !responses.is_empty() {
                    write_framed(&stdout, framing, &format!("[{}]", responses.join(",")));
                }
                return;
            }
            handles.retain(|h| !h.is_finished());
            if inflight.load(Ordering::Acquire) >= MAX_INFLIGHT_WORKERS {
                let responses: Vec<String> = planned
                    .into_iter()
                    .filter_map(|a| match a {
                        SingleAction::Immediate(s) => Some(s),
                        SingleAction::DelegateNode { id_raw, .. } => Some(build_tool_err(
                            &id_raw,
                            "Too many concurrent CLI tool calls in flight",
                            None,
                        )),
                        SingleAction::None => None,
                    })
                    .collect();
                if !responses.is_empty() {
                    write_framed(&stdout, framing, &format!("[{}]", responses.join(",")));
                }
                return;
            }
            inflight.fetch_add(1, Ordering::AcqRel);
            let out_cl = Arc::clone(&stdout);
            let inf_cl = Arc::clone(&inflight);
            let script_cl = script_path.to_string();
            let h = thread::spawn(move || {
                let mut responses = Vec::new();
                for action in planned {
                    match action {
                        SingleAction::None => {}
                        SingleAction::Immediate(s) => responses.push(s),
                        SingleAction::DelegateNode {
                            id_raw,
                            tool_name,
                            args_raw,
                        } => {
                            let resp = match call_node_once(&script_cl, &tool_name, &args_raw) {
                                Ok(data_raw) => build_tool_ok(&id_raw, &data_raw),
                                Err((msg, detail)) => {
                                    build_tool_err(&id_raw, &msg, detail.as_deref())
                                }
                            };
                            responses.push(resp);
                        }
                    }
                }
                if !responses.is_empty() {
                    write_framed(&out_cl, framing, &format!("[{}]", responses.join(",")));
                }
                inf_cl.fetch_sub(1, Ordering::AcqRel);
            });
            handles.push(h);
            return;
        }

        match plan_single_request(sock_path, &msg) {
            SingleAction::None => {}
            SingleAction::Immediate(resp) => write_framed(&stdout, framing, &resp),
            SingleAction::DelegateNode {
                id_raw,
                tool_name,
                args_raw,
            } => {
                handles.retain(|h| !h.is_finished());
                if inflight.load(Ordering::Acquire) >= MAX_INFLIGHT_WORKERS {
                    let resp = build_tool_err(
                        &id_raw,
                        "Too many concurrent CLI tool calls in flight",
                        None,
                    );
                    write_framed(&stdout, framing, &resp);
                    return;
                }
                inflight.fetch_add(1, Ordering::AcqRel);
                let out_cl = Arc::clone(&stdout);
                let inf_cl = Arc::clone(&inflight);
                let script_cl = script_path.to_string();
                let h = thread::spawn(move || {
                    let resp = match call_node_once(&script_cl, &tool_name, &args_raw) {
                        Ok(data_raw) => build_tool_ok(&id_raw, &data_raw),
                        Err((msg, detail)) => {
                            build_tool_err(&id_raw, &msg, detail.as_deref())
                        }
                    };
                    write_framed(&out_cl, framing, &resp);
                    inf_cl.fetch_sub(1, Ordering::AcqRel);
                });
                handles.push(h);
            }
        }
    };

    let mut aborted = false;
    loop {
        match reader.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                if buf.len() + n > MAX_FRAME_BYTES + MAX_HEADER_BYTES {
                    let resp = build_rpc_err("null", -32600, "MCP input buffer exceeds limit");
                    write_framed(&stdout, framing, &resp);
                    break;
                }
                buf.extend_from_slice(&chunk[..n]);
                while !buf.is_empty() {
                    if starts_with_content_length(&buf) {
                        framing = Framing::ContentLength;
                        let Some(sep) = find_header_end(&buf) else {
                            if buf.len() > MAX_HEADER_BYTES {
                                let resp =
                                    build_rpc_err("null", -32600, "MCP header exceeds limit");
                                write_framed(&stdout, framing, &resp);
                                aborted = true;
                            }
                            break;
                        };
                        let header = String::from_utf8_lossy(&buf[..sep]).into_owned();
                        let Some(body_len) = parse_content_length_header(&header) else {
                            buf.drain(..sep + 4);
                            continue;
                        };
                        if body_len > MAX_FRAME_BYTES {
                            let resp = build_rpc_err(
                                "null",
                                -32600,
                                &format!("MCP Content-Length {body_len} exceeds limit ({MAX_FRAME_BYTES})"),
                            );
                            write_framed(&stdout, framing, &resp);
                            aborted = true;
                            break;
                        }
                        let body_start = sep + 4;
                        if buf.len() < body_start + body_len {
                            break;
                        }
                        let body =
                            String::from_utf8_lossy(&buf[body_start..body_start + body_len])
                                .into_owned();
                        buf.drain(..body_start + body_len);
                        handle_message(&body, framing, &mut worker_handles);
                        continue;
                    }

                    let Some(nl) = buf.iter().position(|&b| b == b'\n') else {
                        if buf.len() > MAX_FRAME_BYTES {
                            let resp = build_rpc_err(
                                "null",
                                -32600,
                                &format!("MCP line exceeds limit ({MAX_FRAME_BYTES})"),
                            );
                            write_framed(&stdout, framing, &resp);
                            aborted = true;
                        }
                        break;
                    };
                    if nl > MAX_FRAME_BYTES {
                        let resp = build_rpc_err(
                            "null",
                            -32600,
                            &format!("MCP line exceeds limit ({MAX_FRAME_BYTES})"),
                        );
                        write_framed(&stdout, framing, &resp);
                        aborted = true;
                        break;
                    }
                    let line = String::from_utf8_lossy(&buf[..nl]).trim().to_string();
                    buf.drain(..=nl);
                    if !line.is_empty() {
                        handle_message(&line, framing, &mut worker_handles);
                    }
                }
                if aborted {
                    break;
                }
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }

    for h in worker_handles {
        let _ = h.join();
    }
    0
}
