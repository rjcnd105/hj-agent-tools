// hj-teamd: Ultra-compact pure-Rust local broker daemon for hj-team.
// Zero external crates: macOS native kqueue single-threaded reactor + dyld system libsqlite3.
// - Transport: Unix Domain Socket (mode 0600), 4-byte u32be binary framing (NDJSON auto-detect)
// - Storage: SQLite 3.54+ WAL + cache_size=-1024 (1 MiB cap) + busy_timeout=5000
//   * Priority deduplicating MQ (P0..P3, in-place dedupe_key collapse)
//   * Atomic Work-Stealing DAG Queue (dependsOn + disjoint Write-Set enforcement)
//   * Advisory File Reservations & Shared Compute Resource Leases (TTL, auto-reap)
//   * Scoped KV state
// - Live Mirror: Non-blocking `hc events --json` pipe on kqueue (0.00% idle CPU, auto-reconnect on Herdr restart)
// - PO Auto-Flush: Debounced idle-boundary `hj-team flush-po` when PO transitions to idle/done
//
// Compile:
//   rustc -C opt-level=z -C lto=fat -C codegen-units=1 -C panic=abort -C strip=symbols \
//     -lsqlite3 skills/hj-team/scripts/hj-teamd.rs -o hj-teamd

#![allow(non_camel_case_types)]

use std::collections::{HashMap, HashSet, VecDeque};
use std::convert::TryInto;
use std::env;
use std::ffi::{CStr, CString};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::os::raw::{c_char, c_int, c_long, c_void};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::io::{AsRawFd, IntoRawFd, RawFd};
use std::os::unix::net::{UnixListener, UnixStream};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::ptr;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

// ============================================================================
// POSIX / macOS kqueue / SQLite3 FFI
// ============================================================================

const EVFILT_READ: i16 = -1;
const EVFILT_WRITE: i16 = -2;
const EVFILT_SIGNAL: i16 = -6;
const EV_ADD: u16 = 0x0001;
const EV_DELETE: u16 = 0x0002;
const EV_ENABLE: u16 = 0x0004;
const EV_EOF: u16 = 0x8000;

const F_GETFL: c_int = 3;
const F_SETFL: c_int = 4;
const O_NONBLOCK: c_int = 4;
const EAGAIN: c_int = 35;
const EINTR: c_int = 4;

const SIGINT: c_int = 2;
const SIGPIPE: c_int = 13;
const SIGTERM: c_int = 15;
const SIG_DFL: usize = 0;
const SIG_IGN: usize = 1;

const LOCK_EX: c_int = 2;
const LOCK_NB: c_int = 4;
const WNOHANG: c_int = 1;
const RUSAGE_SELF: c_int = 0;

mod hj_teamd_auth;

const MAX_CLIENTS: usize = 512;
const MAX_FRAME_BYTES: usize = 4 * 1024 * 1024;
const MAX_INBUF_BYTES: usize = MAX_FRAME_BYTES + 4;
const MAX_OUTBUF_BYTES: usize = 4 * 1024 * 1024;
const INCOMPLETE_FRAME_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_BOARD_CACHE: usize = 8;
const MAX_BOARD_BYTES: u64 = 2 * 1024 * 1024;
const MAX_JSON_DEPTH: usize = 64;

#[repr(C)]
#[derive(Clone, Copy)]
struct Kevent {
    ident: usize,
    filter: i16,
    flags: u16,
    fflags: u32,
    data: isize,
    udata: *mut c_void,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Timespec {
    tv_sec: c_long,
    tv_nsec: c_long,
}

#[repr(C)]
struct Rusage {
    raw: [u8; 144],
}

extern "C" {
    fn kqueue() -> c_int;
    fn kevent(
        kq: c_int,
        changelist: *const Kevent,
        nchanges: c_int,
        eventlist: *mut Kevent,
        nevents: c_int,
        timeout: *const Timespec,
    ) -> c_int;
    fn fcntl(fd: c_int, cmd: c_int, ...) -> c_int;
    fn close(fd: c_int) -> c_int;
    fn signal(sig: c_int, handler: usize) -> usize;
    fn flock(fd: c_int, operation: c_int) -> c_int;
    fn waitpid(pid: c_int, status: *mut c_int, options: c_int) -> c_int;
    fn getrusage(who: c_int, usage: *mut Rusage) -> c_int;
    fn malloc_zone_pressure_relief(zone: *mut c_void, goal: usize) -> usize;
    fn umask(mask: u16) -> u16;
}

fn ensure_private_dir(dir: &Path) -> Result<(), String> {
    fs::create_dir_all(dir).map_err(|e| format!("mkdir {}: {e}", dir.display()))?;
    if let Ok(meta) = fs::metadata(dir) {
        use std::os::unix::fs::MetadataExt;
        // Never chmod sticky shared dirs like /tmp (mode & 01000 != 0)
        if (meta.mode() & 0o1000) == 0 && (meta.mode() & 0o077) != 0 {
            let _ = fs::set_permissions(dir, fs::Permissions::from_mode(0o700));
        }
    }
    Ok(())
}

fn ensure_private_file(path: &Path) -> Result<(), String> {
    if path.exists() {
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))
            .map_err(|e| format!("chmod 0600 {} failed: {e}", path.display()))?;
    }
    Ok(())
}

fn is_valid_run_id(run_id: &str) -> bool {
    !run_id.is_empty()
        && run_id.len() <= 64
        && run_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn release_unused_memory(db: &SqliteDb) {
    let _ = db.exec("PRAGMA shrink_memory;");
    unsafe {
        malloc_zone_pressure_relief(ptr::null_mut(), 0);
    }
}

const SQLITE_OK: c_int = 0;
const SQLITE_ROW: c_int = 100;
const SQLITE_DONE: c_int = 101;
const SQLITE_OPEN_READWRITE: c_int = 0x0000_0002;
const SQLITE_OPEN_CREATE: c_int = 0x0000_0004;
const SQLITE_TRANSIENT: isize = -1;

#[link(name = "sqlite3")]
extern "C" {
    fn sqlite3_open_v2(
        filename: *const c_char,
        pp_db: *mut *mut c_void,
        flags: c_int,
        z_vfs: *const c_char,
    ) -> c_int;
    fn sqlite3_close_v2(db: *mut c_void) -> c_int;
    fn sqlite3_exec(
        db: *mut c_void,
        sql: *const c_char,
        cb: *const c_void,
        arg: *mut c_void,
        errmsg: *mut *mut c_char,
    ) -> c_int;
    fn sqlite3_free(ptr: *mut c_void);
    fn sqlite3_errmsg(db: *mut c_void) -> *const c_char;
    fn sqlite3_prepare_v2(
        db: *mut c_void,
        sql: *const c_char,
        n_byte: c_int,
        pp_stmt: *mut *mut c_void,
        pz_tail: *mut *const c_char,
    ) -> c_int;
    fn sqlite3_step(stmt: *mut c_void) -> c_int;
    fn sqlite3_finalize(stmt: *mut c_void) -> c_int;
    fn sqlite3_bind_text(
        stmt: *mut c_void,
        idx: c_int,
        val: *const c_char,
        n: c_int,
        destructor: isize,
    ) -> c_int;
    fn sqlite3_bind_int64(stmt: *mut c_void, idx: c_int, val: i64) -> c_int;
    fn sqlite3_bind_null(stmt: *mut c_void, idx: c_int) -> c_int;
    fn sqlite3_column_text(stmt: *mut c_void, col: c_int) -> *const u8;
    fn sqlite3_column_bytes(stmt: *mut c_void, col: c_int) -> c_int;
    fn sqlite3_column_int64(stmt: *mut c_void, col: c_int) -> i64;
    fn sqlite3_column_type(stmt: *mut c_void, col: c_int) -> c_int;
    fn sqlite3_last_insert_rowid(db: *mut c_void) -> i64;
    fn sqlite3_changes(db: *mut c_void) -> c_int;
}

const SQLITE_NULL: c_int = 5;

fn set_nonblocking(fd: RawFd) -> Result<(), String> {
    unsafe {
        let flags = fcntl(fd, F_GETFL);
        if flags < 0 {
            return Err("fcntl F_GETFL failed".into());
        }
        if fcntl(fd, F_SETFL, flags | O_NONBLOCK) < 0 {
            return Err("fcntl F_SETFL failed".into());
        }
    }
    Ok(())
}

fn kq_ctl(kq: RawFd, ident: usize, filter: i16, flags: u16) -> bool {
    let ev = Kevent {
        ident,
        filter,
        flags,
        fflags: 0,
        data: 0,
        udata: ptr::null_mut(),
    };
    unsafe { kevent(kq, &ev, 1, ptr::null_mut(), 0, ptr::null()) >= 0 }
}

fn peak_rss_kb() -> i64 {
    unsafe {
        let mut ru = Rusage { raw: [0; 144] };
        if getrusage(RUSAGE_SELF, &mut ru) == 0 {
            // macOS ru_maxrss is at offset 32 and reported in BYTES.
            let bytes = i64::from_ne_bytes(ru.raw[32..40].try_into().unwrap_or([0; 8]));
            return bytes / 1024;
        }
    }
    0
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn now_iso_utc() -> String {
    let ms = now_ms();
    let secs = ms / 1000;
    let millis = (ms % 1000).abs();
    // Civil date from Unix days (Howard Hinnant algorithm)
    let z = secs.div_euclid(86_400) + 719_468;
    let rem = secs.rem_euclid(86_400);
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + if m <= 2 { 1 } else { 0 };
    let hour = rem / 3600;
    let min = (rem % 3600) / 60;
    let sec = rem % 60;
    format!("{year:04}-{m:02}-{d:02}T{hour:02}:{min:02}:{sec:02}.{millis:03}Z")
}

// ============================================================================
// Minimal RFC-8259 JSON Value, Parser & Serializer (zero external crates)
// ============================================================================

#[derive(Clone, Debug)]
enum Json {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(String),
    Arr(Vec<Json>),
    Obj(Vec<(String, Json)>),
}

impl Json {
    fn obj(pairs: Vec<(&str, Json)>) -> Json {
        Json::Obj(pairs.into_iter().map(|(k, v)| (k.to_string(), v)).collect())
    }

    fn get(&self, key: &str) -> Option<&Json> {
        match self {
            Json::Obj(entries) => entries.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    fn as_str(&self) -> Option<&str> {
        match self {
            Json::Str(s) => Some(s.as_str()),
            _ => None,
        }
    }

    fn as_i64(&self) -> Option<i64> {
        match self {
            Json::Int(n) => Some(*n),
            Json::Float(f) => Some(*f as i64),
            _ => None,
        }
    }

    fn as_bool(&self) -> Option<bool> {
        match self {
            Json::Bool(b) => Some(*b),
            _ => None,
        }
    }

    fn as_arr(&self) -> Option<&[Json]> {
        match self {
            Json::Arr(v) => Some(v.as_slice()),
            _ => None,
        }
    }

    fn as_str_vec(&self) -> Vec<String> {
        match self {
            Json::Arr(v) => v.iter().filter_map(|x| x.as_str().map(String::from)).collect(),
            _ => Vec::new(),
        }
    }

    fn to_json_string(&self) -> String {
        let mut out = String::with_capacity(128);
        self.write_to(&mut out);
        out
    }

    fn write_to(&self, out: &mut String) {
        match self {
            Json::Null => out.push_str("null"),
            Json::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
            Json::Int(n) => out.push_str(&n.to_string()),
            Json::Float(f) => {
                if f.is_finite() {
                    out.push_str(&f.to_string());
                } else {
                    out.push_str("null");
                }
            }
            Json::Str(s) => write_json_str(s, out),
            Json::Arr(items) => {
                out.push('[');
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    item.write_to(out);
                }
                out.push(']');
            }
            Json::Obj(entries) => {
                out.push('{');
                for (i, (k, v)) in entries.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    write_json_str(k, out);
                    out.push(':');
                    v.write_to(out);
                }
                out.push('}');
            }
        }
    }
}

fn write_json_str(s: &str, out: &mut String) {
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\x08' => out.push_str("\\b"),
            '\x0c' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
}

struct JsonParser<'a> {
    bytes: &'a [u8],
    pos: usize,
    depth: usize,
}

impl<'a> JsonParser<'a> {
    fn parse(input: &'a str) -> Result<Json, String> {
        let mut p = JsonParser { bytes: input.as_bytes(), pos: 0, depth: 0 };
        let val = p.parse_value()?;
        p.skip_ws();
        if p.pos != p.bytes.len() {
            return Err("trailing bytes in JSON".into());
        }
        Ok(val)
    }

    fn skip_ws(&mut self) {
        while self.pos < self.bytes.len() {
            match self.bytes[self.pos] {
                b' ' | b'\t' | b'\r' | b'\n' => self.pos += 1,
                _ => break,
            }
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn parse_value(&mut self) -> Result<Json, String> {
        self.skip_ws();
        if self.depth >= MAX_JSON_DEPTH {
            return Err("JSON nesting too deep".into());
        }
        match self.peek() {
            Some(b'n') => self.expect_lit(b"null", Json::Null),
            Some(b't') => self.expect_lit(b"true", Json::Bool(true)),
            Some(b'f') => self.expect_lit(b"false", Json::Bool(false)),
            Some(b'"') => self.parse_string().map(Json::Str),
            Some(b'[') => self.parse_array(),
            Some(b'{') => self.parse_object(),
            Some(b'-' | b'0'..=b'9') => self.parse_number(),
            _ => Err(format!("unexpected byte at {}", self.pos)),
        }
    }

    fn expect_lit(&mut self, lit: &[u8], out: Json) -> Result<Json, String> {
        if self.bytes[self.pos..].starts_with(lit) {
            self.pos += lit.len();
            Ok(out)
        } else {
            Err("invalid JSON literal".into())
        }
    }

    fn parse_hex4(&mut self) -> Result<u16, String> {
        if self.pos + 4 > self.bytes.len() {
            return Err("truncated \\u escape".into());
        }
        let s = std::str::from_utf8(&self.bytes[self.pos..self.pos + 4])
            .map_err(|_| "bad utf8 in \\u".to_string())?;
        self.pos += 4;
        u16::from_str_radix(s, 16).map_err(|_| "invalid hex in \\u".to_string())
    }

    fn parse_string(&mut self) -> Result<String, String> {
        if self.peek() != Some(b'"') {
            return Err("expected '\"'".into());
        }
        self.pos += 1;
        let start = self.pos;
        let mut out: Option<String> = None;
        let mut seg_start = start;
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            if b == b'"' {
                let tail = std::str::from_utf8(&self.bytes[seg_start..self.pos])
                    .map_err(|_| "invalid utf8 in string".to_string())?;
                self.pos += 1;
                return Ok(match out {
                    Some(mut buf) => {
                        buf.push_str(tail);
                        buf
                    }
                    None => tail.to_string(),
                });
            }
            if b == b'\\' {
                let buf = out.get_or_insert_with(String::new);
                let chunk = std::str::from_utf8(&self.bytes[seg_start..self.pos])
                    .map_err(|_| "invalid utf8".to_string())?;
                buf.push_str(chunk);
                self.pos += 1;
                if self.pos >= self.bytes.len() {
                    return Err("unterminated escape".into());
                }
                let esc = self.bytes[self.pos];
                self.pos += 1;
                match esc {
                    b'"' => buf.push('"'),
                    b'\\' => buf.push('\\'),
                    b'/' => buf.push('/'),
                    b'b' => buf.push('\x08'),
                    b'f' => buf.push('\x0c'),
                    b'n' => buf.push('\n'),
                    b'r' => buf.push('\r'),
                    b't' => buf.push('\t'),
                    b'u' => {
                        let u1 = self.parse_hex4()?;
                        if (0xD800..=0xDBFF).contains(&u1)
                            && self.pos + 2 <= self.bytes.len()
                            && self.bytes[self.pos] == b'\\'
                            && self.bytes[self.pos + 1] == b'u'
                        {
                            self.pos += 2;
                            let u2 = self.parse_hex4()?;
                            if (0xDC00..=0xDFFF).contains(&u2) {
                                let cp = 0x10000
                                    + (((u1 as u32 - 0xD800) << 10) | (u2 as u32 - 0xDC00));
                                buf.push(char::from_u32(cp).unwrap_or('\u{FFFD}'));
                            } else {
                                buf.push('\u{FFFD}');
                            }
                        } else {
                            buf.push(char::from_u32(u1 as u32).unwrap_or('\u{FFFD}'));
                        }
                    }
                    _ => return Err("unknown JSON escape".into()),
                }
                seg_start = self.pos;
            } else {
                self.pos += 1;
            }
        }
        Err("unterminated JSON string".into())
    }

    fn parse_number(&mut self) -> Result<Json, String> {
        let start = self.pos;
        let mut is_float = false;
        if self.peek() == Some(b'-') {
            self.pos += 1;
        }
        while let Some(b'0'..=b'9') = self.peek() {
            self.pos += 1;
        }
        if self.peek() == Some(b'.') {
            is_float = true;
            self.pos += 1;
            while let Some(b'0'..=b'9') = self.peek() {
                self.pos += 1;
            }
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            is_float = true;
            self.pos += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.pos += 1;
            }
            while let Some(b'0'..=b'9') = self.peek() {
                self.pos += 1;
            }
        }
        let s = std::str::from_utf8(&self.bytes[start..self.pos])
            .map_err(|_| "bad number".to_string())?;
        if !is_float {
            if let Ok(i) = s.parse::<i64>() {
                return Ok(Json::Int(i));
            }
        }
        s.parse::<f64>().map(Json::Float).map_err(|_| "invalid number".into())
    }

    fn parse_array(&mut self) -> Result<Json, String> {
        self.pos += 1; // '['
        self.depth += 1;
        let mut items = Vec::new();
        self.skip_ws();
        if self.peek() == Some(b']') {
            self.pos += 1;
            self.depth -= 1;
            return Ok(Json::Arr(items));
        }
        loop {
            items.push(self.parse_value()?);
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b']') => {
                    self.pos += 1;
                    self.depth -= 1;
                    return Ok(Json::Arr(items));
                }
                _ => return Err("expected ',' or ']' in array".into()),
            }
        }
    }

    fn parse_object(&mut self) -> Result<Json, String> {
        self.pos += 1; // '{'
        self.depth += 1;
        let mut entries = Vec::new();
        self.skip_ws();
        if self.peek() == Some(b'}') {
            self.pos += 1;
            self.depth -= 1;
            return Ok(Json::Obj(entries));
        }
        loop {
            self.skip_ws();
            let k = self.parse_string()?;
            self.skip_ws();
            if self.peek() != Some(b':') {
                return Err("expected ':' in object".into());
            }
            self.pos += 1;
            let v = self.parse_value()?;
            entries.push((k, v));
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b'}') => {
                    self.pos += 1;
                    self.depth -= 1;
                    return Ok(Json::Obj(entries));
                }
                _ => return Err("expected ',' or '}' in object".into()),
            }
        }
    }
}

// ============================================================================
// POSIX Glob & Write-Set / Lease Scope Overlap
// ============================================================================

fn norm_scope(s: &str) -> String {
    let trimmed = s.trim().trim_start_matches("./");
    trimmed.replace('\\', "/")
}

fn glob_match_bytes(pat: &[u8], text: &[u8]) -> bool {
    let (mut pi, mut ti) = (0usize, 0usize);
    let mut star_pi: Option<usize> = None;
    let mut star_ti = 0usize;
    let mut star_cross_slash = false;
    while ti < text.len() {
        if pi < pat.len() && pat[pi] == b'*' {
            let mut dbl = false;
            while pi < pat.len() && pat[pi] == b'*' {
                if pi + 1 < pat.len() && pat[pi + 1] == b'*' {
                    dbl = true;
                }
                pi += 1;
            }
            if dbl && pi < pat.len() && pat[pi] == b'/' {
                // `**/` matches zero or more directories
                if glob_match_bytes(&pat[pi + 1..], &text[ti..]) {
                    return true;
                }
            }
            star_pi = Some(pi);
            star_ti = ti;
            star_cross_slash = dbl;
        } else if pi < pat.len() && (pat[pi] == b'?' && text[ti] != b'/' || pat[pi] == text[ti]) {
            pi += 1;
            ti += 1;
        } else if let Some(sp) = star_pi {
            if !star_cross_slash && text[star_ti] == b'/' {
                return false;
            }
            star_ti += 1;
            ti = star_ti;
            pi = sp;
        } else {
            return false;
        }
    }
    while pi < pat.len() && pat[pi] == b'*' {
        pi += 1;
    }
    pi == pat.len()
}

fn glob_match(pattern: &str, path: &str) -> bool {
    let p = norm_scope(pattern);
    let t = norm_scope(path);
    if p.is_empty() || t.is_empty() {
        return false;
    }
    if p == t {
        return true;
    }
    glob_match_bytes(p.as_bytes(), t.as_bytes())
}

fn static_prefix(scope: &str) -> &str {
    let idx = scope.find(|c| matches!(c, '*' | '?' | '[')).unwrap_or(scope.len());
    scope[..idx].trim_end_matches('/')
}

fn scopes_overlap(a: &str, b: &str) -> bool {
    let na = norm_scope(a);
    let nb = norm_scope(b);
    if na.is_empty() || nb.is_empty() {
        return false;
    }
    if na == nb
        || na.starts_with(&format!("{nb}/"))
        || nb.starts_with(&format!("{na}/"))
        || glob_match(&na, &nb)
        || glob_match(&nb, &na)
    {
        return true;
    }
    let pa = static_prefix(&na);
    let pb = static_prefix(&nb);
    if pa.is_empty() || pb.is_empty() {
        // One side is a root-level wildcard like `**/*.rs`
        return na.contains('*') || nb.contains('*');
    }
    let a_wild = na.contains('*') || na.contains('?');
    let b_wild = nb.contains('*') || nb.contains('?');
    if a_wild && (nb == pa || nb.starts_with(&format!("{pa}/")) || pa.starts_with(&format!("{nb}/"))) {
        return true;
    }
    if b_wild && (na == pb || na.starts_with(&format!("{pb}/")) || pb.starts_with(&format!("{na}/"))) {
        return true;
    }
    if a_wild && b_wild && (pa.starts_with(&format!("{pb}/")) || pb.starts_with(&format!("{pa}/")) || pa == pb) {
        return true;
    }
    false
}

// ============================================================================
// Safe Thin SQLite3 Wrapper (Dynamic macOS libsqlite3.dylib, WAL, 1 MiB cap)
// ============================================================================

struct SqliteDb {
    raw: *mut c_void,
}

enum BindVal<'a> {
    Text(&'a str),
    Int(i64),
    Null,
}

struct SqliteStmt {
    raw: *mut c_void,
}

impl Drop for SqliteStmt {
    fn drop(&mut self) {
        if !self.raw.is_null() {
            unsafe { sqlite3_finalize(self.raw) };
        }
    }
}

impl SqliteStmt {
    fn bind(&self, vals: &[BindVal<'_>]) -> Result<(), String> {
        for (idx, val) in vals.iter().enumerate() {
            let i = (idx + 1) as c_int;
            let rc = unsafe {
                match val {
                    BindVal::Text(s) => sqlite3_bind_text(
                        self.raw,
                        i,
                        s.as_ptr() as *const c_char,
                        s.len() as c_int,
                        SQLITE_TRANSIENT,
                    ),
                    BindVal::Int(n) => sqlite3_bind_int64(self.raw, i, *n),
                    BindVal::Null => sqlite3_bind_null(self.raw, i),
                }
            };
            if rc != SQLITE_OK {
                return Err(format!("sqlite bind failed rc={rc}"));
            }
        }
        Ok(())
    }

    fn step(&self) -> c_int {
        unsafe { sqlite3_step(self.raw) }
    }

    fn next_row(&self, db: &SqliteDb) -> Result<bool, String> {
        let rc = self.step();
        if rc == SQLITE_ROW {
            Ok(true)
        } else if rc == SQLITE_DONE {
            Ok(false)
        } else {
            Err(format!("sqlite step rc={rc}: {}", db.last_error()))
        }
    }

    fn col_str(&self, col: c_int) -> Option<String> {
        unsafe {
            if sqlite3_column_type(self.raw, col) == SQLITE_NULL {
                return None;
            }
            let ptr = sqlite3_column_text(self.raw, col);
            let len = sqlite3_column_bytes(self.raw, col);
            if ptr.is_null() || len < 0 {
                return None;
            }
            let slice = std::slice::from_raw_parts(ptr, len as usize);
            Some(String::from_utf8_lossy(slice).into_owned())
        }
    }

    fn col_i64(&self, col: c_int) -> i64 {
        unsafe { sqlite3_column_int64(self.raw, col) }
    }
}

impl Drop for SqliteDb {
    fn drop(&mut self) {
        if !self.raw.is_null() {
            unsafe { sqlite3_close_v2(self.raw) };
            self.raw = ptr::null_mut();
        }
    }
}

impl SqliteDb {
    fn open(path: &str) -> Result<Self, String> {
        if path != ":memory:" {
            if let Some(parent) = Path::new(path).parent() {
                ensure_private_dir(parent)?;
            }
        }
        let cpath = CString::new(path).map_err(|_| "invalid db path".to_string())?;
        let mut raw: *mut c_void = ptr::null_mut();
        let rc = unsafe {
            let prev_mask = umask(0o077);
            let r = sqlite3_open_v2(
                cpath.as_ptr(),
                &mut raw,
                SQLITE_OPEN_READWRITE | SQLITE_OPEN_CREATE,
                ptr::null(),
            );
            umask(prev_mask);
            r
        };
        if rc != SQLITE_OK || raw.is_null() {
            let msg = if !raw.is_null() {
                let s = unsafe { CStr::from_ptr(sqlite3_errmsg(raw)).to_string_lossy().into_owned() };
                unsafe { sqlite3_close_v2(raw) };
                s
            } else {
                format!("sqlite open rc={rc}")
            };
            return Err(msg);
        }
        let db = SqliteDb { raw };
        db.exec(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             PRAGMA cache_size = -1024;
             PRAGMA temp_store = MEMORY;
             PRAGMA wal_autocheckpoint = 200;
             PRAGMA busy_timeout = 5000;

             CREATE TABLE IF NOT EXISTS mq (
               id INTEGER PRIMARY KEY AUTOINCREMENT,
               run_id TEXT NOT NULL,
               topic TEXT NOT NULL,
               priority INTEGER NOT NULL DEFAULT 2,
               target TEXT NOT NULL,
               dedupe_key TEXT,
               status TEXT NOT NULL DEFAULT 'pending',
               payload_json TEXT NOT NULL,
               created_at INTEGER NOT NULL,
               updated_at INTEGER NOT NULL
             );
             CREATE INDEX IF NOT EXISTS idx_mq_pull ON mq(run_id, target, status, priority, id);
             CREATE INDEX IF NOT EXISTS idx_mq_dedupe ON mq(run_id, target, status, dedupe_key);

             CREATE TABLE IF NOT EXISTS work_queue (
               id INTEGER PRIMARY KEY AUTOINCREMENT,
               run_id TEXT NOT NULL,
               slice_id TEXT NOT NULL,
               priority INTEGER NOT NULL DEFAULT 5,
               depends_on_json TEXT NOT NULL DEFAULT '[]',
               owns_json TEXT NOT NULL DEFAULT '[]',
               tags_json TEXT NOT NULL DEFAULT '[]',
               payload_json TEXT NOT NULL,
               status TEXT NOT NULL DEFAULT 'pending',
               owner TEXT,
               lease_until INTEGER,
               gen INTEGER NOT NULL DEFAULT 0,
               created_at INTEGER NOT NULL,
               updated_at INTEGER NOT NULL,
               UNIQUE(run_id, slice_id)
             );
             CREATE INDEX IF NOT EXISTS idx_work_status ON work_queue(run_id, status, priority, id);

             CREATE TABLE IF NOT EXISTS kv_state (
               run_id TEXT NOT NULL,
               ns TEXT NOT NULL,
               key TEXT NOT NULL,
               value_json TEXT NOT NULL,
               updated_at INTEGER NOT NULL,
               PRIMARY KEY (run_id, ns, key)
             );

             CREATE TABLE IF NOT EXISTS leases (
               id INTEGER PRIMARY KEY AUTOINCREMENT,
               run_id TEXT NOT NULL,
               kind TEXT NOT NULL DEFAULT 'file',
               pattern TEXT NOT NULL,
               owner TEXT NOT NULL,
               exclusive INTEGER NOT NULL DEFAULT 1,
               reason TEXT NOT NULL DEFAULT '',
               expires_at INTEGER NOT NULL,
               created_at INTEGER NOT NULL,
               updated_at INTEGER NOT NULL,
               UNIQUE(run_id, kind, pattern, owner)
             );
             CREATE INDEX IF NOT EXISTS idx_leases_active ON leases(run_id, kind, expires_at);",
        )?;
        // Idempotent migration: add `gen` generation column to existing work_queue DBs.
        {
            let info = db.prepare("PRAGMA table_info(work_queue)")?;
            let mut has_gen = false;
            while info.next_row(&db)? {
                if info.col_str(1).as_deref() == Some("gen") {
                    has_gen = true;
                    break;
                }
            }
            drop(info);
            if !has_gen {
                db.exec("ALTER TABLE work_queue ADD COLUMN gen INTEGER NOT NULL DEFAULT 0;")?;
            }
        }
        if path != ":memory:" {
            ensure_private_file(Path::new(path))?;
            let wal = PathBuf::from(format!("{path}-wal"));
            let shm = PathBuf::from(format!("{path}-shm"));
            let _ = ensure_private_file(&wal);
            let _ = ensure_private_file(&shm);
        }
        Ok(db)
    }

    fn last_error(&self) -> String {
        unsafe { CStr::from_ptr(sqlite3_errmsg(self.raw)).to_string_lossy().into_owned() }
    }

    fn exec(&self, sql: &str) -> Result<(), String> {
        let csql = CString::new(sql).map_err(|_| "nul in sql".to_string())?;
        let mut errmsg: *mut c_char = ptr::null_mut();
        let rc = unsafe {
            sqlite3_exec(self.raw, csql.as_ptr(), ptr::null(), ptr::null_mut(), &mut errmsg)
        };
        if rc != SQLITE_OK {
            let msg = if !errmsg.is_null() {
                let s = unsafe { CStr::from_ptr(errmsg).to_string_lossy().into_owned() };
                unsafe { sqlite3_free(errmsg as *mut c_void) };
                s
            } else {
                self.last_error()
            };
            return Err(msg);
        }
        Ok(())
    }

    fn prepare(&self, sql: &str) -> Result<SqliteStmt, String> {
        let mut stmt: *mut c_void = ptr::null_mut();
        let rc = unsafe {
            sqlite3_prepare_v2(
                self.raw,
                sql.as_ptr() as *const c_char,
                sql.len() as c_int,
                &mut stmt,
                ptr::null_mut(),
            )
        };
        if rc != SQLITE_OK || stmt.is_null() {
            return Err(self.last_error());
        }
        Ok(SqliteStmt { raw: stmt })
    }

    fn run_stmt(&self, sql: &str, vals: &[BindVal<'_>]) -> Result<i64, String> {
        let stmt = self.prepare(sql)?;
        stmt.bind(vals)?;
        let rc = stmt.step();
        if rc != SQLITE_DONE && rc != SQLITE_ROW {
            return Err(self.last_error());
        }
        Ok(unsafe { sqlite3_last_insert_rowid(self.raw) })
    }

    fn changes(&self) -> i64 {
        unsafe { sqlite3_changes(self.raw) as i64 }
    }

    // ---- MQ ops ----
    fn mq_push(&self, params: &Json) -> Result<Json, String> {
        let run_id = params.get("runId").and_then(Json::as_str).ok_or("runId required")?;
        let topic = params.get("topic").and_then(Json::as_str).unwrap_or("msg");
        let priority = params.get("priority").and_then(Json::as_i64).unwrap_or(2);
        let target = params.get("target").and_then(Json::as_str).unwrap_or("parent");
        let dedupe_key = params.get("dedupeKey").and_then(Json::as_str);
        let payload_json = params
            .get("payload")
            .map(Json::to_json_string)
            .unwrap_or_else(|| "{}".to_string());
        let now = now_ms();

        if let Some(dk) = dedupe_key {
            let find = self.prepare(
                "SELECT id FROM mq WHERE run_id = ? AND target = ? AND status = 'pending' AND dedupe_key = ? LIMIT 1",
            )?;
            find.bind(&[BindVal::Text(run_id), BindVal::Text(target), BindVal::Text(dk)])?;
            if find.step() == SQLITE_ROW {
                let id = find.col_i64(0);
                self.run_stmt(
                    "UPDATE mq SET priority = MIN(priority, ?), topic = ?, payload_json = ?, updated_at = ? WHERE id = ?",
                    &[
                        BindVal::Int(priority),
                        BindVal::Text(topic),
                        BindVal::Text(&payload_json),
                        BindVal::Int(now),
                        BindVal::Int(id),
                    ],
                )?;
                return Ok(Json::obj(vec![
                    ("id", Json::Int(id)),
                    ("deduplicated", Json::Bool(true)),
                    ("priority", Json::Int(priority)),
                    ("target", Json::Str(target.into())),
                ]));
            }
        }
        let dk_bind = match dedupe_key {
            Some(s) => BindVal::Text(s),
            None => BindVal::Null,
        };
        let id = self.run_stmt(
            "INSERT INTO mq(run_id, topic, priority, target, dedupe_key, status, payload_json, created_at, updated_at) VALUES (?, ?, ?, ?, ?, 'pending', ?, ?, ?)",
            &[
                BindVal::Text(run_id),
                BindVal::Text(topic),
                BindVal::Int(priority),
                BindVal::Text(target),
                dk_bind,
                BindVal::Text(&payload_json),
                BindVal::Int(now),
                BindVal::Int(now),
            ],
        )?;
        Ok(Json::obj(vec![
            ("id", Json::Int(id)),
            ("deduplicated", Json::Bool(false)),
            ("priority", Json::Int(priority)),
            ("target", Json::Str(target.into())),
        ]))
    }

    fn mq_pull(&self, params: &Json) -> Result<Json, String> {
        let run_id = params.get("runId").and_then(Json::as_str).ok_or("runId required")?;
        let target = params.get("target").and_then(Json::as_str).unwrap_or("parent");
        let limit = params.get("limit").and_then(Json::as_i64).unwrap_or(50).clamp(1, 500);
        let pop = params.get("pop").and_then(Json::as_bool).unwrap_or(false);
        let max_bytes = params
            .get("maxBytes")
            .and_then(Json::as_i64)
            .map(|n| (n as usize).clamp(4096, MAX_FRAME_BYTES - 65_536))
            .unwrap_or(MAX_FRAME_BYTES - 65_536);

        if pop {
            self.exec("BEGIN IMMEDIATE")?;
        }
        let res = (|| -> Result<Json, String> {
            let stmt = self.prepare(
                "SELECT id, topic, priority, target, dedupe_key, payload_json, created_at, updated_at FROM mq WHERE run_id = ? AND target = ? AND status = 'pending' ORDER BY priority ASC, id ASC LIMIT ?",
            )?;
            stmt.bind(&[BindVal::Text(run_id), BindVal::Text(target), BindVal::Int(limit)])?;
            let mut items = Vec::new();
            let mut ids = Vec::new();
            let mut approx_bytes: usize = 256;
            let mut truncated = false;
            while stmt.next_row(self)? {
                let id = stmt.col_i64(0);
                let payload_str = stmt.col_str(5).unwrap_or_else(|| "{}".into());
                let payload = JsonParser::parse(&payload_str)
                    .map_err(|e| format!("corrupt mq payload id={id}: {e}"))?;
                let item = Json::obj(vec![
                    ("id", Json::Int(id)),
                    ("topic", Json::Str(stmt.col_str(1).unwrap_or_default())),
                    ("priority", Json::Int(stmt.col_i64(2))),
                    ("target", Json::Str(stmt.col_str(3).unwrap_or_default())),
                    (
                        "dedupeKey",
                        stmt.col_str(4).map(Json::Str).unwrap_or(Json::Null),
                    ),
                    ("payload", payload),
                    ("createdAt", Json::Int(stmt.col_i64(6))),
                    ("updatedAt", Json::Int(stmt.col_i64(7))),
                ]);
                let item_len = item.to_json_string().len() + 2;
                if approx_bytes + item_len > max_bytes {
                    if items.is_empty() {
                        return Err(format!(
                            "mq item id={id} ({item_len} bytes) exceeds frame budget ({max_bytes} bytes); not popped"
                        ));
                    }
                    truncated = true;
                    break;
                }
                approx_bytes += item_len;
                ids.push(id);
                items.push(item);
            }
            drop(stmt);

            let count = items.len() as i64;
            let result = Json::obj(vec![
                ("items", Json::Arr(items)),
                ("count", Json::Int(count)),
                ("popped", Json::Bool(pop)),
                ("truncated", Json::Bool(truncated)),
            ]);
            let serialized_len = result.to_json_string().len() + 128;
            if serialized_len > MAX_FRAME_BYTES {
                return Err(format!(
                    "mq.pull batch ({serialized_len} bytes) exceeds MAX_FRAME_BYTES; not popped"
                ));
            }

            if pop && !ids.is_empty() {
                let now = now_ms();
                let prune_before = now - 3_600_000;
                for id in &ids {
                    self.run_stmt(
                        "UPDATE mq SET status = 'delivered', updated_at = ? WHERE id = ? AND status = 'pending'",
                        &[BindVal::Int(now), BindVal::Int(*id)],
                    )?;
                }
                let _ = self.run_stmt(
                    "DELETE FROM mq WHERE status = 'delivered' AND updated_at < ?",
                    &[BindVal::Int(prune_before)],
                );
            }
            Ok(result)
        })();

        if pop {
            match res {
                Ok(val) => {
                    if let Err(e) = self.exec("COMMIT") {
                        let _ = self.exec("ROLLBACK");
                        return Err(e);
                    }
                    Ok(val)
                }
                Err(e) => {
                    let _ = self.exec("ROLLBACK");
                    Err(e)
                }
            }
        } else {
            res
        }
    }

    fn mq_pending_count(&self, run_id: &str, target: &str) -> i64 {
        let Ok(stmt) = self.prepare(
            "SELECT COUNT(*) FROM mq WHERE run_id = ? AND target = ? AND status = 'pending'",
        ) else {
            return 0;
        };
        if stmt.bind(&[BindVal::Text(run_id), BindVal::Text(target)]).is_err() {
            return 0;
        }
        if stmt.step() == SQLITE_ROW {
            stmt.col_i64(0)
        } else {
            0
        }
    }

    // ---- Work-Stealing DAG Queue ops ----
    fn work_enqueue(&self, params: &Json) -> Result<Json, String> {
        let run_id = params.get("runId").and_then(Json::as_str).ok_or("runId required")?;
        let slice_id = params.get("sliceId").and_then(Json::as_str).ok_or("sliceId required")?;
        let priority = params.get("priority").and_then(Json::as_i64).unwrap_or(5);
        let deps = params
            .get("dependsOn")
            .map(Json::to_json_string)
            .unwrap_or_else(|| "[]".into());
        let owns = params
            .get("owns")
            .map(Json::to_json_string)
            .unwrap_or_else(|| "[]".into());
        let tags = params
            .get("tags")
            .map(Json::to_json_string)
            .unwrap_or_else(|| "[]".into());
        let payload = params
            .get("payload")
            .map(Json::to_json_string)
            .unwrap_or_else(|| "{}".into());
        let now = now_ms();
        let id = self.run_stmt(
            "INSERT INTO work_queue(run_id, slice_id, priority, depends_on_json, owns_json, tags_json, payload_json, status, owner, lease_until, created_at, updated_at) VALUES (?, ?, ?, ?, ?, ?, ?, 'pending', NULL, NULL, ?, ?)",
            &[
                BindVal::Text(run_id),
                BindVal::Text(slice_id),
                BindVal::Int(priority),
                BindVal::Text(&deps),
                BindVal::Text(&owns),
                BindVal::Text(&tags),
                BindVal::Text(&payload),
                BindVal::Int(now),
                BindVal::Int(now),
            ],
        )?;
        Ok(Json::obj(vec![
            ("id", Json::Int(id)),
            ("runId", Json::Str(run_id.into())),
            ("sliceId", Json::Str(slice_id.into())),
            ("priority", Json::Int(priority)),
            ("status", Json::Str("pending".into())),
        ]))
    }

    fn work_rows(&self, run_id: &str) -> Result<Vec<WorkRow>, String> {
        let stmt = self.prepare(
            "SELECT id, slice_id, priority, depends_on_json, owns_json, tags_json, payload_json, status, owner, lease_until, gen FROM work_queue WHERE run_id = ? ORDER BY priority ASC, id ASC",
        )?;
        stmt.bind(&[BindVal::Text(run_id)])?;
        let mut rows = Vec::new();
        while stmt.next_row(self)? {
            let id = stmt.col_i64(0);
            let deps_raw = stmt.col_str(3).unwrap_or_else(|| "[]".into());
            let owns_raw = stmt.col_str(4).unwrap_or_else(|| "[]".into());
            let tags_raw = stmt.col_str(5).unwrap_or_else(|| "[]".into());
            let payload_raw = stmt.col_str(6).unwrap_or_else(|| "{}".into());
            let depends_on = JsonParser::parse(&deps_raw)
                .map_err(|e| format!("corrupt depends_on_json id={id}: {e}"))?
                .as_str_vec();
            let owns = JsonParser::parse(&owns_raw)
                .map_err(|e| format!("corrupt owns_json id={id}: {e}"))?
                .as_str_vec();
            let tags = JsonParser::parse(&tags_raw)
                .map_err(|e| format!("corrupt tags_json id={id}: {e}"))?
                .as_str_vec();
            let payload = JsonParser::parse(&payload_raw)
                .map_err(|e| format!("corrupt payload_json id={id}: {e}"))?;
            let lease_until = unsafe {
                if sqlite3_column_type(stmt.raw, 9) == SQLITE_NULL {
                    None
                } else {
                    Some(stmt.col_i64(9))
                }
            };
            rows.push(WorkRow {
                id,
                slice_id: stmt.col_str(1).unwrap_or_default(),
                priority: stmt.col_i64(2),
                depends_on,
                owns,
                tags,
                payload,
                status: stmt.col_str(7).unwrap_or_else(|| "pending".into()),
                owner: stmt.col_str(8),
                lease_until,
                gen: stmt.col_i64(10),
            });
        }
        Ok(rows)
    }

    fn work_claim(&self, params: &Json) -> Result<Json, String> {
        let run_id = params.get("runId").and_then(Json::as_str).ok_or("runId required")?;
        let worker = params.get("worker").and_then(Json::as_str).ok_or("worker required")?;
        let caps: HashSet<String> = params
            .get("capabilities")
            .map(|j| j.as_str_vec().into_iter().map(|s| s.to_lowercase()).collect())
            .unwrap_or_default();
        let isolate = params.get("isolateWorktree").and_then(Json::as_bool).unwrap_or(false);
        let lease_ms = params.get("leaseMs").and_then(Json::as_i64).unwrap_or(600_000).clamp(1_000, 86_400_000);
        let now = now_ms();

        self.exec("BEGIN IMMEDIATE")?;
        let res = (|| -> Result<Json, String> {
            self.run_stmt(
                "UPDATE work_queue SET status = 'pending', owner = NULL, lease_until = NULL, updated_at = ? WHERE run_id = ? AND status = 'claimed' AND lease_until IS NOT NULL AND lease_until <= ?",
                &[BindVal::Int(now), BindVal::Text(run_id), BindVal::Int(now)],
            )?;
            let rows = self.work_rows(run_id)?;
            let done_set: HashSet<&str> = rows
                .iter()
                .filter(|r| r.status == "done")
                .map(|r| r.slice_id.as_str())
                .collect();
            let mut active_owns: Vec<String> = if isolate {
                Vec::new()
            } else {
                rows.iter()
                    .filter(|r| r.status == "claimed")
                    .flat_map(|r| r.owns.iter().cloned())
                    .collect()
            };
            if !isolate {
                let lstmt = self.prepare(
                    "SELECT pattern, owner FROM leases WHERE run_id = ? AND kind = 'file' AND exclusive = 1 AND expires_at > ?",
                )?;
                lstmt.bind(&[BindVal::Text(run_id), BindVal::Int(now)])?;
                while lstmt.next_row(self)? {
                    let owner = lstmt.col_str(1).unwrap_or_default();
                    if owner != worker {
                        if let Some(pat) = lstmt.col_str(0) {
                            active_owns.push(pat);
                        }
                    }
                }
            }

            let mut chosen: Option<&WorkRow> = None;
            let mut blocked_deps = 0i64;
            let mut blocked_ws = 0i64;
            for r in &rows {
                if r.status != "pending" {
                    continue;
                }
                if r.depends_on.iter().any(|d| !done_set.contains(d.as_str())) {
                    blocked_deps += 1;
                    continue;
                }
                if !caps.is_empty()
                    && !r.tags.is_empty()
                    && !r.tags.iter().any(|t| caps.contains(&t.to_lowercase()))
                {
                    continue;
                }
                if !isolate && !r.owns.is_empty() && !active_owns.is_empty() {
                    let overlap = r
                        .owns
                        .iter()
                        .any(|a| active_owns.iter().any(|b| scopes_overlap(a, b)));
                    if overlap {
                        blocked_ws += 1;
                        continue;
                    }
                }
                chosen = Some(r);
                break;
            }

            let Some(c) = chosen else {
                return Ok(Json::obj(vec![
                    ("claimed", Json::Bool(false)),
                    ("slice", Json::Null),
                    ("blockedByDeps", Json::Int(blocked_deps)),
                    ("blockedByWriteSet", Json::Int(blocked_ws)),
                ]));
            };

            let lease_until = now + lease_ms;
            let next_gen = c.gen + 1;
            self.run_stmt(
                "UPDATE work_queue SET status = 'claimed', owner = ?, lease_until = ?, gen = ?, updated_at = ? WHERE id = ? AND status = 'pending'",
                &[
                    BindVal::Text(worker),
                    BindVal::Int(lease_until),
                    BindVal::Int(next_gen),
                    BindVal::Int(now),
                    BindVal::Int(c.id),
                ],
            )?;
            if self.changes() != 1 {
                return Err(format!("Concurrent claim conflict on slice {}", c.slice_id));
            }

            Ok(Json::obj(vec![
                ("claimed", Json::Bool(true)),
                (
                    "slice",
                    Json::obj(vec![
                        ("id", Json::Int(c.id)),
                        ("sliceId", Json::Str(c.slice_id.clone())),
                        ("priority", Json::Int(c.priority)),
                        ("owner", Json::Str(worker.into())),
                        ("gen", Json::Int(next_gen)),
                        ("leaseUntil", Json::Int(lease_until)),
                        (
                            "dependsOn",
                            Json::Arr(c.depends_on.iter().cloned().map(Json::Str).collect()),
                        ),
                        ("owns", Json::Arr(c.owns.iter().cloned().map(Json::Str).collect())),
                        ("tags", Json::Arr(c.tags.iter().cloned().map(Json::Str).collect())),
                        ("payload", c.payload.clone()),
                    ]),
                ),
            ]))
        })();

        match res {
            Ok(val) => {
                if let Err(e) = self.exec("COMMIT") {
                    let _ = self.exec("ROLLBACK");
                    return Err(e);
                }
                Ok(val)
            }
            Err(e) => {
                let _ = self.exec("ROLLBACK");
                Err(e)
            }
        }
    }

    fn work_renew(&self, params: &Json) -> Result<Json, String> {
        let run_id = params.get("runId").and_then(Json::as_str).ok_or("runId required")?;
        let slice_id = params.get("sliceId").and_then(Json::as_str).ok_or("sliceId required")?;
        let worker = params.get("worker").and_then(Json::as_str).ok_or("worker required")?;
        let gen = params.get("gen").and_then(Json::as_i64);
        let lease_ms = params
            .get("leaseMs")
            .and_then(Json::as_i64)
            .unwrap_or(600_000)
            .clamp(1_000, 86_400_000);
        let now = now_ms();
        let lease_until = now + lease_ms;
        if let Some(g) = gen {
            self.run_stmt(
                "UPDATE work_queue SET lease_until = ?, updated_at = ? WHERE run_id = ? AND slice_id = ? AND status = 'claimed' AND owner = ? AND gen = ? AND (lease_until IS NULL OR lease_until > ?)",
                &[
                    BindVal::Int(lease_until),
                    BindVal::Int(now),
                    BindVal::Text(run_id),
                    BindVal::Text(slice_id),
                    BindVal::Text(worker),
                    BindVal::Int(g),
                    BindVal::Int(now),
                ],
            )?;
        } else {
            self.run_stmt(
                "UPDATE work_queue SET lease_until = ?, updated_at = ? WHERE run_id = ? AND slice_id = ? AND status = 'claimed' AND owner = ? AND (lease_until IS NULL OR lease_until > ?)",
                &[
                    BindVal::Int(lease_until),
                    BindVal::Int(now),
                    BindVal::Text(run_id),
                    BindVal::Text(slice_id),
                    BindVal::Text(worker),
                    BindVal::Int(now),
                ],
            )?;
        }
        if self.changes() != 1 {
            return Err(format!("Cannot renew slice {slice_id}: lease expired, unowned, or generation mismatch for {worker}"));
        }
        Ok(Json::obj(vec![
            ("renewed", Json::Bool(true)),
            ("runId", Json::Str(run_id.into())),
            ("sliceId", Json::Str(slice_id.into())),
            ("owner", Json::Str(worker.into())),
            ("gen", gen.map(Json::Int).unwrap_or(Json::Null)),
            ("leaseUntil", Json::Int(lease_until)),
        ]))
    }

    fn work_complete(&self, params: &Json) -> Result<Json, String> {
        let run_id = params.get("runId").and_then(Json::as_str).ok_or("runId required")?;
        let slice_id = params.get("sliceId").and_then(Json::as_str).ok_or("sliceId required")?;
        let status = params.get("status").and_then(Json::as_str).unwrap_or("done");
        let owner = params.get("worker").or_else(|| params.get("owner")).and_then(Json::as_str);
        let gen = params.get("gen").and_then(Json::as_i64);
        let force = params.get("force").and_then(Json::as_bool).unwrap_or(false);
        let now = now_ms();

        self.exec("BEGIN IMMEDIATE")?;
        let res = (|| -> Result<Json, String> {
            if force {
                self.run_stmt(
                    "UPDATE work_queue SET status = ?, updated_at = ? WHERE run_id = ? AND slice_id = ?",
                    &[
                        BindVal::Text(status),
                        BindVal::Int(now),
                        BindVal::Text(run_id),
                        BindVal::Text(slice_id),
                    ],
                )?;
            } else {
                let Some(own) = owner.filter(|s| !s.is_empty()) else {
                    return Err("worker required for work.complete (or pass force:true for PO override)".into());
                };
                if let Some(g) = gen {
                    self.run_stmt(
                        "UPDATE work_queue SET status = ?, updated_at = ? WHERE run_id = ? AND slice_id = ? AND status = 'claimed' AND owner = ? AND gen = ? AND (lease_until IS NULL OR lease_until > ?)",
                        &[
                            BindVal::Text(status),
                            BindVal::Int(now),
                            BindVal::Text(run_id),
                            BindVal::Text(slice_id),
                            BindVal::Text(own),
                            BindVal::Int(g),
                            BindVal::Int(now),
                        ],
                    )?;
                } else {
                    self.run_stmt(
                        "UPDATE work_queue SET status = ?, updated_at = ? WHERE run_id = ? AND slice_id = ? AND status = 'claimed' AND owner = ? AND (lease_until IS NULL OR lease_until > ?)",
                        &[
                            BindVal::Text(status),
                            BindVal::Int(now),
                            BindVal::Text(run_id),
                            BindVal::Text(slice_id),
                            BindVal::Text(own),
                            BindVal::Int(now),
                        ],
                    )?;
                }
            }
            if self.changes() != 1 {
                return Err(format!(
                    "Conflict completing work slice {slice_id} in run {run_id}: not actively claimed by caller or lease expired/generation mismatch"
                ));
            }
            let rows = self.work_rows(run_id)?;
            let done_set: HashSet<&str> = rows
                .iter()
                .filter(|r| r.status == "done")
                .map(|r| r.slice_id.as_str())
                .collect();
            let ready: Vec<Json> = rows
                .iter()
                .filter(|r| r.status == "pending" && r.depends_on.iter().all(|d| done_set.contains(d.as_str())))
                .map(|r| Json::Str(r.slice_id.clone()))
                .collect();
            Ok(Json::obj(vec![
                ("runId", Json::Str(run_id.into())),
                ("sliceId", Json::Str(slice_id.into())),
                ("status", Json::Str(status.into())),
                ("readyQueue", Json::Arr(ready)),
            ]))
        })();

        match res {
            Ok(val) => {
                if let Err(e) = self.exec("COMMIT") {
                    let _ = self.exec("ROLLBACK");
                    return Err(e);
                }
                Ok(val)
            }
            Err(e) => {
                let _ = self.exec("ROLLBACK");
                Err(e)
            }
        }
    }

    fn work_list_json(&self, run_id: &str) -> Result<Vec<Json>, String> {
        let rows = self.work_rows(run_id)?;
        Ok(rows
            .into_iter()
            .map(|r| {
                Json::obj(vec![
                    ("sliceId", Json::Str(r.slice_id)),
                    ("priority", Json::Int(r.priority)),
                    ("status", Json::Str(r.status)),
                    ("owner", r.owner.map(Json::Str).unwrap_or(Json::Null)),
                    ("gen", Json::Int(r.gen)),
                    ("leaseUntil", r.lease_until.map(Json::Int).unwrap_or(Json::Null)),
                    ("dependsOn", Json::Arr(r.depends_on.into_iter().map(Json::Str).collect())),
                    ("owns", Json::Arr(r.owns.into_iter().map(Json::Str).collect())),
                    ("tags", Json::Arr(r.tags.into_iter().map(Json::Str).collect())),
                    ("payload", r.payload),
                ])
            })
            .collect())
    }

    // ---- Advisory File Reservations & SCARCE Shared-Compute Resource Leases ----
    fn lease_reap(&self, run_id: &str, now: i64) -> Result<(), String> {
        self.run_stmt(
            "DELETE FROM leases WHERE run_id = ? AND expires_at <= ?",
            &[BindVal::Text(run_id), BindVal::Int(now)],
        )?;
        Ok(())
    }

    fn lease_acquire(&self, params: &Json) -> Result<Json, String> {
        let run_id = params.get("runId").and_then(Json::as_str).ok_or("runId required")?;
        let kind = params.get("kind").and_then(Json::as_str).unwrap_or("file");
        let pattern = params.get("pattern").and_then(Json::as_str).ok_or("pattern required")?;
        let owner = params.get("owner").and_then(Json::as_str).ok_or("owner required")?;
        let exclusive = params.get("exclusive").and_then(Json::as_bool).unwrap_or(true);
        let ttl_ms = params.get("ttlMs").and_then(Json::as_i64).unwrap_or(300_000).clamp(1_000, 7_200_000);
        let reason = params.get("reason").and_then(Json::as_str).unwrap_or("");
        let now = now_ms();
        let expires_at = now + ttl_ms;

        self.exec("BEGIN IMMEDIATE")?;
        let res = (|| -> Result<Json, String> {
            self.lease_reap(run_id, now)?;
            let stmt = self.prepare(
                "SELECT id, pattern, owner, exclusive, reason, expires_at FROM leases WHERE run_id = ? AND kind = ?",
            )?;
            stmt.bind(&[BindVal::Text(run_id), BindVal::Text(kind)])?;
            let mut conflicts = Vec::new();
            while stmt.next_row(self)? {
                let other_pat = stmt.col_str(1).unwrap_or_default();
                let other_owner = stmt.col_str(2).unwrap_or_default();
                let other_excl = stmt.col_i64(3) != 0;
                if other_owner == owner {
                    continue;
                }
                if !(exclusive || other_excl) {
                    continue;
                }
                let overlaps = if kind == "resource" {
                    other_pat == pattern
                } else {
                    scopes_overlap(pattern, &other_pat)
                };
                if overlaps {
                    conflicts.push(Json::obj(vec![
                        ("id", Json::Int(stmt.col_i64(0))),
                        ("source", Json::Str("lease".into())),
                        ("pattern", Json::Str(other_pat)),
                        ("owner", Json::Str(other_owner)),
                        ("exclusive", Json::Bool(other_excl)),
                        ("reason", Json::Str(stmt.col_str(4).unwrap_or_default())),
                        ("expiresAt", Json::Int(stmt.col_i64(5))),
                        ("remainingMs", Json::Int((stmt.col_i64(5) - now).max(0))),
                    ]));
                }
            }
            drop(stmt);

            if kind == "file" {
                self.run_stmt(
                    "UPDATE work_queue SET status = 'pending', owner = NULL, lease_until = NULL, updated_at = ? WHERE run_id = ? AND status = 'claimed' AND lease_until IS NOT NULL AND lease_until <= ?",
                    &[BindVal::Int(now), BindVal::Text(run_id), BindVal::Int(now)],
                )?;
                let wstmt = self.prepare(
                    "SELECT id, slice_id, owner, owns_json, lease_until FROM work_queue WHERE run_id = ? AND status = 'claimed'",
                )?;
                wstmt.bind(&[BindVal::Text(run_id)])?;
                while wstmt.next_row(self)? {
                    let w_owner = wstmt.col_str(2).unwrap_or_default();
                    if w_owner == owner {
                        continue;
                    }
                    let w_owns_raw = wstmt.col_str(3).unwrap_or_else(|| "[]".into());
                    let w_owns = JsonParser::parse(&w_owns_raw)
                        .map_err(|e| format!("corrupt work_queue owns_json: {e}"))?
                        .as_str_vec();
                    let w_slice = wstmt.col_str(1).unwrap_or_default();
                    let w_exp = wstmt.col_i64(4);
                    for pat in w_owns {
                        if scopes_overlap(pattern, &pat) {
                            conflicts.push(Json::obj(vec![
                                ("id", Json::Int(wstmt.col_i64(0))),
                                ("source", Json::Str("work_queue".into())),
                                ("sliceId", Json::Str(w_slice.clone())),
                                ("pattern", Json::Str(pat)),
                                ("owner", Json::Str(w_owner.clone())),
                                ("exclusive", Json::Bool(true)),
                                ("reason", Json::Str(format!("claimed slice {w_slice}"))),
                                ("expiresAt", Json::Int(w_exp)),
                                ("remainingMs", Json::Int((w_exp - now).max(0))),
                            ]));
                        }
                    }
                }
                drop(wstmt);
            }

            if !conflicts.is_empty() {
                return Ok(Json::obj(vec![
                    ("acquired", Json::Bool(false)),
                    ("runId", Json::Str(run_id.into())),
                    ("kind", Json::Str(kind.into())),
                    ("pattern", Json::Str(pattern.into())),
                    ("owner", Json::Str(owner.into())),
                    ("conflicts", Json::Arr(conflicts)),
                ]));
            }

            let id = self.run_stmt(
                "INSERT INTO leases(run_id, kind, pattern, owner, exclusive, reason, expires_at, created_at, updated_at)
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)
                 ON CONFLICT(run_id, kind, pattern, owner) DO UPDATE SET
                   exclusive = excluded.exclusive,
                   reason = excluded.reason,
                   expires_at = excluded.expires_at,
                   updated_at = excluded.updated_at",
                &[
                    BindVal::Text(run_id),
                    BindVal::Text(kind),
                    BindVal::Text(pattern),
                    BindVal::Text(owner),
                    BindVal::Int(if exclusive { 1 } else { 0 }),
                    BindVal::Text(reason),
                    BindVal::Int(expires_at),
                    BindVal::Int(now),
                    BindVal::Int(now),
                ],
            )?;
            Ok(Json::obj(vec![
                ("acquired", Json::Bool(true)),
                ("id", Json::Int(id)),
                ("runId", Json::Str(run_id.into())),
                ("kind", Json::Str(kind.into())),
                ("pattern", Json::Str(pattern.into())),
                ("owner", Json::Str(owner.into())),
                ("exclusive", Json::Bool(exclusive)),
                ("expiresAt", Json::Int(expires_at)),
                ("ttlMs", Json::Int(ttl_ms)),
            ]))
        })();

        match res {
            Ok(val) => {
                if let Err(e) = self.exec("COMMIT") {
                    let _ = self.exec("ROLLBACK");
                    return Err(e);
                }
                Ok(val)
            }
            Err(e) => {
                let _ = self.exec("ROLLBACK");
                Err(e)
            }
        }
    }

    fn lease_renew(&self, params: &Json) -> Result<Json, String> {
        let run_id = params.get("runId").and_then(Json::as_str).ok_or("runId required")?;
        let kind = params.get("kind").and_then(Json::as_str).unwrap_or("file");
        let pattern = params.get("pattern").and_then(Json::as_str).ok_or("pattern required")?;
        let owner = params.get("owner").and_then(Json::as_str).ok_or("owner required")?;
        let ttl_ms = params.get("ttlMs").and_then(Json::as_i64).unwrap_or(300_000).clamp(1_000, 7_200_000);
        let now = now_ms();
        let expires_at = now + ttl_ms;

        self.exec("BEGIN IMMEDIATE")?;
        let res = (|| -> Result<Json, String> {
            self.lease_reap(run_id, now)?;
            self.run_stmt(
                "UPDATE leases SET expires_at = ?, updated_at = ? WHERE run_id = ? AND kind = ? AND pattern = ? AND owner = ? AND expires_at > ?",
                &[
                    BindVal::Int(expires_at),
                    BindVal::Int(now),
                    BindVal::Text(run_id),
                    BindVal::Text(kind),
                    BindVal::Text(pattern),
                    BindVal::Text(owner),
                    BindVal::Int(now),
                ],
            )?;
            if self.changes() != 1 {
                return Ok(Json::obj(vec![
                    ("renewed", Json::Bool(false)),
                    ("acquired", Json::Bool(false)),
                    ("runId", Json::Str(run_id.into())),
                    ("kind", Json::Str(kind.into())),
                    ("pattern", Json::Str(pattern.into())),
                    ("owner", Json::Str(owner.into())),
                    ("reason", Json::Str("lease not found or already expired".into())),
                ]));
            }
            Ok(Json::obj(vec![
                ("renewed", Json::Bool(true)),
                ("acquired", Json::Bool(true)),
                ("runId", Json::Str(run_id.into())),
                ("kind", Json::Str(kind.into())),
                ("pattern", Json::Str(pattern.into())),
                ("owner", Json::Str(owner.into())),
                ("expiresAt", Json::Int(expires_at)),
                ("ttlMs", Json::Int(ttl_ms)),
            ]))
        })();
        match res {
            Ok(val) => {
                if let Err(e) = self.exec("COMMIT") {
                    let _ = self.exec("ROLLBACK");
                    return Err(e);
                }
                Ok(val)
            }
            Err(e) => {
                let _ = self.exec("ROLLBACK");
                Err(e)
            }
        }
    }

    fn lease_release(&self, params: &Json) -> Result<Json, String> {
        let run_id = params.get("runId").and_then(Json::as_str).ok_or("runId required")?;
        let owner = params.get("owner").and_then(Json::as_str).ok_or("owner required")?;
        let kind = params.get("kind").and_then(Json::as_str);
        let pattern = params.get("pattern").and_then(Json::as_str);
        match (kind, pattern) {
            (Some(k), Some(p)) => {
                self.run_stmt(
                    "DELETE FROM leases WHERE run_id = ? AND kind = ? AND pattern = ? AND owner = ?",
                    &[BindVal::Text(run_id), BindVal::Text(k), BindVal::Text(p), BindVal::Text(owner)],
                )?;
            }
            (None, Some(p)) => {
                self.run_stmt(
                    "DELETE FROM leases WHERE run_id = ? AND pattern = ? AND owner = ?",
                    &[BindVal::Text(run_id), BindVal::Text(p), BindVal::Text(owner)],
                )?;
            }
            (Some(k), None) => {
                self.run_stmt(
                    "DELETE FROM leases WHERE run_id = ? AND kind = ? AND owner = ?",
                    &[BindVal::Text(run_id), BindVal::Text(k), BindVal::Text(owner)],
                )?;
            }
            (None, None) => {
                self.run_stmt(
                    "DELETE FROM leases WHERE run_id = ? AND owner = ?",
                    &[BindVal::Text(run_id), BindVal::Text(owner)],
                )?;
            }
        }
        Ok(Json::obj(vec![
            ("released", Json::Int(self.changes())),
            ("runId", Json::Str(run_id.into())),
            ("owner", Json::Str(owner.into())),
        ]))
    }

    fn lease_list_json(&self, run_id: &str, kind: Option<&str>) -> Result<Vec<Json>, String> {
        let now = now_ms();
        let _ = self.lease_reap(run_id, now);
        let stmt = if kind.is_some() {
            self.prepare(
                "SELECT id, kind, pattern, owner, exclusive, reason, expires_at FROM leases WHERE run_id = ? AND kind = ? AND expires_at > ? ORDER BY kind ASC, id ASC",
            )?
        } else {
            self.prepare(
                "SELECT id, kind, pattern, owner, exclusive, reason, expires_at FROM leases WHERE run_id = ? AND expires_at > ? ORDER BY kind ASC, id ASC",
            )?
        };
        if let Some(k) = kind {
            stmt.bind(&[BindVal::Text(run_id), BindVal::Text(k), BindVal::Int(now)])?;
        } else {
            stmt.bind(&[BindVal::Text(run_id), BindVal::Int(now)])?;
        }
        let mut items = Vec::new();
        while stmt.next_row(self)? {
            let exp = stmt.col_i64(6);
            items.push(Json::obj(vec![
                ("id", Json::Int(stmt.col_i64(0))),
                ("kind", Json::Str(stmt.col_str(1).unwrap_or_default())),
                ("pattern", Json::Str(stmt.col_str(2).unwrap_or_default())),
                ("owner", Json::Str(stmt.col_str(3).unwrap_or_default())),
                ("exclusive", Json::Bool(stmt.col_i64(4) != 0)),
                ("reason", Json::Str(stmt.col_str(5).unwrap_or_default())),
                ("expiresAt", Json::Int(exp)),
                ("remainingMs", Json::Int((exp - now).max(0))),
            ]));
        }
        Ok(items)
    }

    fn lease_check(&self, params: &Json) -> Result<Json, String> {
        let run_id = params.get("runId").and_then(Json::as_str).ok_or("runId required")?;
        let owner = params.get("owner").and_then(Json::as_str).unwrap_or("");
        let paths = params.get("paths").map(Json::as_str_vec).unwrap_or_default();
        let now = now_ms();
        let _ = self.lease_reap(run_id, now);
        let stmt = self.prepare(
            "SELECT pattern, owner, exclusive, reason, expires_at FROM leases WHERE run_id = ? AND kind = 'file' AND expires_at > ?",
        )?;
        stmt.bind(&[BindVal::Text(run_id), BindVal::Int(now)])?;
        let mut active = Vec::new();
        while stmt.next_row(self)? {
            active.push((
                stmt.col_str(0).unwrap_or_default(),
                stmt.col_str(1).unwrap_or_default(),
                stmt.col_i64(2) != 0,
                stmt.col_str(3).unwrap_or_default(),
                stmt.col_i64(4),
            ));
        }
        let mut conflicts = Vec::new();
        for path in &paths {
            for (pat, lowner, excl, reason, exp) in &active {
                if !owner.is_empty() && lowner == owner {
                    continue;
                }
                if *excl && scopes_overlap(path, pat) {
                    conflicts.push(Json::obj(vec![
                        ("path", Json::Str(path.clone())),
                        ("pattern", Json::Str(pat.clone())),
                        ("owner", Json::Str(lowner.clone())),
                        ("reason", Json::Str(reason.clone())),
                        ("remainingMs", Json::Int((exp - now).max(0))),
                    ]));
                }
            }
        }
        Ok(Json::obj(vec![
            ("ok", Json::Bool(conflicts.is_empty())),
            ("runId", Json::Str(run_id.into())),
            ("conflicts", Json::Arr(conflicts)),
        ]))
    }

    // ---- KV ops ----
    fn kv_put(&self, run_id: &str, ns: &str, key: &str, value: &Json) -> Result<Json, String> {
        let vjson = value.to_json_string();
        self.run_stmt(
            "INSERT INTO kv_state(run_id, ns, key, value_json, updated_at) VALUES (?, ?, ?, ?, ?)
             ON CONFLICT(run_id, ns, key) DO UPDATE SET value_json = excluded.value_json, updated_at = excluded.updated_at",
            &[
                BindVal::Text(run_id),
                BindVal::Text(ns),
                BindVal::Text(key),
                BindVal::Text(&vjson),
                BindVal::Int(now_ms()),
            ],
        )?;
        Ok(Json::obj(vec![
            ("ok", Json::Bool(true)),
            ("runId", Json::Str(run_id.into())),
            ("ns", Json::Str(ns.into())),
            ("key", Json::Str(key.into())),
        ]))
    }

    fn kv_list(&self, run_id: &str, ns: &str) -> Result<Json, String> {
        let stmt = self.prepare(
            "SELECT key, value_json, updated_at FROM kv_state WHERE run_id = ? AND ns = ? ORDER BY key ASC",
        )?;
        stmt.bind(&[BindVal::Text(run_id), BindVal::Text(ns)])?;
        let mut items = Vec::new();
        while stmt.next_row(self)? {
            let vstr = stmt.col_str(1).unwrap_or_else(|| "null".into());
            let val = JsonParser::parse(&vstr).unwrap_or(Json::Null);
            items.push(Json::obj(vec![
                ("key", Json::Str(stmt.col_str(0).unwrap_or_default())),
                ("value", val),
                ("updatedAt", Json::Int(stmt.col_i64(2))),
            ]));
        }
        Ok(Json::obj(vec![("items", Json::Arr(items))]))
    }

    fn kv_del(&self, run_id: &str, ns: &str, key: &str) -> Result<Json, String> {
        self.run_stmt(
            "DELETE FROM kv_state WHERE run_id = ? AND ns = ? AND key = ?",
            &[BindVal::Text(run_id), BindVal::Text(ns), BindVal::Text(key)],
        )?;
        Ok(Json::obj(vec![
            ("ok", Json::Bool(true)),
            ("deleted", Json::Str(key.into())),
        ]))
    }
}

struct WorkRow {
    id: i64,
    slice_id: String,
    priority: i64,
    depends_on: Vec<String>,
    owns: Vec<String>,
    tags: Vec<String>,
    payload: Json,
    status: String,
    owner: Option<String>,
    lease_until: Option<i64>,
    gen: i64,
}

// ============================================================================
// Framing & Connection State
// ============================================================================

#[derive(Clone, Copy, PartialEq, Eq)]
enum FrameMode {
    Unknown,
    Bin,
    Ndjson,
}

fn encode_frame(obj: &Json, mode: FrameMode) -> Vec<u8> {
    let payload = obj.to_json_string();
    let bytes = payload.as_bytes();
    if mode == FrameMode::Ndjson {
        let mut out = Vec::with_capacity(bytes.len() + 1);
        out.extend_from_slice(bytes);
        out.push(b'\n');
        out
    } else {
        let mut out = Vec::with_capacity(4 + bytes.len());
        out.extend_from_slice(&(bytes.len() as u32).to_be_bytes());
        out.extend_from_slice(bytes);
        out
    }
}

struct ClientConn {
    stream: UnixStream,
    mode: FrameMode,
    inbuf: Vec<u8>,
    outbuf: VecDeque<u8>,
    write_armed: bool,
    topics: HashSet<String>,
    last_activity: Instant,
}

// Slim flat terminal struct: drops multi-KB `argv`, `foreground.argv`, and `screen` ASTs
// so 50+ live terminals use ~40 KB total instead of ~2.5 MB of Malloc Small!
struct CompactTerminal {
    address: String,
    name: Option<String>,
    title: Option<String>,
    state: String,
    status_json: Option<String>,
    status_state: String,
    reported: bool,
    pid: Option<i64>,
    cwd: Option<String>,
    parent: Option<String>,
    turn: Option<i64>,
    exit_code: Option<i64>,
    created_ms: Option<i64>,
    status_ms: Option<i64>,
    labels: Vec<(String, String)>,
    fg_name: Option<String>,
    fg_pid: Option<i64>,
    fg_cwd: Option<String>,
    cached_json: String,
}

impl CompactTerminal {
    fn from_json(val: &Json) -> Option<Self> {
        let address = val.get("address").and_then(Json::as_str)?.to_string();
        let name = val.get("name").and_then(Json::as_str).map(String::from);
        let title = val.get("title").and_then(Json::as_str).map(String::from);
        let state = val
            .get("state")
            .and_then(Json::as_str)
            .unwrap_or("live")
            .to_string();
        let (status_json, status_state) = match val.get("status") {
            Some(Json::Null) | None => (None, String::new()),
            Some(sv) => {
                let st = sv
                    .as_str()
                    .or_else(|| sv.get("state").and_then(Json::as_str))
                    .unwrap_or("")
                    .to_string();
                (Some(sv.to_json_string()), st)
            }
        };
        let reported = val.get("reported").and_then(Json::as_bool).unwrap_or(false);
        let pid = val.get("pid").and_then(Json::as_i64);
        let cwd = val.get("cwd").and_then(Json::as_str).map(String::from);
        let parent = val.get("parent").and_then(Json::as_str).map(String::from);
        let turn = val.get("turn").and_then(Json::as_i64);
        let exit_code = val.get("exit_code").and_then(Json::as_i64);
        let created_ms = val.get("created_ms").and_then(Json::as_i64);
        let status_ms = val.get("status_ms").and_then(Json::as_i64);
        let mut labels = Vec::new();
        if let Some(Json::Obj(entries)) = val.get("labels") {
            for (k, v) in entries {
                if let Some(s) = v.as_str() {
                    labels.push((k.clone(), s.to_string()));
                }
            }
        }
        let (fg_name, fg_pid, fg_cwd) = match val.get("foreground") {
            Some(fg) => (
                fg.get("name").and_then(Json::as_str).map(String::from),
                fg.get("pid").and_then(Json::as_i64),
                fg.get("cwd").and_then(Json::as_str).map(String::from),
            ),
            None => (None, None, None),
        };
        let mut t = CompactTerminal {
            address,
            name,
            title,
            state,
            status_json,
            status_state,
            reported,
            pid,
            cwd,
            parent,
            turn,
            exit_code,
            created_ms,
            status_ms,
            labels,
            fg_name,
            fg_pid,
            fg_cwd,
            cached_json: String::new(),
        };
        t.rebuild_json();
        Some(t)
    }

    fn label(&self, key: &str) -> Option<&str> {
        self.labels
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    }

    fn set_status(&mut self, sv: &Json) {
        if matches!(sv, Json::Null) {
            self.status_json = None;
            self.status_state.clear();
        } else {
            self.status_state = sv
                .as_str()
                .or_else(|| sv.get("state").and_then(Json::as_str))
                .unwrap_or("")
                .to_string();
            self.status_json = Some(sv.to_json_string());
        }
        self.rebuild_json();
    }

    fn set_labels(&mut self, lbl: &Json) {
        self.labels.clear();
        if let Json::Obj(entries) = lbl {
            for (k, v) in entries {
                if let Some(s) = v.as_str() {
                    self.labels.push((k.clone(), s.to_string()));
                }
            }
        }
        self.rebuild_json();
    }

    fn set_turn(&mut self, turn: &Json) {
        self.turn = turn.as_i64();
        self.rebuild_json();
    }

    fn set_title(&mut self, title: &Json) {
        self.title = title.as_str().map(String::from);
        self.rebuild_json();
    }

    fn rebuild_json(&mut self) {
        let mut out = String::with_capacity(256);
        out.push_str("{\"address\":");
        write_json_str(&self.address, &mut out);
        if let Some(ref n) = self.name {
            out.push_str(",\"name\":");
            write_json_str(n, &mut out);
        }
        if let Some(ref t) = self.title {
            out.push_str(",\"title\":");
            write_json_str(t, &mut out);
        }
        out.push_str(",\"state\":");
        write_json_str(&self.state, &mut out);
        if let Some(ref sj) = self.status_json {
            out.push_str(",\"status\":");
            out.push_str(sj);
        }
        if self.reported {
            out.push_str(",\"reported\":true");
        }
        if let Some(p) = self.pid {
            out.push_str(&format!(",\"pid\":{p}"));
        }
        if let Some(ref c) = self.cwd {
            out.push_str(",\"cwd\":");
            write_json_str(c, &mut out);
        }
        if let Some(ref par) = self.parent {
            out.push_str(",\"parent\":");
            write_json_str(par, &mut out);
        }
        if let Some(tr) = self.turn {
            out.push_str(&format!(",\"turn\":{tr}"));
        }
        if let Some(ec) = self.exit_code {
            out.push_str(&format!(",\"exit_code\":{ec}"));
        }
        if let Some(cm) = self.created_ms {
            out.push_str(&format!(",\"created_ms\":{cm}"));
        }
        if let Some(sm) = self.status_ms {
            out.push_str(&format!(",\"status_ms\":{sm}"));
        }
        if self.fg_name.is_some() || self.fg_pid.is_some() || self.fg_cwd.is_some() {
            out.push_str(",\"foreground\":{");
            let mut first = true;
            if let Some(ref fnm) = self.fg_name {
                out.push_str("\"name\":");
                write_json_str(fnm, &mut out);
                first = false;
            }
            if let Some(fp) = self.fg_pid {
                if !first {
                    out.push(',');
                }
                out.push_str(&format!("\"pid\":{fp}"));
                first = false;
            }
            if let Some(ref fc) = self.fg_cwd {
                if !first {
                    out.push(',');
                }
                out.push_str("\"cwd\":");
                write_json_str(fc, &mut out);
            }
            out.push('}');
        }
        out.push_str(",\"labels\":{");
        for (i, (k, v)) in self.labels.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            write_json_str(k, &mut out);
            out.push(':');
            write_json_str(v, &mut out);
        }
        out.push_str("}}");
        out.shrink_to_fit();
        self.cached_json = out;
    }
}

struct CachedBoard {
    events_size: u64,
    state_mtime_ns: i128,
    state_size: u64,
    // Pre-serialized compact JSON prefix (everything up to live mq/workQueue/leases tail)
    // Drops the multi-MB Json AST immediately after load -> keeps daemon RSS ~3-4 MB!
    open_prefix_json: String,
    last_used: u64,
}

struct HcBridge {
    enabled: bool,
    hc_bin: String,
    child: Option<Child>,
    fd: Option<RawFd>,
    buf: Vec<u8>,
    state: &'static str, // "disabled" | "connected" | "reconnecting"
    next_retry: Option<Instant>,
    backoff_ms: u64,
}

struct FlushJob {
    run_id: String,
    role: Option<String>, // None => flush-po, Some(role) => flush-inbox or quota check
    quota_address: Option<String>,
    due: Instant,
    first_queued: Instant,
    retries: u8,
}

struct FlushChild {
    child: Child,
    job: FlushJob,
    spawned_at: Instant,
}

struct Daemon {
    kq: RawFd,
    listener: UnixListener,
    listener_fd: RawFd,
    socket_path: PathBuf,
    runs_dir: PathBuf,
    hj_team_bin: Option<String>,
    auto_flush_enabled: bool,
    allow_admin: bool,
    _lock_file: File,
    db: SqliteDb,
    clients: HashMap<RawFd, ClientConn>,
    subs: HashMap<String, HashSet<RawFd>>,
    terminals: HashMap<String, CompactTerminal>,
    pid_index: HashMap<i64, String>,
    pid_index_dirty: bool,
    meta_parent_cache: HashMap<String, (i64, u64, Option<String>)>,
    terminals_json_cache: Option<String>,
    board_cache: HashMap<String, CachedBoard>,
    lru_tick: u64,
    hc: HcBridge,
    flush_jobs: HashMap<String, FlushJob>,
    flush_children: Vec<FlushChild>,
    next_idle_sweep: Option<Instant>,
    started_at: Instant,
    requests: u64,
    cache_hits: u64,
    pushes: u64,
    hc_events: u64,
    running: bool,
    exit_code: i32,
}

impl Daemon {
    fn queue_write(&mut self, fd: RawFd, data: &[u8]) -> bool {
        let overflow = if let Some(c) = self.clients.get_mut(&fd) {
            if c.outbuf.len() + data.len() > MAX_OUTBUF_BYTES {
                true
            } else {
                c.outbuf.extend(data);
                if !c.write_armed {
                    if kq_ctl(self.kq, fd as usize, EVFILT_WRITE, EV_ADD | EV_ENABLE) {
                        c.write_armed = true;
                    }
                }
                false
            }
        } else {
            return false;
        };
        if overflow {
            self.drop_client(fd);
            return false;
        }
        true
    }

    fn flush_client(&mut self, fd: RawFd) -> bool {
        let Some(c) = self.clients.get_mut(&fd) else {
            return false;
        };
        while !c.outbuf.is_empty() {
            let (front, _) = c.outbuf.as_slices();
            match c.stream.write(front) {
                Ok(0) => return false,
                Ok(n) => {
                    c.outbuf.drain(..n);
                }
                Err(ref e) if e.raw_os_error() == Some(EAGAIN) => break,
                Err(ref e) if e.raw_os_error() == Some(EINTR) => continue,
                Err(_) => return false,
            }
        }
        if c.outbuf.is_empty() {
            if c.outbuf.capacity() > 16_384 {
                c.outbuf.shrink_to(4096);
            }
            if c.write_armed {
                let _ = kq_ctl(self.kq, fd as usize, EVFILT_WRITE, EV_DELETE);
                c.write_armed = false;
            }
        }
        true
    }

    fn drop_client(&mut self, fd: RawFd) {
        if let Some(c) = self.clients.remove(&fd) {
            for topic in &c.topics {
                if let Some(set) = self.subs.get_mut(topic) {
                    set.remove(&fd);
                    if set.is_empty() {
                        self.subs.remove(topic);
                    }
                }
            }
            let _ = kq_ctl(self.kq, fd as usize, EVFILT_READ, EV_DELETE);
            if c.write_armed {
                let _ = kq_ctl(self.kq, fd as usize, EVFILT_WRITE, EV_DELETE);
            }
            drop(c.stream);
        }
    }

    fn publish(&mut self, topic: &str, data: Json) -> i64 {
        let Some(fds) = self.subs.get(topic) else {
            return 0;
        };
        if fds.is_empty() {
            return 0;
        }
        let targets: Vec<RawFd> = fds.iter().copied().collect();
        let msg = Json::obj(vec![
            ("push", Json::Str(topic.into())),
            ("ts", Json::Int(now_ms())),
            ("data", data),
        ]);
        let mut bin_cache: Option<Vec<u8>> = None;
        let mut ndjson_cache: Option<Vec<u8>> = None;
        let mut delivered = 0i64;
        for fd in targets {
            let mode = match self.clients.get(&fd) {
                Some(c) => c.mode,
                None => continue,
            };
            let bytes = if mode == FrameMode::Ndjson {
                ndjson_cache.get_or_insert_with(|| encode_frame(&msg, FrameMode::Ndjson))
            } else {
                bin_cache.get_or_insert_with(|| encode_frame(&msg, FrameMode::Bin))
            };
            let copy = bytes.clone();
            if !self.queue_write(fd, &copy) {
                continue;
            }
            if !self.flush_client(fd) {
                self.drop_client(fd);
            } else {
                delivered += 1;
                self.pushes += 1;
            }
        }
        delivered
    }

    // ---- Hot RAM Board Read (pre-serialized ~10KB byte cache, zero AST retention!) ----
    fn get_board_raw_data(&mut self, params: &Json) -> Result<String, String> {
        let run_id = params.get("runId").and_then(Json::as_str).ok_or("runId required")?;
        if !is_valid_run_id(run_id) {
            return Err("invalid runId".into());
        }
        let slice_filter = params.get("slice").and_then(Json::as_str);
        let include_all = params.get("all").and_then(Json::as_bool).unwrap_or(false);

        let run_dir = self.runs_dir.join(run_id);
        let ev_size = fs::metadata(run_dir.join("events.jsonl")).map(|m| m.len()).unwrap_or(0);
        let open_path = run_dir.join("board-open.json");
        let state_path = run_dir.join("state.json");

        // Zero-AST ultra-compact fast path: read ~15KB board-open.json directly without parsing 360KB state.json!
        if slice_filter.is_none() && !include_all {
            if let Ok(ometa) = fs::metadata(&open_path) {
                if ometa.len() <= MAX_BOARD_BYTES {
                    let omtime = ometa
                        .modified()
                        .ok()
                        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                        .map(|d| d.as_nanos() as i128)
                        .unwrap_or(0);
                    let osize = ometa.len();
                    self.lru_tick += 1;
                    let tick = self.lru_tick;
                    let mut hit: Option<String> = None;
                    let mut mode = "ram-hit";
                    if let Some(entry) = self.board_cache.get_mut(run_id) {
                        if entry.events_size == ev_size
                            && entry.state_mtime_ns == omtime
                            && entry.state_size == osize
                        {
                            entry.last_used = tick;
                            self.cache_hits += 1;
                            hit = Some(entry.open_prefix_json.clone());
                        }
                    }
                    let prefix_opt = if let Some(p) = hit {
                        Some(p)
                    } else {
                        mode = "disk-hit";
                        let needle = format!("{{\"eventOffset\":{ev_size},");
                        if let Ok(raw) = fs::read_to_string(&open_path) {
                            let trimmed = raw.trim();
                            if let Some(rest) = trimmed.strip_prefix(&needle).and_then(|r| r.strip_suffix('}')) {
                                let pfx = rest.to_string();
                                if self.board_cache.len() >= MAX_BOARD_CACHE && !self.board_cache.contains_key(run_id) {
                                    if let Some(evict_key) = self
                                        .board_cache
                                        .iter()
                                        .min_by_key(|(_, v)| v.last_used)
                                        .map(|(k, _)| k.clone())
                                    {
                                        self.board_cache.remove(&evict_key);
                                    }
                                }
                                self.board_cache.insert(
                                    run_id.to_string(),
                                    CachedBoard {
                                        events_size: ev_size,
                                        state_mtime_ns: omtime,
                                        state_size: osize,
                                        open_prefix_json: pfx.clone(),
                                        last_used: tick,
                                    },
                                );
                                Some(pfx)
                            } else {
                                None
                            }
                        } else {
                            None
                        }
                    };
                    if let Some(prefix) = prefix_opt {
                        let work_q = Json::Arr(self.db.work_list_json(run_id).unwrap_or_default()).to_json_string();
                        let leases = Json::Arr(self.db.lease_list_json(run_id, None).unwrap_or_default()).to_json_string();
                        let mq_pending = self.db.mq_pending_count(run_id, "parent");
                        let mut out = String::with_capacity(prefix.len() + work_q.len() + leases.len() + 96);
                        out.push_str("{\"runId\":");
                        write_json_str(run_id, &mut out);
                        out.push_str(",\"mode\":");
                        write_json_str(mode, &mut out);
                        out.push(',');
                        out.push_str(&prefix);
                        out.push_str(&format!(",\"mqPendingParent\":{mq_pending},\"workQueue\":{work_q},\"leases\":{leases}}}"));
                        return Ok(out);
                    }
                }
            }
            // board-open.json missing or behind events.jsonl -> let Node refresh it once so
            // schema matches 100% and hj-teamd never allocates a multi-MB state.json AST!
            return Ok(Json::obj(vec![
                ("stale", Json::Bool(true)),
                ("runId", Json::Str(run_id.into())),
                ("eventsSize", Json::Int(ev_size as i64)),
            ])
            .to_json_string());
        }

        let Ok(st_meta) = fs::metadata(&state_path) else {
            return Ok(Json::obj(vec![
                ("stale", Json::Bool(true)),
                ("runId", Json::Str(run_id.into())),
                ("eventsSize", Json::Int(ev_size as i64)),
                ("stateOffset", Json::Int(0)),
            ])
            .to_json_string());
        };
        if st_meta.len() > MAX_BOARD_BYTES {
            return Ok(Json::obj(vec![
                ("stale", Json::Bool(true)),
                ("runId", Json::Str(run_id.into())),
                ("reason", Json::Str("state-too-large".into())),
            ])
            .to_json_string());
        }
        let mtime_ns = st_meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_nanos() as i128)
            .unwrap_or(0);
        let st_size = st_meta.len();

        // Fast path: default open-slices board served straight from ~10KB pre-serialized RAM bytes!
        if slice_filter.is_none() && !include_all {
            self.lru_tick += 1;
            let tick = self.lru_tick;
            let mut hit_prefix: Option<String> = None;
            let mut mode = "ram-hit";
            if let Some(entry) = self.board_cache.get_mut(run_id) {
                if entry.events_size == ev_size
                    && entry.state_mtime_ns == mtime_ns
                    && entry.state_size == st_size
                {
                    entry.last_used = tick;
                    self.cache_hits += 1;
                    hit_prefix = Some(entry.open_prefix_json.clone());
                }
            }
            let prefix = if let Some(p) = hit_prefix {
                p
            } else {
                mode = "disk-hit";
                let raw = fs::read_to_string(&state_path).map_err(|e| format!("read state.json: {e}"))?;
                let parsed = JsonParser::parse(&raw)?;
                drop(raw);
                let offset = parsed.get("eventOffset").and_then(Json::as_i64).unwrap_or(-1);
                if offset as u64 != ev_size {
                    return Ok(Json::obj(vec![
                        ("stale", Json::Bool(true)),
                        ("runId", Json::Str(run_id.into())),
                        ("eventsSize", Json::Int(ev_size as i64)),
                        ("stateOffset", Json::Int(offset)),
                    ])
                    .to_json_string());
                }
                let pfx = build_open_board_prefix(run_id, &parsed);
                drop(parsed);
                release_unused_memory(&self.db);
                if self.board_cache.len() >= MAX_BOARD_CACHE && !self.board_cache.contains_key(run_id) {
                    if let Some(evict_key) = self
                        .board_cache
                        .iter()
                        .min_by_key(|(_, v)| v.last_used)
                        .map(|(k, _)| k.clone())
                    {
                        self.board_cache.remove(&evict_key);
                    }
                }
                self.board_cache.insert(
                    run_id.to_string(),
                    CachedBoard {
                        events_size: ev_size,
                        state_mtime_ns: mtime_ns,
                        state_size: st_size,
                        open_prefix_json: pfx.clone(),
                        last_used: tick,
                    },
                );
                pfx
            };

            let work_q = Json::Arr(self.db.work_list_json(run_id).unwrap_or_default()).to_json_string();
            let leases = Json::Arr(self.db.lease_list_json(run_id, None).unwrap_or_default()).to_json_string();
            let mq_pending = self.db.mq_pending_count(run_id, "parent");
            let mut out = String::with_capacity(prefix.len() + work_q.len() + leases.len() + 96);
            out.push_str("{\"runId\":");
            write_json_str(run_id, &mut out);
            out.push_str(",\"mode\":");
            write_json_str(mode, &mut out);
            out.push(',');
            out.push_str(&prefix);
            out.push_str(&format!(",\"mqPendingParent\":{mq_pending},\"workQueue\":{work_q},\"leases\":{leases}}}"));
            return Ok(out);
        }

        // On-demand path for `--slice` or `--all`: parse, serialize, immediately drop AST!
        let raw = fs::read_to_string(&state_path).map_err(|e| format!("read state.json: {e}"))?;
        let state_val = JsonParser::parse(&raw)?;
        drop(raw);
        let offset = state_val.get("eventOffset").and_then(Json::as_i64).unwrap_or(-1);
        if offset as u64 != ev_size {
            return Ok(Json::obj(vec![
                ("stale", Json::Bool(true)),
                ("runId", Json::Str(run_id.into())),
                ("eventsSize", Json::Int(ev_size as i64)),
                ("stateOffset", Json::Int(offset)),
            ])
            .to_json_string());
        }
        let slices_all = extract_values_arr(state_val.get("slices"));
        let facts = extract_active_arr(state_val.get("facts"));
        let waivers = extract_active_arr(state_val.get("waivers"));
        let po_inbox = state_val
            .get("poInbox")
            .cloned()
            .unwrap_or(Json::Arr(Vec::new()));
        let event_count = state_val.get("eventCount").and_then(Json::as_i64).unwrap_or(0);
        drop(state_val);

        if let Some(slice_id) = slice_filter {
            let Some(found) = slices_all
                .into_iter()
                .find(|s| s.get("id").and_then(Json::as_str) == Some(slice_id))
            else {
                return Err(format!("Unknown slice {slice_id} in run {run_id}"));
            };
            return Ok(Json::obj(vec![
                ("runId", Json::Str(run_id.into())),
                ("mode", Json::Str("disk-hit".into())),
                ("slice", found),
                ("activeFacts", Json::Arr(facts)),
                ("activeWaivers", Json::Arr(waivers)),
            ])
            .to_json_string());
        }

        let mut open_cnt = 0i64;
        let mut done_cnt = 0i64;
        let mut closed_cnt = 0i64;
        for s in &slices_all {
            let phase = s.get("phase").and_then(Json::as_str).unwrap_or("");
            let outcome = s.get("outcome").and_then(Json::as_str).unwrap_or("");
            if phase != "done" {
                open_cnt += 1;
            } else if outcome == "closed" {
                closed_cnt += 1;
            } else {
                done_cnt += 1;
            }
        }
        let work_q = self.db.work_list_json(run_id).unwrap_or_default();
        let leases = self.db.lease_list_json(run_id, None).unwrap_or_default();
        let mq_pending = self.db.mq_pending_count(run_id, "parent");
        Ok(Json::obj(vec![
            ("runId", Json::Str(run_id.into())),
            ("mode", Json::Str("disk-hit".into())),
            ("eventCount", Json::Int(event_count)),
            ("openSliceCount", Json::Int(open_cnt)),
            ("doneSliceCount", Json::Int(done_cnt)),
            ("closedSliceCount", Json::Int(closed_cnt)),
            ("slices", Json::Arr(slices_all)),
            ("facts", Json::Arr(facts)),
            ("waivers", Json::Arr(waivers)),
            ("poInbox", po_inbox),
            ("mqPendingParent", Json::Int(mq_pending)),
            ("workQueue", Json::Arr(work_q)),
            ("leases", Json::Arr(leases)),
        ])
        .to_json_string())
    }

    fn board_report(&mut self, params: &Json, fd: RawFd, require_auth: bool) -> Result<Json, String> {
        // Non-blocking drain of buffered `hc events --json` bytes so recent label changes apply immediately.
        if self.hc.state == "connected" && self.hc.fd.is_some() {
            self.handle_hc_read();
        }
        let summary = params
            .get("summary")
            .and_then(Json::as_str)
            .ok_or("summary required")?;
        if summary.trim().is_empty() {
            return Err("summary required".into());
        }
        let hc_live = self.hc.state == "connected" && self.hc_events > 0;
        let auth = hj_teamd_auth::authorize_report(
            params,
            fd,
            require_auth,
            hc_live,
            &self.runs_dir,
            &self.terminals,
            &mut self.pid_index,
            &mut self.pid_index_dirty,
            &mut self.meta_parent_cache,
            is_valid_run_id,
        )?;
        let run_id = auth.run_id.as_str();
        let from = auth.from.as_str();
        let kind = auth.kind;
        let tags = auth.tags;
        let run_dir = self.runs_dir.join(run_id);

        let slice = params.get("slice").and_then(Json::as_str);
        let req_id = params.get("requestId").and_then(Json::as_str).filter(|s| !s.is_empty());
        if let Some(rid_key) = req_id {
            let stmt = self.db.prepare(
                "SELECT value_json FROM kv_state WHERE run_id = ? AND ns = 'report_dedup' AND key = ? LIMIT 1",
            )?;
            stmt.bind(&[BindVal::Text(run_id), BindVal::Text(rid_key)])?;
            if stmt.next_row(&self.db)? {
                if let Some(prev_raw) = stmt.col_str(0) {
                    if let Ok(prev) = JsonParser::parse(&prev_raw) {
                        return Ok(prev);
                    }
                }
            }
        }
        if let Some(s) = slice {
            if !s.is_empty() {
                let valid = s.starts_with('S')
                    && s.len() > 1
                    && s.as_bytes()[1..].iter().all(|b| b.is_ascii_digit());
                if !valid {
                    return Err(format!("Invalid slice ID: {s}"));
                }
            }
        }
        let ts = now_iso_utc();
        let (ev, out) = hj_teamd_auth::build_report_payloads(
            run_id, from, kind, summary, slice, &tags, req_id, &ts, auth.auth_verified,
        );
        let ev_path = run_dir.join("events.jsonl");
        let mut line = ev.to_json_string();
        line.push('\n');
        let mut f = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&ev_path)
            .map_err(|e| format!("open events.jsonl failed: {e}"))?;
        f.write_all(line.as_bytes())
            .map_err(|e| format!("write events.jsonl failed: {e}"))?;
        if let Some(rid_key) = req_id {
            let _ = self.db.kv_put(run_id, "report_dedup", rid_key, &out);
        }
        let _ = self.db.kv_put(run_id, "last_report", from, &ev);
        self.publish(&format!("run:{run_id}:report"), ev);
        Ok(out)
    }

    fn format_terminals_raw(&mut self, run_filter: Option<&str>, addr_filter: Option<&str>) -> String {
        let source = if self.hc.state == "connected" && !self.terminals.is_empty() {
            "hc-events-ram"
        } else {
            self.hc.state
        };
        if run_filter.is_none() && addr_filter.is_none() {
            if let Some(ref cached) = self.terminals_json_cache {
                self.cache_hits += 1;
                return cached.clone();
            }
        }
        let mut out = String::with_capacity(512);
        out.push_str("{\"source\":");
        write_json_str(source, &mut out);
        out.push_str(",\"terminals\":[");
        let mut count = 0i64;
        for t in self.terminals.values() {
            if let Some(addr) = addr_filter {
                if t.address != addr {
                    continue;
                }
            }
            if let Some(rid) = run_filter {
                if t.label("hc.team.run") != Some(rid) {
                    continue;
                }
            }
            if count > 0 {
                out.push(',');
            }
            out.push_str(&t.cached_json);
            count += 1;
        }
        out.push_str(&format!("],\"count\":{count}}}"));
        if run_filter.is_none() && addr_filter.is_none() {
            self.terminals_json_cache = Some(out.clone());
        }
        out
    }

    // ---- RPC Dispatcher (returns raw JSON string for zero-copy pre-serialized hot paths) ----
    fn handle_rpc_raw(&mut self, req: &Json, fd: RawFd) -> String {
        self.requests += 1;
        let id = req.get("id").cloned().unwrap_or(Json::Null);
        let op = req.get("op").and_then(Json::as_str).unwrap_or("");
        let empty = Json::obj(vec![]);
        let params = req.get("params").unwrap_or(&empty);

        if op == "board.get" {
            return match self.get_board_raw_data(params) {
                Ok(raw_data) => format!("{{\"id\":{},\"ok\":true,\"data\":{raw_data}}}", id.to_json_string()),
                Err(err) => Json::obj(vec![("id", id), ("ok", Json::Bool(false)), ("error", Json::Str(err))]).to_json_string(),
            };
        }
        if op == "terminals.list" {
            let run_filter = params.get("runId").and_then(Json::as_str);
            let addr_filter = params.get("address").and_then(Json::as_str);
            let raw = self.format_terminals_raw(run_filter, addr_filter);
            return format!("{{\"id\":{},\"ok\":true,\"data\":{raw}}}", id.to_json_string());
        }

        let res: Result<Json, String> = match op {
            "ping" => Ok(Json::obj(vec![
                ("pong", Json::Bool(true)),
                ("engine", Json::Str("rust-kqueue".into())),
                ("pid", Json::Int(std::process::id() as i64)),
                ("uptimeMs", Json::Int(self.started_at.elapsed().as_millis() as i64)),
                ("peakRssKb", Json::Int(peak_rss_kb())),
                ("hcState", Json::Str(self.hc.state.into())),
                ("terminalsCount", Json::Int(self.terminals.len() as i64)),
                ("clientsCount", Json::Int(self.clients.len() as i64)),
                (
                    "stats",
                    Json::obj(vec![
                        ("requests", Json::Int(self.requests as i64)),
                        ("cacheHits", Json::Int(self.cache_hits as i64)),
                        ("pushes", Json::Int(self.pushes as i64)),
                        ("hcEvents", Json::Int(self.hc_events as i64)),
                    ]),
                ),
            ])),
            "board.report" => self.board_report(params, fd, false),
            "board.report_auth" => self.board_report(params, fd, true),
            "mq.push" => {
                let out = self.db.mq_push(params);
                if let Ok(ref data) = out {
                    if let Some(rid) = params.get("runId").and_then(Json::as_str) {
                        let target = params.get("target").and_then(Json::as_str).unwrap_or("parent");
                        self.publish(&format!("run:{rid}:mq:{target}"), data.clone());
                    }
                }
                out
            }
            "mq.pull" => self.db.mq_pull(params),
            "mq.count" => {
                let rid = params.get("runId").and_then(Json::as_str).unwrap_or("");
                let target = params.get("target").and_then(Json::as_str).unwrap_or("parent");
                Ok(Json::obj(vec![("pending", Json::Int(self.db.mq_pending_count(rid, target)))]))
            }
            "work.enqueue" => {
                let out = self.db.work_enqueue(params);
                if let Ok(ref d) = out {
                    if let Some(rid) = params.get("runId").and_then(Json::as_str) {
                        self.publish(&format!("run:{rid}:work"), d.clone());
                    }
                }
                out
            }
            "work.claim" => {
                let out = self.db.work_claim(params);
                if let Ok(ref d) = out {
                    if d.get("claimed").and_then(Json::as_bool) == Some(true) {
                        if let Some(rid) = params.get("runId").and_then(Json::as_str) {
                            self.publish(&format!("run:{rid}:work"), d.clone());
                        }
                    }
                }
                out
            }
            "work.renew" => self.db.work_renew(params),
            "work.complete" => {
                let out = self.db.work_complete(params);
                if let Ok(ref d) = out {
                    if let Some(rid) = params.get("runId").and_then(Json::as_str) {
                        self.publish(&format!("run:{rid}:work"), d.clone());
                    }
                }
                out
            }
            "work.list" => {
                let rid = params
                    .get("runId")
                    .and_then(Json::as_str)
                    .ok_or_else(|| "runId required".to_string());
                rid.and_then(|r| {
                    let items = self.db.work_list_json(r)?;
                    Ok(Json::obj(vec![
                        ("runId", Json::Str(r.into())),
                        ("items", Json::Arr(items)),
                    ]))
                })
            }
            "lease.acquire" => {
                let out = self.db.lease_acquire(params);
                if let Ok(ref d) = out {
                    if d.get("acquired").and_then(Json::as_bool) == Some(true) {
                        if let Some(rid) = params.get("runId").and_then(Json::as_str) {
                            self.publish(&format!("run:{rid}:lease"), d.clone());
                        }
                    }
                }
                out
            }
            "lease.renew" => self.db.lease_renew(params),
            "lease.release" => self.db.lease_release(params),
            "lease.list" => {
                let rid = params
                    .get("runId")
                    .and_then(Json::as_str)
                    .ok_or_else(|| "runId required".to_string());
                let kind = params.get("kind").and_then(Json::as_str);
                rid.and_then(|r| {
                    let items = self.db.lease_list_json(r, kind)?;
                    Ok(Json::obj(vec![
                        ("runId", Json::Str(r.into())),
                        ("items", Json::Arr(items)),
                    ]))
                })
            }
            "lease.check" => self.db.lease_check(params),
            "kv.put" => {
                let rid = params.get("runId").and_then(Json::as_str).ok_or("runId required");
                let ns = params.get("ns").and_then(Json::as_str).unwrap_or("facts");
                let key = params.get("key").and_then(Json::as_str).ok_or("key required");
                let val = params.get("value").cloned().unwrap_or(Json::Null);
                match (rid, key) {
                    (Ok(r), Ok(k)) => self.db.kv_put(r, ns, k, &val),
                    (Err(e), _) | (_, Err(e)) => Err(e.into()),
                }
            }
            "kv.list" => {
                let rid = params
                    .get("runId")
                    .and_then(Json::as_str)
                    .ok_or_else(|| "runId required".to_string());
                let ns = params.get("ns").and_then(Json::as_str).unwrap_or("facts");
                rid.and_then(|r| self.db.kv_list(r, ns))
            }
            "kv.del" => {
                let rid = params.get("runId").and_then(Json::as_str).ok_or("runId required");
                let ns = params.get("ns").and_then(Json::as_str).unwrap_or("facts");
                let key = params.get("key").and_then(Json::as_str).ok_or("key required");
                match (rid, key) {
                    (Ok(r), Ok(k)) => self.db.kv_del(r, ns, k),
                    (Err(e), _) | (_, Err(e)) => Err(e.into()),
                }
            }
            "sub" => {
                let topic = params.get("topic").and_then(Json::as_str).unwrap_or("");
                if topic.is_empty() {
                    Err("topic required".into())
                } else {
                    self.subs.entry(topic.to_string()).or_default().insert(fd);
                    if let Some(c) = self.clients.get_mut(&fd) {
                        c.topics.insert(topic.to_string());
                    }
                    Ok(Json::obj(vec![("subscribed", Json::Str(topic.into()))]))
                }
            }
            "pub" => {
                let topic = params.get("topic").and_then(Json::as_str).unwrap_or("");
                let data = params.get("data").cloned().unwrap_or(Json::Null);
                let delivered = self.publish(topic, data);
                Ok(Json::obj(vec![("delivered", Json::Int(delivered))]))
            }
            "hc.inject" => {
                if !self.allow_admin {
                    Err("hc.inject requires --allow-admin".into())
                } else {
                    self.apply_hc_event(params);
                    Ok(Json::obj(vec![
                        ("ok", Json::Bool(true)),
                        ("terminalsCount", Json::Int(self.terminals.len() as i64)),
                    ]))
                }
            }
            "po.schedule_flush" => {
                let rid = params.get("runId").and_then(Json::as_str).unwrap_or("");
                let scheduled = if !rid.is_empty() {
                    self.schedule_flush_if_parent_idle(rid, 2000)
                } else {
                    false
                };
                Ok(Json::obj(vec![("scheduled", Json::Bool(scheduled))]))
            }
            "mailbox.schedule_flush" => {
                let rid = params.get("runId").and_then(Json::as_str).unwrap_or("");
                let role = params.get("role").and_then(Json::as_str).unwrap_or("");
                let scheduled = if !rid.is_empty() && !role.is_empty() {
                    self.schedule_flush_if_worker_idle(rid, role, 1500)
                } else {
                    false
                };
                Ok(Json::obj(vec![("scheduled", Json::Bool(scheduled))]))
            }
            "shutdown" => {
                if !self.allow_admin {
                    Err("shutdown requires --allow-admin".into())
                } else {
                    self.running = false;
                    Ok(Json::obj(vec![("shuttingDown", Json::Bool(true))]))
                }
            }
            _ => Err(format!("Unknown broker op: {op}")),
        };

        match res {
            Ok(data) => Json::obj(vec![("id", id), ("ok", Json::Bool(true)), ("data", data)]).to_json_string(),
            Err(err) => Json::obj(vec![
                ("id", id),
                ("ok", Json::Bool(false)),
                ("error", Json::Str(err)),
            ])
            .to_json_string(),
        }
    }

    fn handle_client_read(&mut self, fd: RawFd) {
        let mut tmp = [0u8; 8192];
        let mut peer_eof = false;
        let mut proto_error = false;
        let mut messages: Vec<(Json, FrameMode)> = Vec::new();

        {
            let Some(c) = self.clients.get_mut(&fd) else {
                return;
            };
            let now_read = Instant::now();
            loop {
                match c.stream.read(&mut tmp) {
                    Ok(0) => {
                        peer_eof = true;
                        break;
                    }
                    Ok(n) => {
                        c.last_activity = now_read;
                        if c.inbuf.len() + n > MAX_INBUF_BYTES {
                            proto_error = true;
                            break;
                        }
                        c.inbuf.extend_from_slice(&tmp[..n]);
                        // Parse completed frames incrementally while reading so pipelined traffic stays bounded.
                        while !c.inbuf.is_empty() && !proto_error {
                            if c.mode == FrameMode::Unknown {
                                let b0 = c.inbuf[0];
                                c.mode = if matches!(b0, b'{' | b'[' | b' ' | b'\n' | b'\r' | b'\t') {
                                    FrameMode::Ndjson
                                } else {
                                    FrameMode::Bin
                                };
                            }
                            match c.mode {
                                FrameMode::Bin => {
                                    if c.inbuf.len() < 4 {
                                        break;
                                    }
                                    let len = u32::from_be_bytes([
                                        c.inbuf[0], c.inbuf[1], c.inbuf[2], c.inbuf[3],
                                    ]) as usize;
                                    if len > MAX_FRAME_BYTES {
                                        proto_error = true;
                                        break;
                                    }
                                    if c.inbuf.len() < 4 + len {
                                        break;
                                    }
                                    let Ok(s) = std::str::from_utf8(&c.inbuf[4..4 + len]) else {
                                        proto_error = true;
                                        break;
                                    };
                                    match JsonParser::parse(s) {
                                        Ok(val) => messages.push((val, FrameMode::Bin)),
                                        Err(_) => {
                                            proto_error = true;
                                            break;
                                        }
                                    }
                                    c.inbuf.drain(..4 + len);
                                }
                                FrameMode::Ndjson => {
                                    let Some(nl) = c.inbuf.iter().position(|&b| b == b'\n') else {
                                        if c.inbuf.len() > MAX_FRAME_BYTES {
                                            proto_error = true;
                                        }
                                        break;
                                    };
                                    if nl > MAX_FRAME_BYTES {
                                        proto_error = true;
                                        break;
                                    }
                                    let Ok(line) = std::str::from_utf8(&c.inbuf[..nl]) else {
                                        proto_error = true;
                                        break;
                                    };
                                    let trimmed = line.trim();
                                    if !trimmed.is_empty() {
                                        match JsonParser::parse(trimmed) {
                                            Ok(val) => messages.push((val, FrameMode::Ndjson)),
                                            Err(_) => {
                                                proto_error = true;
                                                break;
                                            }
                                        }
                                    }
                                    c.inbuf.drain(..=nl);
                                }
                                FrameMode::Unknown => break,
                            }
                        }
                        if proto_error {
                            break;
                        }
                    }
                    Err(ref e) if e.raw_os_error() == Some(EAGAIN) => break,
                    Err(ref e) if e.raw_os_error() == Some(EINTR) => continue,
                    Err(_) => {
                        proto_error = true;
                        break;
                    }
                }
            }
        }

        if let Some(c) = self.clients.get_mut(&fd) {
            if c.inbuf.is_empty() && c.inbuf.capacity() > 16_384 {
                c.inbuf.shrink_to(1024);
            }
        }

        for (req, mode) in messages {
            let payload = self.handle_rpc_raw(&req, fd);
            let framed = encode_raw_frame(&payload, mode);
            if !self.queue_write(fd, &framed) || !self.flush_client(fd) {
                self.drop_client(fd);
                return;
            }
        }

        if proto_error || peer_eof {
            self.drop_client(fd);
        }
    }

    // ---- Non-blocking `hc events --json` Bridge with Herdr-Restart Auto-Reconnect ----
    fn start_hc_bridge(&mut self) {
        if !self.hc.enabled {
            return;
        }
        self.stop_hc_bridge();
        let mut cmd = Command::new(&self.hc.hc_bin);
        cmd.args(["events", "--json"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        unsafe {
            cmd.pre_exec(|| {
                signal(SIGINT, SIG_DFL);
                signal(SIGTERM, SIG_DFL);
                signal(SIGPIPE, SIG_DFL);
                Ok(())
            });
        }
        match cmd.spawn()
        {
            Ok(mut child) => {
                if let Some(stdout) = child.stdout.take() {
                    let raw_fd = stdout.into_raw_fd();
                    if set_nonblocking(raw_fd).is_ok()
                        && kq_ctl(self.kq, raw_fd as usize, EVFILT_READ, EV_ADD | EV_ENABLE)
                    {
                        self.hc.child = Some(child);
                        self.hc.fd = Some(raw_fd);
                        self.hc.buf.clear();
                        self.hc.state = "connected";
                        self.hc.next_retry = None;
                        return;
                    }
                    unsafe { close(raw_fd) };
                }
                let _ = child.kill();
                let _ = child.wait();
                self.schedule_hc_reconnect();
            }
            Err(_) => {
                self.schedule_hc_reconnect();
            }
        }
    }

    fn stop_hc_bridge(&mut self) {
        if let Some(fd) = self.hc.fd.take() {
            let _ = kq_ctl(self.kq, fd as usize, EVFILT_READ, EV_DELETE);
            unsafe { close(fd) };
        }
        if let Some(mut child) = self.hc.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        self.hc.buf.clear();
    }

    fn schedule_hc_reconnect(&mut self) {
        self.stop_hc_bridge();
        self.terminals.clear();
        self.pid_index_dirty = true;
        self.terminals_json_cache = None;
        self.hc.state = "reconnecting";
        let delay = self.hc.backoff_ms.clamp(500, 30_000);
        self.hc.next_retry = Some(Instant::now() + Duration::from_millis(delay));
        self.hc.backoff_ms = (delay * 2).min(30_000);
    }

    fn handle_hc_read(&mut self) {
        let Some(fd) = self.hc.fd else {
            return;
        };
        let mut tmp = [0u8; 16_384];
        let mut eof = false;
        let mut overflow = false;
        loop {
            let n = unsafe {
                extern "C" {
                    fn read(fd: c_int, buf: *mut c_void, count: usize) -> isize;
                }
                read(fd, tmp.as_mut_ptr() as *mut c_void, tmp.len())
            };
            if n > 0 {
                self.hc.buf.extend_from_slice(&tmp[..n as usize]);
                if self.hc.buf.len() > MAX_FRAME_BYTES {
                    overflow = true;
                    break;
                }
            } else if n == 0 {
                eof = true;
                break;
            } else {
                let err = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
                if err == EAGAIN {
                    break;
                }
                if err == EINTR {
                    continue;
                }
                eof = true;
                break;
            }
        }
        if overflow {
            self.schedule_hc_reconnect();
            return;
        }

        // Zero-copy line dispatch: scan in-place without cloning 1MB snapshots into a second Vec!
        let mut consumed = 0usize;
        while let Some(rel_nl) = self.hc.buf[consumed..].iter().position(|&b| b == b'\n') {
            let end = consumed + rel_nl;
            let head_len = (end - consumed).min(160);
            let is_snapshot = self.hc.buf[consumed..consumed + head_len]
                .windows(13)
                .any(|w| w == b"\"terminals\":[");
            if is_snapshot {
                let buf = std::mem::take(&mut self.hc.buf);
                if let Ok(s) = std::str::from_utf8(&buf[consumed..end]) {
                    let trimmed = s.trim();
                    if !trimmed.is_empty() {
                        self.hc.backoff_ms = 500;
                        self.apply_hc_terminals_snapshot_streaming(trimmed);
                    }
                }
                self.hc.buf = buf;
            } else if let Ok(s) = std::str::from_utf8(&self.hc.buf[consumed..end]) {
                let trimmed = s.trim();
                if !trimmed.is_empty() {
                    if let Ok(rec) = JsonParser::parse(trimmed) {
                        self.hc.backoff_ms = 500;
                        self.apply_hc_event(&rec);
                    }
                }
            }
            consumed = end + 1;
        }
        if consumed > 0 {
            if consumed >= self.hc.buf.len() {
                self.hc.buf.clear();
            } else {
                self.hc.buf.drain(..consumed);
            }
        }
        if self.hc.buf.is_empty() && self.hc.buf.capacity() > 16_384 {
            self.hc.buf.shrink_to(4096);
            release_unused_memory(&self.db);
        }

        if eof {
            self.schedule_hc_reconnect();
        }
    }

    // Zero-waste streaming scanner for `{"terminals":[...]}`: skips hundreds of `finished`
    // terminals without ever allocating a multi-MB AST, keeping daemon phys_footprint < 2 MB!
    fn apply_hc_terminals_snapshot_streaming(&mut self, line: &str) {
        self.hc_events += 1;
        self.terminals_json_cache = None;
        self.terminals.clear();
        self.pid_index_dirty = true;
        let bytes = line.as_bytes();
        let Some(key_pos) = line.find("\"terminals\":[") else {
            return;
        };
        let arr_start = key_pos + "\"terminals\":".len();
        let mut i = arr_start + 1;
        let mut in_str = false;
        let mut esc = false;
        let mut depth = 0i32;
        let mut obj_start: Option<usize> = None;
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
                                let slice = &line[s..=i];
                                // Skip 500+ finished terminals with ZERO heap allocation!
                                if !slice.contains("\"state\":\"finished\"") {
                                    if let Ok(t) = JsonParser::parse(slice) {
                                        if let Some(ct) = CompactTerminal::from_json(&t) {
                                            if !ct.address.contains('/') && ct.state != "finished" {
                                                self.terminals.insert(ct.address.clone(), ct);
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                    b']' if depth == 0 => break,
                    _ => {}
                }
            }
            i += 1;
        }
        release_unused_memory(&self.db);
        self.check_existing_failures();
        // Sweep any live run whose parent is already idle/done and has stranded poInbox items!
        self.sweep_idle_po_flushes();
    }

    fn sweep_idle_po_flushes(&mut self) {
        if self.hj_team_bin.is_none() {
            return;
        }
        let mut run_parents: HashMap<String, String> = HashMap::new();
        for t in self.terminals.values() {
            if let (Some(rid), Some(par)) = (t.label("hc.team.run"), t.label("hc.team.parent")) {
                run_parents.entry(rid.to_string()).or_insert_with(|| par.to_string());
            }
        }
        for (rid, par) in run_parents {
            if self.is_terminal_idle_or_done(&par) && self.run_has_po_inbox(&rid) {
                self.upsert_flush_job(&rid, None, 2000);
            }
        }
        let idle_workers: Vec<(String, String)> = self
            .terminals
            .values()
            .filter_map(|t| {
                if t.status_state != "idle" && t.status_state != "done" {
                    return None;
                }
                let rid = t.label("hc.team.run")?;
                let role = t.label("hc.team.role")?;
                Some((rid.to_string(), role.to_string()))
            })
            .collect();
        for (rid, role) in idle_workers {
            if self.run_has_peer_inbox(&rid, &role) {
                self.upsert_flush_job(&rid, Some(&role), 1500);
            }
        }
    }

    fn upsert_flush_job(&mut self, run_id: &str, role: Option<&str>, debounce_ms: u64) {
        if !self.auto_flush_enabled {
            return;
        }
        let key = match role {
            Some(r) => format!("{run_id}:role:{r}"),
            None => format!("{run_id}:po"),
        };
        let now = Instant::now();
        let target_due = now + Duration::from_millis(debounce_ms);
        if let Some(existing) = self.flush_jobs.get_mut(&key) {
            let max_due = existing.first_queued + Duration::from_millis(6000);
            existing.due = target_due.min(max_due);
        } else {
            self.flush_jobs.insert(
                key,
                FlushJob {
                    run_id: run_id.to_string(),
                    role: role.map(String::from),
                    quota_address: None,
                    due: target_due,
                    first_queued: now,
                    retries: 0,
                },
            );
        }
    }

    fn is_terminal_idle_or_done(&self, addr: &str) -> bool {
        let Some(t) = self.terminals.get(addr) else {
            return false;
        };
        t.status_state == "idle" || t.status_state == "done"
    }

    fn schedule_flush_if_parent_idle(&mut self, run_id: &str, debounce_ms: u64) -> bool {
        if !self.auto_flush_enabled {
            return false;
        }
        let parent_addr = self.terminals.values().find_map(|t| {
            if t.label("hc.team.run") == Some(run_id) {
                t.label("hc.team.parent").map(String::from)
            } else {
                None
            }
        });
        let Some(par) = parent_addr else {
            return false;
        };
        if !self.is_terminal_idle_or_done(&par) {
            return false;
        }
        self.upsert_flush_job(run_id, None, debounce_ms);
        true
    }

    fn schedule_flush_if_worker_idle(&mut self, run_id: &str, role: &str, debounce_ms: u64) -> bool {
        if !self.auto_flush_enabled {
            return false;
        }
        let worker_addr = self.terminals.values().find_map(|t| {
            if t.label("hc.team.run") == Some(run_id) && t.label("hc.team.role") == Some(role) {
                Some(t.address.clone())
            } else {
                None
            }
        });
        let Some(addr) = worker_addr else {
            return false;
        };
        if !self.is_terminal_idle_or_done(&addr) {
            return false;
        }
        self.upsert_flush_job(run_id, Some(role), debounce_ms);
        true
    }

    // Reuse the bounded child queue. The CLI owns quota classification, model policy
    // and revalidating the exact terminal before and after staging its replacement.
    fn check_existing_failures(&mut self) {
        let failed: Vec<_> = self.terminals.values()
            .filter(|t| matches!(t.status_state.as_str(), "blocked" | "error"))
            .map(|t| t.address.clone()).collect();
        for addr in failed { self.queue_quota_check(&addr); }
    }

    fn queue_quota_check(&mut self, addr: &str) {
        if !self.auto_flush_enabled { return; }
        let Some(t) = self.terminals.get(addr) else { return };
        let (Some(run), Some(role)) = (t.label("hc.team.run"), t.label("hc.team.role")) else { return };
        let now = Instant::now();
        self.flush_jobs.entry(format!("{run}:quota:{addr}")).or_insert_with(|| FlushJob {
            run_id: run.to_owned(), role: Some(role.to_owned()), quota_address: Some(addr.to_owned()),
            due: now + Duration::from_millis(2000), first_queued: now, retries: 0,
        });
    }

    fn apply_hc_event(&mut self, rec: &Json) {
        self.hc_events += 1;
        self.terminals_json_cache = None;
        if let Some(arr) = rec.get("terminals").and_then(Json::as_arr) {
            self.terminals.clear();
            self.pid_index_dirty = true;
            for t in arr {
                if let Some(ct) = CompactTerminal::from_json(t) {
                    if !ct.address.contains('/') && ct.state != "finished" {
                        self.terminals.insert(ct.address.clone(), ct);
                    }
                }
            }
            self.check_existing_failures();
            release_unused_memory(&self.db);
            return;
        }
        if rec.get("method").and_then(Json::as_str) != Some("event") {
            return;
        }
        let Some(p) = rec.get("params") else {
            return;
        };
        let Some(addr) = p.get("terminal").and_then(Json::as_str) else {
            return;
        };
        if addr.contains('/') {
            return;
        }
        let etype = p.get("type").and_then(Json::as_str).unwrap_or("");
        let data = p.get("data");
        match etype {
            "created" => {
                if let Some(d) = data {
                    if let Some(ct) = CompactTerminal::from_json(d) {
                        if !ct.address.contains('/') && ct.state != "finished" {
                            self.terminals.insert(addr.to_string(), ct);
                            self.pid_index_dirty = true;
                        }
                    }
                }
            }
            "finished" | "removed" => {
                self.terminals.remove(addr);
                self.pid_index_dirty = true;
            }
            "status" => {
                let status_val = data.and_then(|d| d.get("status"));
                if let (Some(cur), Some(sv)) = (self.terminals.get_mut(addr), status_val) {
                    cur.set_status(sv);
                    let st_str = cur.status_state.clone();
                    self.publish(
                        &format!("terminal:{addr}:status"),
                        Json::obj(vec![
                            ("address", Json::Str(addr.into())),
                            ("status", Json::Str(st_str.clone())),
                        ]),
                    );
                    if st_str == "idle" || st_str == "done" {
                        self.maybe_schedule_po_flush(addr);
                        self.maybe_schedule_worker_mailbox_flush(addr);
                    } else if matches!(st_str.as_str(), "error" | "blocked") {
                        self.queue_quota_check(addr);
                    }
                }
            }
            "labels" => {
                if let (Some(cur), Some(lbl)) = (
                    self.terminals.get_mut(addr),
                    data.and_then(|d| d.get("labels")),
                ) {
                    cur.set_labels(lbl);
                }
            }
            "turn" => {
                if let (Some(cur), Some(turn)) = (
                    self.terminals.get_mut(addr),
                    data.and_then(|d| d.get("turn")),
                ) {
                    cur.set_turn(turn);
                }
            }
            "title" => {
                if let (Some(cur), Some(title)) = (
                    self.terminals.get_mut(addr),
                    data.and_then(|d| d.get("title")),
                ) {
                    cur.set_title(title);
                }
            }
            _ => {}
        }
        if self.hc_events % 64 == 0 {
            release_unused_memory(&self.db);
        }
    }

    fn maybe_schedule_po_flush(&mut self, parent_addr: &str) {
        if !self.auto_flush_enabled {
            return;
        }
        let mut run_ids = HashSet::new();
        for t in self.terminals.values() {
            if t.label("hc.team.parent") == Some(parent_addr) {
                if let Some(rid) = t.label("hc.team.run") {
                    run_ids.insert(rid.to_string());
                }
            }
        }
        for rid in run_ids {
            if self.run_has_po_inbox(&rid) {
                self.upsert_flush_job(&rid, None, 1500);
            }
        }
    }

    fn maybe_schedule_worker_mailbox_flush(&mut self, worker_addr: &str) {
        if !self.auto_flush_enabled {
            return;
        }
        let info = self.terminals.get(worker_addr).and_then(|t| {
            let rid = t.label("hc.team.run")?;
            let role = t.label("hc.team.role")?;
            Some((rid.to_string(), role.to_string()))
        });
        if let Some((rid, role)) = info {
            if self.run_has_peer_inbox(&rid, &role) {
                self.upsert_flush_job(&rid, Some(&role), 1200);
            }
        }
    }

    fn run_has_po_inbox(&self, run_id: &str) -> bool {
        let run_dir = self.runs_dir.join(run_id);
        let ev_size = fs::metadata(run_dir.join("events.jsonl")).map(|m| m.len()).ok();
        let open_p = run_dir.join("board-open.json");
        if let Ok(raw) = fs::read_to_string(&open_p) {
            let trimmed = raw.trim_start();
            // Verify board-open.json matches current events.jsonl size before trusting poNeedsFlush=false;
            // if stale or behind an unlocked concurrent append, fail-open so flush-po reconciles cleanly.
            if let Some(sz) = ev_size {
                let expected_false = format!("{{\"eventOffset\":{sz},\"poNeedsFlush\":false");
                if trimmed.starts_with(&expected_false) {
                    return false;
                }
                let expected_true = format!("{{\"eventOffset\":{sz},\"poNeedsFlush\":true");
                if trimmed.starts_with(&expected_true) {
                    return true;
                }
                let expected_off = format!("{{\"eventOffset\":{sz},");
                if !trimmed.starts_with(&expected_off) {
                    return sz > 0;
                }
            }
            if trimmed.contains("\"poInbox\":{\"items\":[],\"rawCount\":0") || trimmed.contains("\"poInbox\":[]") {
                return false;
            }
            return trimmed.contains("\"poInbox\":");
        }
        let st_p = run_dir.join("state.json");
        let Ok(raw) = fs::read_to_string(&st_p) else {
            return false;
        };
        !raw.contains("\"poInbox\":[]")
    }

    fn run_has_peer_inbox(&self, run_id: &str, role: &str) -> bool {
        let open_p = self.runs_dir.join(run_id).join("board-open.json");
        if let Ok(raw) = fs::read_to_string(&open_p) {
            if raw.contains("\"peerInboxes\":{}") {
                return false;
            }
            if let Some(idx) = raw.find("\"peerInboxes\":{") {
                let needle = format!("\"{role}\":[");
                return raw[idx..].contains(&needle);
            }
        }
        let st_p = self.runs_dir.join(run_id).join("state.json");
        let Ok(raw) = fs::read_to_string(&st_p) else {
            return false;
        };
        if let Some(idx) = raw.find("\"inboxes\":{") {
            let needle = format!("\"{role}\":[{{");
            return raw[idx..].contains(&needle);
        }
        false
    }

    fn resolve_hj_team_bin(&self) -> Option<String> {
        if let Some(ref b) = self.hj_team_bin {
            if Path::new(b).exists() {
                return Some(b.clone());
            }
        }
        let home = env::var("HOME").unwrap_or_default();
        let fallback = format!("{home}/.local/bin/hj-team");
        if Path::new(&fallback).exists() {
            Some(fallback)
        } else {
            None
        }
    }

    fn tick_timers(&mut self) {
        let now = Instant::now();
        // Drop stalled clients holding incomplete frames past INCOMPLETE_FRAME_TIMEOUT
        let stale_fds: Vec<RawFd> = self
            .clients
            .iter()
            .filter(|(_, c)| !c.inbuf.is_empty() && now.saturating_duration_since(c.last_activity) > INCOMPLETE_FRAME_TIMEOUT)
            .map(|(fd, _)| *fd)
            .collect();
        for fd in stale_fds {
            self.drop_client(fd);
        }
        // Low-frequency periodic idle sweep (every 25s ONLY when tracked runs exist; 0% idle CPU when empty)
        // prevents stranded PO/peer inboxes if an RPC timed out under heavy CPU load.
        if self.auto_flush_enabled && !self.terminals.is_empty() {
            match self.next_idle_sweep {
                Some(due) if now >= due => {
                    self.sweep_idle_po_flushes();
                    self.next_idle_sweep = Some(now + Duration::from_secs(25));
                }
                None => {
                    self.next_idle_sweep = Some(now + Duration::from_secs(25));
                }
                _ => {}
            }
        } else {
            self.next_idle_sweep = None;
        }
        let mut retries: Vec<FlushJob> = Vec::new();
        let mut kept: Vec<FlushChild> = Vec::new();
        for mut fc in self.flush_children.drain(..) {
            let pid = fc.child.id() as c_int;
            let mut status: c_int = 0;
            let rc = unsafe { waitpid(pid, &mut status, WNOHANG) };
            if rc == 0 {
                let timeout = if fc.job.quota_address.is_some() { 150 } else { 30 };
                if fc.spawned_at.elapsed() > Duration::from_secs(timeout) {
                    let _ = fc.child.kill();
                    let _ = fc.child.wait();
                    if fc.job.quota_address.is_none() && fc.job.retries < 2 {
                        fc.job.retries += 1;
                        fc.job.due = now + Duration::from_millis(2000 * (fc.job.retries as u64));
                        fc.job.first_queued = now;
                        retries.push(fc.job);
                    }
                } else {
                    kept.push(fc);
                }
            } else {
                let exited_ok = (status & 0x7f) == 0 && ((status >> 8) & 0xff) == 0;
                if !exited_ok && fc.job.quota_address.is_none() && fc.job.retries < 3 {
                    fc.job.retries += 1;
                    fc.job.due = now + Duration::from_millis(2000 * (fc.job.retries as u64));
                    fc.job.first_queued = now;
                    retries.push(fc.job);
                }
            }
        }
        self.flush_children = kept;
        for job in retries {
            let key = match &job.role {
                Some(r) => format!("{}:role:{r}", job.run_id),
                None => format!("{}:po", job.run_id),
            };
            self.flush_jobs.entry(key).or_insert(job);
        }

        if let Some(retry_at) = self.hc.next_retry {
            if now >= retry_at {
                self.hc.next_retry = None;
                self.start_hc_bridge();
            }
        }

        let due_keys: Vec<String> = self
            .flush_jobs
            .iter()
            .filter(|(_, job)| now >= job.due)
            .map(|(k, _)| k.clone())
            .collect();
        for key in due_keys {
            if self.flush_children.len() >= 4 {
                if let Some(j) = self.flush_jobs.get_mut(&key) {
                    j.due = now + Duration::from_millis(1500);
                }
                continue;
            }
            let Some(mut job) = self.flush_jobs.remove(&key) else {
                continue;
            };
            let Some(bin) = self.resolve_hj_team_bin() else {
                if job.retries < 2 {
                    job.retries += 1;
                    job.due = now + Duration::from_millis(5000);
                    self.flush_jobs.insert(key, job);
                }
                continue;
            };
            let mut cmd = Command::new(&bin);
            if let (Some(addr), Some(role)) = (&job.quota_address, &job.role) {
                let Some(t) = self.terminals.get(addr) else { continue };
                if !matches!(t.status_state.as_str(), "blocked" | "error") { continue; }
                cmd.args(["fallback", role, "--run", &job.run_id, "--if-quota-at", addr, "--json"]);
            } else if let Some(ref role) = job.role {
                cmd.args(["flush-inbox", "--role", role, "--run", &job.run_id, "--json"]);
            } else {
                cmd.args(["flush-po", "--run", &job.run_id, "--json"]);
            }
            cmd.stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            unsafe {
                cmd.pre_exec(|| {
                    signal(SIGINT, SIG_DFL);
                    signal(SIGTERM, SIG_DFL);
                    signal(SIGPIPE, SIG_DFL);
                    Ok(())
                });
            }
            match cmd.spawn() {
                Ok(child) => {
                    self.flush_children.push(FlushChild {
                        child,
                        job,
                        spawned_at: now,
                    });
                }
                Err(_) if job.retries < 2 => {
                    job.retries += 1;
                    job.due = now + Duration::from_millis(3000);
                    self.flush_jobs.insert(key, job);
                }
                Err(_) => {}
            }
        }
    }

    fn next_timeout(&self) -> Option<Timespec> {
        let mut earliest: Option<Instant> = None;
        if let Some(t) = self.hc.next_retry {
            earliest = Some(earliest.map_or(t, |e| e.min(t)));
        }
        if let Some(t) = self.next_idle_sweep {
            earliest = Some(earliest.map_or(t, |e| e.min(t)));
        }
        for job in self.flush_jobs.values() {
            earliest = Some(earliest.map_or(job.due, |e| e.min(job.due)));
        }
        if !self.flush_children.is_empty() {
            let reap = Instant::now() + Duration::from_millis(500);
            earliest = Some(earliest.map_or(reap, |e| e.min(reap)));
        }
        for c in self.clients.values() {
            if !c.inbuf.is_empty() {
                let dl = c.last_activity + INCOMPLETE_FRAME_TIMEOUT;
                earliest = Some(earliest.map_or(dl, |e| e.min(dl)));
            }
        }
        earliest.map(|t| {
            let dur = t.saturating_duration_since(Instant::now());
            Timespec {
                tv_sec: dur.as_secs() as c_long,
                tv_nsec: dur.subsec_nanos() as c_long,
            }
        })
    }

    fn run(&mut self) -> i32 {
        let mut events = [Kevent {
            ident: 0,
            filter: 0,
            flags: 0,
            fflags: 0,
            data: 0,
            udata: ptr::null_mut(),
        }; 64];

        while self.running {
            self.tick_timers();
            let timeout = self.next_timeout();
            let ts_ptr = timeout.as_ref().map_or(ptr::null(), |t| t as *const Timespec);
            let n = unsafe {
                kevent(
                    self.kq,
                    ptr::null(),
                    0,
                    events.as_mut_ptr(),
                    events.len() as c_int,
                    ts_ptr,
                )
            };
            if n < 0 {
                let err = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
                if err == EINTR {
                    continue;
                }
                self.exit_code = 1;
                break;
            }
            for i in 0..(n as usize) {
                let ev = events[i];
                if ev.filter == EVFILT_SIGNAL {
                    self.running = false;
                    break;
                }
                let fd = ev.ident as RawFd;
                if fd == self.listener_fd {
                    loop {
                        match self.listener.accept() {
                            Ok((stream, _)) => {
                                if self.clients.len() >= MAX_CLIENTS {
                                    drop(stream);
                                    continue;
                                }
                                let cfd = stream.as_raw_fd();
                                if set_nonblocking(cfd).is_err() {
                                    drop(stream);
                                    continue;
                                }
                                if !kq_ctl(self.kq, cfd as usize, EVFILT_READ, EV_ADD | EV_ENABLE) {
                                    drop(stream);
                                    continue;
                                }
                                self.clients.insert(
                                    cfd,
                                    ClientConn {
                                        stream,
                                        mode: FrameMode::Unknown,
                                        inbuf: Vec::with_capacity(512),
                                        outbuf: VecDeque::new(),
                                        write_armed: false,
                                        topics: HashSet::new(),
                                        last_activity: Instant::now(),
                                    },
                                );
                            }
                            Err(ref e) if e.raw_os_error() == Some(EAGAIN) => break,
                            Err(_) => break,
                        }
                    }
                } else if Some(fd) == self.hc.fd {
                    self.handle_hc_read();
                } else if ev.filter == EVFILT_READ {
                    self.handle_client_read(fd);
                } else if ev.filter == EVFILT_WRITE {
                    if !self.flush_client(fd) || (ev.flags & EV_EOF) != 0 {
                        self.drop_client(fd);
                    }
                }
            }
        }

        // Clean shutdown: stop scheduling new flushes and bound wait on active flush children (2s grace -> SIGKILL)
        self.flush_jobs.clear();
        let fds: Vec<RawFd> = self.clients.keys().copied().collect();
        for fd in fds {
            self.drop_client(fd);
        }
        self.stop_hc_bridge();
        let deadline = Instant::now() + Duration::from_secs(2);
        while !self.flush_children.is_empty() && Instant::now() < deadline {
            let mut still = Vec::new();
            for mut fc in self.flush_children.drain(..) {
                match fc.child.try_wait() {
                    Ok(Some(_)) => {}
                    _ => still.push(fc),
                }
            }
            self.flush_children = still;
            if !self.flush_children.is_empty() {
                std::thread::sleep(Duration::from_millis(50));
            }
        }
        for mut fc in self.flush_children.drain(..) {
            let _ = fc.child.kill();
            let _ = fc.child.wait();
        }
        let _ = fs::remove_file(&self.socket_path);
        unsafe { close(self.kq) };
        self.exit_code
    }
}

fn encode_raw_frame(payload: &str, mode: FrameMode) -> Vec<u8> {
    let bytes = payload.as_bytes();
    if mode == FrameMode::Ndjson {
        let mut out = Vec::with_capacity(bytes.len() + 1);
        out.extend_from_slice(bytes);
        out.push(b'\n');
        out
    } else {
        let mut out = Vec::with_capacity(4 + bytes.len());
        out.extend_from_slice(&(bytes.len() as u32).to_be_bytes());
        out.extend_from_slice(bytes);
        out
    }
}

fn build_open_board_prefix(run_id: &str, state_val: &Json) -> String {
    let _ = run_id;
    let slices_all = extract_values_arr(state_val.get("slices"));
    let facts = extract_active_arr(state_val.get("facts"));
    let waivers = extract_active_arr(state_val.get("waivers"));
    let po_inbox = state_val
        .get("poInbox")
        .cloned()
        .unwrap_or(Json::Arr(Vec::new()));
    let event_count = state_val.get("eventCount").and_then(Json::as_i64).unwrap_or(0);
    let mut open_cnt = 0i64;
    let mut done_cnt = 0i64;
    let mut closed_cnt = 0i64;
    let mut open_slices = Vec::new();
    for s in slices_all {
        let phase = s.get("phase").and_then(Json::as_str).unwrap_or("");
        let outcome = s.get("outcome").and_then(Json::as_str).unwrap_or("");
        if phase != "done" {
            open_cnt += 1;
            open_slices.push(s);
        } else if outcome == "closed" {
            closed_cnt += 1;
        } else {
            done_cnt += 1;
        }
    }
    let mut out = String::with_capacity(2048);
    out.push_str(&format!(
        "\"eventCount\":{event_count},\"openSliceCount\":{open_cnt},\"doneSliceCount\":{done_cnt},\"closedSliceCount\":{closed_cnt},\"slices\":"
    ));
    Json::Arr(open_slices).write_to(&mut out);
    out.push_str(",\"facts\":");
    Json::Arr(facts).write_to(&mut out);
    out.push_str(",\"waivers\":");
    Json::Arr(waivers).write_to(&mut out);
    out.push_str(",\"poInbox\":");
    po_inbox.write_to(&mut out);
    out
}

fn extract_values_arr(val: Option<&Json>) -> Vec<Json> {
    match val {
        Some(Json::Obj(entries)) => entries.iter().map(|(_, v)| v.clone()).collect(),
        Some(Json::Arr(items)) => items.clone(),
        _ => Vec::new(),
    }
}

fn extract_active_arr(val: Option<&Json>) -> Vec<Json> {
    extract_values_arr(val)
        .into_iter()
        .filter(|item| item.get("active").and_then(Json::as_bool) != Some(false))
        .collect()
}

// ============================================================================
// Entrypoint & Single-Instance Flock Lock
// ============================================================================

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    let home = env::var("HOME").unwrap_or_else(|_| "/tmp".into());
    let default_state = PathBuf::from(&home).join(".local/state/hj-team");
    let mut socket_path = default_state.join("broker.sock");
    let mut db_path = default_state.join("broker.db");
    let mut runs_dir = default_state.join("runs");
    let mut hc_bin = env::var("HC_BIN").unwrap_or_else(|_| format!("{home}/.local/bin/hc"));
    let mut hj_team_bin: Option<String> = Some(format!("{home}/.local/bin/hj-team"));
    let mut auto_flush_enabled = true;
    let mut allow_admin = env::var("HJ_TEAM_ALLOW_ADMIN").ok().as_deref() == Some("1");
    let mut watch_hc = true;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--socket" if i + 1 < args.len() => {
                socket_path = PathBuf::from(&args[i + 1]);
                i += 2;
            }
            "--db" if i + 1 < args.len() => {
                db_path = PathBuf::from(&args[i + 1]);
                i += 2;
            }
            "--runs-dir" if i + 1 < args.len() => {
                runs_dir = PathBuf::from(&args[i + 1]);
                i += 2;
            }
            "--hc-bin" if i + 1 < args.len() => {
                hc_bin = args[i + 1].clone();
                i += 2;
            }
            "--hj-team-bin" if i + 1 < args.len() => {
                hj_team_bin = Some(args[i + 1].clone());
                i += 2;
            }
            "--no-hc" => {
                watch_hc = false;
                i += 1;
            }
            "--no-auto-flush" => {
                auto_flush_enabled = false;
                hj_team_bin = None;
                i += 1;
            }
            "--allow-admin" => {
                allow_admin = true;
                i += 1;
            }
            "-h" | "--help" => {
                println!(
                    "hj-teamd — ultra-compact Rust kqueue+SQLite broker daemon\n\
                     Usage: hj-teamd [--socket PATH] [--db PATH] [--runs-dir DIR] [--hc-bin PATH] [--no-hc] [--no-auto-flush]"
                );
                return;
            }
            _ => i += 1,
        }
    }

    if let Some(parent) = socket_path.parent() {
        if let Err(e) = ensure_private_dir(parent) {
            eprintln!("hj-teamd: mkdir failed: {e}");
            std::process::exit(1);
        }
    }

    // Restrict newly created files (lock, pid, socket, db) to owner-only permissions.
    unsafe { umask(0o077) };

    // Single-instance advisory flock adjacent to socket_path (prevents duplicate daemons)
    let lock_path = socket_path.with_extension("lock");
    let lock_file = match OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .open(&lock_path)
    {
        Ok(f) => f,
        Err(e) => {
            eprintln!("hj-teamd: open lockfile failed: {e}");
            std::process::exit(1);
        }
    };
    let _ = ensure_private_file(&lock_path);
    if unsafe { flock(lock_file.as_raw_fd(), LOCK_EX | LOCK_NB) } != 0 {
        println!(
            "{}",
            Json::obj(vec![
                ("status", Json::Str("already_running".into())),
                ("socketPath", Json::Str(socket_path.display().to_string())),
            ])
            .to_json_string()
        );
        return;
    }

    // Write PID file
    let pid_path = socket_path.with_extension("pid");
    let _ = fs::write(&pid_path, format!("{}\n", std::process::id()));
    let _ = ensure_private_file(&pid_path);

    // Ignore SIGPIPE & route SIGINT/SIGTERM to kqueue EVFILT_SIGNAL
    unsafe {
        signal(SIGPIPE, SIG_IGN);
        signal(SIGINT, SIG_IGN);
        signal(SIGTERM, SIG_IGN);
    }

    // Safe stale socket unlink AFTER holding flock
    let _ = fs::remove_file(&socket_path);
    let listener = match UnixListener::bind(&socket_path) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("hj-teamd: bind {} failed: {e}", socket_path.display());
            std::process::exit(1);
        }
    };
    if let Err(e) = ensure_private_file(&socket_path) {
        eprintln!("hj-teamd: {e}");
        let _ = fs::remove_file(&socket_path);
        std::process::exit(1);
    }
    let listener_fd = listener.as_raw_fd();
    if let Err(e) = set_nonblocking(listener_fd) {
        eprintln!("hj-teamd: nonblock listener: {e}");
        std::process::exit(1);
    }

    let db = match SqliteDb::open(&db_path.display().to_string()) {
        Ok(d) => d,
        Err(e) => {
            eprintln!("hj-teamd: sqlite open failed: {e}");
            let _ = fs::remove_file(&socket_path);
            std::process::exit(1);
        }
    };

    let kq = unsafe { kqueue() };
    if kq < 0 {
        eprintln!("hj-teamd: kqueue() failed");
        let _ = fs::remove_file(&socket_path);
        std::process::exit(1);
    }
    kq_ctl(kq, listener_fd as usize, EVFILT_READ, EV_ADD | EV_ENABLE);
    kq_ctl(kq, SIGINT as usize, EVFILT_SIGNAL, EV_ADD | EV_ENABLE);
    kq_ctl(kq, SIGTERM as usize, EVFILT_SIGNAL, EV_ADD | EV_ENABLE);

    if !Path::new(&hc_bin).exists() {
        hc_bin = "hc".into();
    }

    let mut daemon = Daemon {
        kq,
        listener,
        listener_fd,
        socket_path: socket_path.clone(),
        runs_dir,
        hj_team_bin,
        auto_flush_enabled,
        allow_admin,
        _lock_file: lock_file,
        db,
        clients: HashMap::new(),
        subs: HashMap::new(),
        terminals: HashMap::new(),
        pid_index: HashMap::new(),
        pid_index_dirty: true,
        meta_parent_cache: HashMap::new(),
        terminals_json_cache: None,
        board_cache: HashMap::new(),
        lru_tick: 0,
        hc: HcBridge {
            enabled: watch_hc,
            hc_bin,
            child: None,
            fd: None,
            buf: Vec::with_capacity(4096),
            state: if watch_hc { "reconnecting" } else { "disabled" },
            next_retry: None,
            backoff_ms: 500,
        },
        flush_jobs: HashMap::new(),
        flush_children: Vec::new(),
        next_idle_sweep: None,
        started_at: Instant::now(),
        requests: 0,
        cache_hits: 0,
        pushes: 0,
        hc_events: 0,
        running: true,
        exit_code: 0,
    };

    if watch_hc {
        daemon.start_hc_bridge();
    }

    println!(
        "{}",
        Json::obj(vec![
            ("status", Json::Str("listening".into())),
            ("engine", Json::Str("rust-kqueue".into())),
            ("pid", Json::Int(std::process::id() as i64)),
            ("socketPath", Json::Str(socket_path.display().to_string())),
            ("dbPath", Json::Str(db_path.display().to_string())),
            ("watchHcEvents", Json::Bool(watch_hc)),
        ])
        .to_json_string()
    );
    let _ = std::io::stdout().flush();

    let code = daemon.run();
    let _ = fs::remove_file(&pid_path);
    if code != 0 {
        std::process::exit(code);
    }
}
