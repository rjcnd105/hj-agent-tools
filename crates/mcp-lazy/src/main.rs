// mcp-lazy: Per-client lazy-spawn + idle-reap stdio wrapper for MCP servers.
// - Zero cross-client pooling (1 wrapper per session, ~1.8 MiB RSS): preserves exact cwd,
//   env, bank/policy isolation, progressToken, cancellation, and roots/list with 0 ID rewriting.
// - Exact-keyed schema cache (canonical cmd + canonical script args + real cwd + watched files
//   content SHA-256 + selected env vars) serves `initialize` + `tools/list` with 0 child spawns.
// - Lazily spawns child on first real tool/resource/prompt call (replaying original `initialize`
//   params + `notifications/initialized`) and reaps child after `--idle-secs` when in-flight == 0.
// - Guarantees clean child termination on client stdin EOF (0 orphans).

mod json_mini;
mod sha256;

use std::collections::{HashMap, HashSet};
use std::env;
use std::fs::{self, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{self, Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use json_mini::{json_escape, parse_top_array, parse_top_object};
use sha256::Sha256;

const MAX_FRAME_BYTES: usize = 16 * 1024 * 1024;
const MAX_HEADER_BYTES: usize = 8192;
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(30);
const GRACEFUL_WAIT: Duration = Duration::from_secs(2);
const CACHE_SCHEMA_VERSION: u32 = 1;
const CACHE_TTL: Duration = Duration::from_secs(30 * 24 * 60 * 60);
const CACHE_MAX_ENTRIES: usize = 256;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Framing {
    Ndjson,
    ContentLength,
}

#[derive(Clone)]
struct Config {
    idle_secs: u64,
    no_cache: bool,
    cache_dir: PathBuf,
    cache_envs: Vec<String>,
    cache_env_prefixes: Vec<String>,
    cache_files: Vec<String>,
    cmd: String,
    args: Vec<String>,
}

fn default_cache_dir() -> PathBuf {
    if let Ok(d) = env::var("MCP_LAZY_CACHE_DIR") {
        if !d.is_empty() {
            return PathBuf::from(d);
        }
    }
    let home = env::var("HOME").unwrap_or_else(|_| "/tmp".into());
    PathBuf::from(home).join(".cache/mcp-lazy")
}

fn expand_tilde(path: &str) -> PathBuf {
    if let Some(rest) = path.strip_prefix("~/") {
        let home = env::var("HOME").unwrap_or_else(|_| "/tmp".into());
        return PathBuf::from(home).join(rest);
    }
    PathBuf::from(path)
}

fn parse_cli() -> Result<Config, String> {
    let raw: Vec<String> = env::args().skip(1).collect();
    let mut idle_secs: u64 = 180;
    let mut no_cache = false;
    let mut cache_dir = default_cache_dir();
    let mut cache_envs: Vec<String> = Vec::new();
    let mut cache_env_prefixes: Vec<String> = Vec::new();
    let mut cache_files: Vec<String> = Vec::new();
    let mut i = 0;

    while i < raw.len() {
        match raw[i].as_str() {
            "--" => {
                i += 1;
                break;
            }
            "--idle-secs" => {
                let v = raw.get(i + 1).ok_or("--idle-secs requires a value")?;
                idle_secs = v.parse::<u64>().map_err(|_| format!("invalid --idle-secs: {v}"))?;
                i += 2;
            }
            "--cache-dir" => {
                let v = raw.get(i + 1).ok_or("--cache-dir requires a value")?;
                cache_dir = expand_tilde(v);
                i += 2;
            }
            "--cache-env" => {
                let v = raw.get(i + 1).ok_or("--cache-env requires a value")?;
                cache_envs.push(v.clone());
                i += 2;
            }
            "--cache-env-prefix" => {
                let v = raw.get(i + 1).ok_or("--cache-env-prefix requires a value")?;
                cache_env_prefixes.push(v.clone());
                i += 2;
            }
            "--cache-file" => {
                let v = raw.get(i + 1).ok_or("--cache-file requires a value")?;
                cache_files.push(v.clone());
                i += 2;
            }
            "--no-cache" => {
                no_cache = true;
                i += 1;
            }
            "-h" | "--help" => {
                eprintln!(
                    "Usage: mcp-lazy [--idle-secs N] [--cache-dir DIR] [--cache-env VAR]... [--cache-file PATH]... [--no-cache] -- <cmd> [args...]"
                );
                process::exit(0);
            }
            other if other.starts_with('-') => {
                return Err(format!("unknown option: {other}"));
            }
            _ => break,
        }
    }

    if i >= raw.len() {
        return Err("missing command after `--`".into());
    }
    let cmd = raw[i].clone();
    let args = raw[i + 1..].to_vec();
    cache_envs.sort();
    cache_envs.dedup();
    cache_env_prefixes.sort();
    cache_env_prefixes.dedup();
    cache_files.sort();
    cache_files.dedup();

    Ok(Config {
        idle_secs,
        no_cache,
        cache_dir,
        cache_envs,
        cache_env_prefixes,
        cache_files,
        cmd,
        args,
    })
}

fn find_in_path(bin: &str) -> Option<PathBuf> {
    if bin.contains('/') {
        let p = PathBuf::from(bin);
        return if p.exists() { Some(p) } else { None };
    }
    let path_var = env::var("PATH").ok()?;
    for dir in path_var.split(':') {
        if dir.is_empty() {
            continue;
        }
        let cand = Path::new(dir).join(bin);
        if cand.is_file() {
            return Some(cand);
        }
    }
    None
}

fn is_nix_store_file(canon: &Path) -> bool {
    canon.starts_with("/nix/store") && canon != Path::new("/nix/store")
}

fn hash_file_identity(h: &mut Sha256, path: &Path) {
    let Ok(canon) = fs::canonicalize(path) else {
        h.update_len_prefixed(b"missing");
        h.update_len_prefixed(path.to_string_lossy().as_bytes());
        return;
    };
    let file = fs::metadata(&canon).ok().filter(|meta| meta.is_file());
    // Only the resolved store target is immutable; a symlink can point out of the store.
    let immutable = file.is_some() && is_nix_store_file(&canon);
    h.update_len_prefixed(if immutable { b"nix-store-canon" } else { b"canon" });
    h.update_len_prefixed(canon.as_os_str().as_encoded_bytes());
    let Some(meta) = file else { return };
    h.update(&meta.len().to_be_bytes());
    if immutable {
        return;
    }
    if let Ok(mut f) = fs::File::open(&canon) {
        let mut buf = [0u8; 65536];
        while let Ok(n) = f.read(&mut buf) {
            if n == 0 {
                break;
            }
            h.update(&buf[..n]);
        }
    }
}

#[test]
fn nix_store_requires_an_absolute_component_boundary() {
    assert!(is_nix_store_file(Path::new("/nix/store/hash-name/bin/tool")));
    for path in ["/nix/store", "/nix/store-copy/file", "nix/store/file", "/tmp/nix/store/file"] {
        assert!(!is_nix_store_file(Path::new(path)));
    }
}

#[test]
fn mutable_identity_changes_even_with_same_size_and_mtime() {
    let path = env::temp_dir().join(format!("mcp-lazy-identity-{}", process::id()));
    let mut file = fs::File::create_new(&path).unwrap();
    let identity = || {
        let mut h = Sha256::new();
        hash_file_identity(&mut h, &path);
        h.finish_hex()
    };
    file.write_all(b"old").unwrap();
    let mtime = file.metadata().unwrap().modified().unwrap();
    let before = identity();
    fs::write(&path, b"new").unwrap();
    file.set_modified(mtime).unwrap();
    let after = identity();
    fs::remove_file(path).unwrap();
    assert_ne!(before, after);
}

fn compute_cache_key(cfg: &Config, init_params_raw: &str) -> String {
    let mut h = Sha256::new();
    h.update(&CACHE_SCHEMA_VERSION.to_be_bytes());

    h.update_len_prefixed(b"cmd");
    h.update_len_prefixed(cfg.cmd.as_bytes());
    if let Some(resolved) = find_in_path(&cfg.cmd) {
        if let Ok(canon) = fs::canonicalize(&resolved) {
            h.update_len_prefixed(canon.to_string_lossy().as_bytes());
        }
    }

    h.update_len_prefixed(b"args");
    for arg in &cfg.args {
        h.update_len_prefixed(arg.as_bytes());
        // If an argument looks like an existing file path (e.g. Nix symlink to mcp-server.js),
        // bind its canonical target and, outside the immutable store, its content hash.
        if arg.contains('/') || arg.ends_with(".js") || arg.ends_with(".mjs") || arg.ends_with(".ts") {
            let p = expand_tilde(arg);
            if p.exists() {
                hash_file_identity(&mut h, &p);
            }
        }
    }

    h.update_len_prefixed(b"cwd");
    if let Ok(cwd) = env::current_dir() {
        let real_cwd = fs::canonicalize(&cwd).unwrap_or(cwd);
        h.update_len_prefixed(real_cwd.to_string_lossy().as_bytes());
    }

    h.update_len_prefixed(b"home");
    if let Ok(home) = env::var("HOME") {
        h.update_len_prefixed(home.as_bytes());
    }

    h.update_len_prefixed(b"env");
    let mut env_keys: Vec<String> = cfg.cache_envs.clone();
    if !cfg.cache_env_prefixes.is_empty() {
        for (k, _) in env::vars() {
            if cfg.cache_env_prefixes.iter().any(|p| k.starts_with(p)) {
                env_keys.push(k);
            }
        }
    }
    env_keys.sort();
    env_keys.dedup();
    for k in &env_keys {
        h.update_len_prefixed(k.as_bytes());
        match env::var(k) {
            Ok(v) => {
                h.update(&[1]);
                h.update_len_prefixed(v.as_bytes());
            }
            Err(_) => h.update(&[0]),
        }
    }

    h.update_len_prefixed(b"files");
    for f in &cfg.cache_files {
        let p = expand_tilde(f);
        hash_file_identity(&mut h, &p);
    }
    // Also hash explicit config override files referenced via env (e.g. HINDSIGHT_CONFIG).
    if let Ok(hc) = env::var("HINDSIGHT_CONFIG") {
        if !hc.is_empty() {
            hash_file_identity(&mut h, &expand_tilde(&hc));
        }
    }

    h.update_len_prefixed(b"init_params");
    h.update_len_prefixed(init_params_raw.as_bytes());

    h.finish_hex()
}

struct CachedSchema {
    init_result_raw: String,
    tools_result_raw: String,
}

fn cache_bucket_dir(cache_dir: &Path) -> PathBuf {
    cache_dir.join(format!("v{CACHE_SCHEMA_VERSION}"))
}

fn cache_path(cache_dir: &Path, key: &str) -> PathBuf {
    cache_bucket_dir(cache_dir).join(format!("mcp-lazy-{key}.json"))
}

fn is_owned_cache_filename(name: &str) -> bool {
    let Some(rest) = name.strip_prefix("mcp-lazy-") else {
        return false;
    };
    let Some(hex) = rest.strip_suffix(".json") else {
        return false;
    };
    hex.len() == 64 && hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn load_cache(cache_dir: &Path, key: &str) -> Option<CachedSchema> {
    let text = fs::read_to_string(cache_path(cache_dir, key)).ok()?;
    let obj = parse_top_object(&text)?;
    let init_result_raw = obj.get_raw("initializeResult")?.to_string();
    let tools_result_raw = obj.get_raw("toolsListResult")?.to_string();
    Some(CachedSchema {
        init_result_raw,
        tools_result_raw,
    })
}

fn save_cache(cache_dir: &Path, key: &str, init_result_raw: &str, tools_result_raw: &str) {
    let bucket = cache_bucket_dir(cache_dir);
    let created_bucket = !bucket.exists();
    if fs::create_dir_all(&bucket).is_err() {
        return;
    }
    if created_bucket {
        let _ = fs::set_permissions(&bucket, fs::Permissions::from_mode(0o700));
    }
    let body = format!(
        "{{\"v\":{CACHE_SCHEMA_VERSION},\"initializeResult\":{init_result_raw},\"toolsListResult\":{tools_result_raw}}}\n"
    );
    let tmp = bucket.join(format!(".tmp-{key}-{}", process::id()));
    let dest = cache_path(cache_dir, key);
    if let Ok(mut f) = OpenOptions::new().write(true).create(true).truncate(true).open(&tmp) {
        let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600));
        if f.write_all(body.as_bytes()).is_ok() && f.flush().is_ok() {
            drop(f);
            if fs::rename(&tmp, &dest).is_ok() {
                prune_cache(&bucket);
                return;
            }
        }
    }
    let _ = fs::remove_file(&tmp);
}

fn prune_cache(bucket_dir: &Path) {
    let Ok(entries) = fs::read_dir(bucket_dir) else {
        return;
    };
    let now = SystemTime::now();
    let mut live = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        if !is_owned_cache_filename(name_str) || !entry.file_type().is_ok_and(|kind| kind.is_file()) {
            continue;
        }
        let Ok(mtime) = entry.metadata().and_then(|meta| meta.modified()) else {
            continue;
        };
        if now.duration_since(mtime).is_ok_and(|age| age > CACHE_TTL) {
            let _ = fs::remove_file(path);
        } else {
            live.push((mtime, path));
        }
    }
    live.sort_unstable_by(|a, b| b.cmp(a));
    for (_, path) in live.into_iter().skip(CACHE_MAX_ENTRIES) {
        let _ = fs::remove_file(path);
    }
}

// ============================================================================
// Framing helpers (NDJSON & Content-Length)
// ============================================================================

fn starts_with_content_length(buf: &[u8]) -> bool {
    let n = buf.len().min(32);
    let Ok(s) = std::str::from_utf8(&buf[..n]) else {
        return false;
    };
    s.to_ascii_lowercase().starts_with("content-length:")
}

fn find_header_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n")
}

fn parse_content_length(head: &str) -> Option<usize> {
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

fn drain_one_message(buf: &mut Vec<u8>, framing: &mut Framing) -> Result<Option<String>, String> {
    if buf.is_empty() {
        return Ok(None);
    }
    if starts_with_content_length(buf) {
        *framing = Framing::ContentLength;
        let Some(sep) = find_header_end(buf) else {
            if buf.len() > MAX_HEADER_BYTES {
                return Err("MCP header exceeds limit".into());
            }
            return Ok(None);
        };
        let header = String::from_utf8_lossy(&buf[..sep]).into_owned();
        let Some(body_len) = parse_content_length(&header) else {
            buf.drain(..sep + 4);
            return Ok(None);
        };
        if body_len > MAX_FRAME_BYTES {
            return Err(format!("MCP Content-Length {body_len} exceeds limit"));
        }
        let body_start = sep + 4;
        if buf.len() < body_start + body_len {
            return Ok(None);
        }
        let body = String::from_utf8_lossy(&buf[body_start..body_start + body_len]).into_owned();
        buf.drain(..body_start + body_len);
        return Ok(Some(body));
    }

    let Some(nl) = buf.iter().position(|&b| b == b'\n') else {
        if buf.len() > MAX_FRAME_BYTES {
            return Err("MCP line exceeds limit".into());
        }
        return Ok(None);
    };
    if nl > MAX_FRAME_BYTES {
        return Err("MCP line exceeds limit".into());
    }
    let line = String::from_utf8_lossy(&buf[..nl]).trim().to_string();
    buf.drain(..=nl);
    if line.is_empty() {
        Ok(None)
    } else {
        Ok(Some(line))
    }
}

fn write_framed_stdout(out: &Mutex<io::Stdout>, framing: Framing, payload: &str) {
    let Ok(mut guard) = out.lock() else {
        return;
    };
    let ok = match framing {
        Framing::ContentLength => {
            write!(guard, "Content-Length: {}\r\n\r\n{payload}", payload.len()).is_ok()
        }
        Framing::Ndjson => writeln!(guard, "{payload}").is_ok(),
    };
    if ok {
        let _ = guard.flush();
    }
}

fn compact_json_single_line(payload: &str) -> String {
    if !payload.contains('\n') && !payload.contains('\r') {
        return payload.to_string();
    }
    let mut out = String::with_capacity(payload.len());
    let mut in_str = false;
    let mut esc = false;
    for ch in payload.chars() {
        if in_str {
            out.push(ch);
            if esc {
                esc = false;
            } else if ch == '\\' {
                esc = true;
            } else if ch == '"' {
                in_str = false;
            }
        } else {
            match ch {
                '"' => {
                    in_str = true;
                    out.push(ch);
                }
                '\n' | '\r' => {}
                _ => out.push(ch),
            }
        }
    }
    out
}

fn write_ndjson_child(stdin: &Mutex<Option<ChildStdin>>, payload: &str) -> io::Result<()> {
    let compact = compact_json_single_line(payload);
    let mut guard = stdin
        .lock()
        .map_err(|_| io::Error::other("child stdin lock poisoned"))?;
    let Some(sin) = guard.as_mut() else {
        return Err(io::Error::new(io::ErrorKind::BrokenPipe, "child stdin closed"));
    };
    sin.write_all(compact.as_bytes())?;
    sin.write_all(b"\n")?;
    sin.flush()
}

// ============================================================================
// Child Process Manager (lazy spawn, replay handshake, idle reap, clean kill)
// ============================================================================

type SharedChildStdin = Arc<Mutex<Option<ChildStdin>>>;

struct RunningChild {
    generation: u64,
    child: Child,
    stdin: SharedChildStdin,
}

struct SharedState {
    running: Option<RunningChild>,
    generation: u64,
    in_flight: HashSet<String>,
    server_in_flight: HashSet<String>,
    pending_methods: HashMap<String, String>,
    flushing_replies: usize,
    last_activity: Instant,
    client_framing: Framing,
    // Handshake state captured from client for replay on lazy spawn.
    init_params_raw: Option<String>,
    client_initialized: bool,
    // Internal handshake rendezvous (when lazily replaying initialize).
    replay_init_id: Option<String>,
    replay_init_done: bool,
    replay_init_error: Option<String>,
    // Cache capture state (populated on cold cache miss).
    cache_key: Option<String>,
    captured_init_result: Option<String>,
    captured_tools_result: Option<String>,
}

struct Proxy {
    cfg: Config,
    state: Mutex<SharedState>,
    cvar: Condvar,
    stdout: Mutex<io::Stdout>,
    stopping: AtomicBool,
}

fn terminate_child(mut running: RunningChild) {
    // 1. Close child stdin first so well-behaved stdio servers flush & exit cleanly.
    if let Ok(mut guard) = running.stdin.lock() {
        drop(guard.take());
    }
    let deadline = Instant::now() + GRACEFUL_WAIT;
    while Instant::now() < deadline {
        match running.child.try_wait() {
            Ok(Some(_)) => return,
            Ok(None) => thread::sleep(Duration::from_millis(25)),
            Err(_) => break,
        }
    }
    let pid = running.child.id() as i32;
    // 2. SIGTERM entire child process group (reaps grandchildren spawned by node/e2e).
    #[cfg(unix)]
    unsafe {
        extern "C" {
            fn kill(pid: i32, sig: i32) -> i32;
        }
        if pid > 0 {
            kill(-pid, 15);
            kill(pid, 15);
        }
    }
    let deadline2 = Instant::now() + GRACEFUL_WAIT;
    while Instant::now() < deadline2 {
        match running.child.try_wait() {
            Ok(Some(_)) => return,
            Ok(None) => thread::sleep(Duration::from_millis(25)),
            Err(_) => break,
        }
    }
    // 3. SIGKILL entire process group + wait to prevent zombies/orphans.
    #[cfg(unix)]
    unsafe {
        extern "C" {
            fn kill(pid: i32, sig: i32) -> i32;
        }
        if pid > 0 {
            kill(-pid, 9);
        }
    }
    let _ = running.child.kill();
    let _ = running.child.wait();
}

impl Proxy {
    fn new(cfg: Config) -> Arc<Self> {
        Arc::new(Self {
            cfg,
            state: Mutex::new(SharedState {
                running: None,
                generation: 0,
                in_flight: HashSet::new(),
                server_in_flight: HashSet::new(),
                pending_methods: HashMap::new(),
                flushing_replies: 0,
                last_activity: Instant::now(),
                client_framing: Framing::Ndjson,
                init_params_raw: None,
                client_initialized: false,
                replay_init_id: None,
                replay_init_done: false,
                replay_init_error: None,
                cache_key: None,
                captured_init_result: None,
                captured_tools_result: None,
            }),
            cvar: Condvar::new(),
            stdout: Mutex::new(io::stdout()),
            stopping: AtomicBool::new(false),
        })
    }

    fn spawn_child_locked(
        self: &Arc<Self>,
        st: &mut SharedState,
    ) -> Result<(u64, SharedChildStdin), String> {
        let mut cmd = Command::new(&self.cfg.cmd);
        cmd.args(&self.cfg.args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit());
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
            .map_err(|e| format!("failed to spawn {}: {e}", self.cfg.cmd))?;
        let stdin = Arc::new(Mutex::new(child.stdin.take()));
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| "child stdout missing".to_string())?;
        st.generation += 1;
        let gen = st.generation;
        st.running = Some(RunningChild {
            generation: gen,
            child,
            stdin: Arc::clone(&stdin),
        });
        st.last_activity = Instant::now();
        self.cvar.notify_all();

        let proxy = Arc::clone(self);
        thread::spawn(move || proxy.child_reader_loop(gen, stdout));
        Ok((gen, stdin))
    }

    fn ensure_child_ready(self: &Arc<Self>, replay_handshake: bool) -> Result<(), String> {
        let mut st = self.state.lock().unwrap();
        if st.running.is_some() {
            st.last_activity = Instant::now();
            return Ok(());
        }
        let (gen, stdin) = self.spawn_child_locked(&mut st)?;
        if !replay_handshake {
            return Ok(());
        }
        let init_params = st
            .init_params_raw
            .clone()
            .unwrap_or_else(|| "{}".to_string());
        let replay_id = format!("\"__mcp_lazy_init_{gen}\"");
        st.replay_init_id = Some(replay_id.clone());
        st.replay_init_done = false;
        st.replay_init_error = None;
        let init_req = format!(
            "{{\"jsonrpc\":\"2.0\",\"id\":{replay_id},\"method\":\"initialize\",\"params\":{init_params}}}"
        );
        // Release state lock before blocking pipe write to avoid bidirectional pipe deadlock.
        drop(st);
        if let Err(e) = write_ndjson_child(&stdin, &init_req) {
            let to_kill = {
                let mut st = self.state.lock().unwrap();
                st.replay_init_id = None;
                if st.running.as_ref().map(|r| r.generation) == Some(gen) {
                    st.running.take()
                } else {
                    None
                }
            };
            if let Some(r) = to_kill {
                terminate_child(r);
            }
            return Err(format!("write replay initialize failed: {e}"));
        }

        let mut st = self.state.lock().unwrap();
        let deadline = Instant::now() + HANDSHAKE_TIMEOUT;
        while !st.replay_init_done {
            if st.running.as_ref().map(|r| r.generation) != Some(gen) {
                st.replay_init_id = None;
                return Err("child exited during lazy initialize handshake".into());
            }
            let rem = deadline.saturating_duration_since(Instant::now());
            if rem.is_zero() {
                st.replay_init_id = None;
                if let Some(r) = st.running.take() {
                    drop(st);
                    terminate_child(r);
                }
                return Err("lazy initialize handshake timed out".into());
            }
            let (guard, _) = self.cvar.wait_timeout(st, rem).unwrap();
            st = guard;
        }
        if let Some(err_msg) = st.replay_init_error.take() {
            if st.running.as_ref().map(|r| r.generation) == Some(gen) {
                if let Some(r) = st.running.take() {
                    drop(st);
                    terminate_child(r);
                }
            }
            return Err(format!("lazy initialize handshake failed: {err_msg}"));
        }
        let send_initialized = st.client_initialized;
        st.last_activity = Instant::now();
        drop(st);
        if send_initialized {
            let _ = write_ndjson_child(
                &stdin,
                r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
            );
        }
        Ok(())
    }

    fn child_reader_loop(self: Arc<Self>, gen: u64, mut child_stdout: process::ChildStdout) {
        let mut buf = Vec::new();
        let mut chunk = [0u8; 8192];
        let mut child_framing = Framing::Ndjson;

        loop {
            match child_stdout.read(&mut chunk) {
                Ok(0) => break,
                Ok(n) => {
                    buf.extend_from_slice(&chunk[..n]);
                    loop {
                        match drain_one_message(&mut buf, &mut child_framing) {
                            Ok(Some(msg)) => self.handle_child_message(gen, &msg),
                            Ok(None) => break,
                            Err(_) => {
                                buf.clear();
                                break;
                            }
                        }
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            }
        }

        // Child stdout closed (exited, closed stdout early, or reaped).
        // Deterministically terminate & wait child outside state lock so no zombie/orphan remains.
        let mut fail_ids = Vec::new();
        let mut to_reap = None;
        let framing;
        {
            let mut st = self.state.lock().unwrap();
            framing = st.client_framing;
            if st.running.as_ref().map(|r| r.generation) == Some(gen) {
                to_reap = st.running.take();
                for id in st.in_flight.drain() {
                    fail_ids.push(id);
                }
                st.server_in_flight.clear();
                st.pending_methods.clear();
                st.replay_init_id = None;
                self.cvar.notify_all();
            }
        }
        if let Some(r) = to_reap {
            terminate_child(r);
        }
        if !self.stopping.load(Ordering::Acquire) {
            for id_raw in fail_ids {
                let err = format!(
                    "{{\"jsonrpc\":\"2.0\",\"id\":{id_raw},\"error\":{{\"code\":-32603,\"message\":\"MCP backend process exited unexpectedly\"}}}}"
                );
                write_framed_stdout(&self.stdout, framing, &err);
            }
        }
    }

    fn record_child_object(&self, st: &mut SharedState, raw_obj: &str) -> bool {
        let Some(parsed) = parse_top_object(raw_obj) else {
            return false;
        };
        let id_raw = parsed.get_raw("id");
        let method = parsed.get_str("method");
        let result_raw = parsed.get_raw("result");
        let error_raw = parsed.get_raw("error");
        let has_error = error_raw.is_some();

        if (method, id_raw) == (Some("notifications/tools/list_changed"), None) {
            st.captured_tools_result = None;
            if let Some(key) = &st.cache_key {
                let _ = fs::remove_file(cache_path(&self.cfg.cache_dir, key));
            }
        } else if let (Some(_), Some(id)) = (method, id_raw) {
            // Track server-initiated requests (e.g. roots/list) so idle reaper does not kill
            // the backend while waiting for the client's reply.
            st.server_in_flight.insert(id.to_string());
        } else if let (None, Some(id)) = (method, id_raw) {
            // Intercept internal lazy-replay initialize response.
            if st.replay_init_id.as_deref() == Some(id) {
                st.replay_init_id = None;
                st.replay_init_done = true;
                if let Some(err_r) = error_raw {
                    st.replay_init_error = Some(err_r.to_string());
                } else if let Some(res_r) = result_raw {
                    if !self.cfg.no_cache {
                        st.captured_init_result = Some(res_r.to_string());
                    }
                }
                self.cvar.notify_all();
                return true;
            }
            st.in_flight.remove(id);
            if st.in_flight.is_empty() {
                self.cvar.notify_all();
            }
            let pending = st.pending_methods.remove(id);
            let is_paginated_tools = pending.as_deref() == Some("tools/list")
                && result_raw
                    .and_then(parse_top_object)
                    .and_then(|o| o.get_raw("nextCursor"))
                    .is_some();
            let captured = match pending.as_deref() {
                Some("initialize") => Some(&mut st.captured_init_result),
                Some("tools/list") if !is_paginated_tools => Some(&mut st.captured_tools_result),
                _ => None,
            };
            if let (Some(captured), Some(result), false) =
                (captured, result_raw, self.cfg.no_cache || has_error)
            {
                *captured = Some(result.to_string());
                if let (Some(k), Some(ir), Some(tr)) = (
                    st.cache_key.as_ref(),
                    st.captured_init_result.as_ref(),
                    st.captured_tools_result.as_ref(),
                ) {
                    save_cache(&self.cfg.cache_dir, k, ir, tr);
                }
            }
        }
        false
    }

    fn handle_child_message(&self, gen: u64, raw_msg: &str) {
        let framing;
        {
            let mut st = self.state.lock().unwrap();
            if st.running.as_ref().map(|r| r.generation) != Some(gen) {
                return;
            }
            st.last_activity = Instant::now();
            framing = st.client_framing;

            if let Some(items) = parse_top_array(raw_msg) {
                for item in items {
                    let _ = self.record_child_object(&mut st, item);
                }
            } else if self.record_child_object(&mut st, raw_msg) {
                return;
            }
            st.flushing_replies += 1;
        }
        write_framed_stdout(&self.stdout, framing, raw_msg);
        let mut st = self.state.lock().unwrap();
        st.flushing_replies = st.flushing_replies.saturating_sub(1);
        if st.flushing_replies == 0 && st.in_flight.is_empty() {
            self.cvar.notify_all();
        }
    }

    fn handle_client_batch(self: &Arc<Self>, raw_msg: &str, items: Vec<&str>, framing: Framing) {
        if items.is_empty() {
            let err = r#"{"jsonrpc":"2.0","id":null,"error":{"code":-32600,"message":"Invalid Request"}}"#;
            write_framed_stdout(&self.stdout, framing, err);
            return;
        }
        let mut has_init = false;
        let mut tracked: Vec<(String, String)> = Vec::new();
        for item in &items {
            if let Some(obj) = parse_top_object(item) {
                let method = obj.get_str("method");
                let id_raw = obj.get_raw("id");
                if method == Some("initialize") {
                    has_init = true;
                    let params_raw = obj.get_raw("params").unwrap_or("{}").to_string();
                    let key = (!self.cfg.no_cache).then(|| compute_cache_key(&self.cfg, &params_raw));
                    let mut st = self.state.lock().unwrap();
                    st.init_params_raw = Some(params_raw);
                    st.cache_key = key;
                } else if method == Some("notifications/initialized") && id_raw.is_none() {
                    self.state.lock().unwrap().client_initialized = true;
                }
                if let (Some(m), Some(id)) = (method, id_raw) {
                    tracked.push((id.to_string(), m.to_string()));
                }
            }
        }
        if let Err(e) = self.ensure_child_ready(!has_init) {
            if !tracked.is_empty() {
                let errs: Vec<String> = tracked
                    .iter()
                    .map(|(id, _)| {
                        format!(
                            "{{\"jsonrpc\":\"2.0\",\"id\":{id},\"error\":{{\"code\":-32603,\"message\":{}}}}}",
                            json_escape(&e)
                        )
                    })
                    .collect();
                write_framed_stdout(&self.stdout, framing, &format!("[{}]", errs.join(",")));
            }
            return;
        }
        let stdin_arc = {
            let mut st = self.state.lock().unwrap();
            for (id, m) in &tracked {
                st.in_flight.insert(id.clone());
                st.pending_methods.insert(id.clone(), m.clone());
            }
            st.last_activity = Instant::now();
            st.running.as_ref().map(|r| Arc::clone(&r.stdin))
        };
        let write_res = match stdin_arc {
            Some(sin) => write_ndjson_child(&sin, raw_msg).map_err(|e| e.to_string()),
            None => Err("child stdin closed".into()),
        };
        if let Err(e) = write_res {
            let mut st = self.state.lock().unwrap();
            for (id, _) in &tracked {
                st.in_flight.remove(id);
                st.pending_methods.remove(id);
            }
            if st.in_flight.is_empty() {
                self.cvar.notify_all();
            }
            drop(st);
            if !tracked.is_empty() {
                let errs: Vec<String> = tracked
                    .iter()
                    .map(|(id, _)| {
                        format!(
                            "{{\"jsonrpc\":\"2.0\",\"id\":{id},\"error\":{{\"code\":-32603,\"message\":{}}}}}",
                            json_escape(&format!("forward batch to MCP backend failed: {e}"))
                        )
                    })
                    .collect();
                write_framed_stdout(&self.stdout, framing, &format!("[{}]", errs.join(",")));
            }
        }
    }

    fn handle_client_message(self: &Arc<Self>, raw_msg: &str, framing: Framing) {
        {
            let mut st = self.state.lock().unwrap();
            st.client_framing = framing;
        }
        if let Some(items) = parse_top_array(raw_msg) {
            self.handle_client_batch(raw_msg, items, framing);
            return;
        }
        let Some(obj) = parse_top_object(raw_msg) else {
            return;
        };
        let id_raw = obj.get_raw("id");
        let method = obj.get_str("method");

        match (method, id_raw) {
            (Some("initialize"), Some(id_raw)) => {
                let params_raw = obj.get_raw("params").unwrap_or("{}").to_string();
                let key = (!self.cfg.no_cache).then(|| compute_cache_key(&self.cfg, &params_raw));
                let cached = key
                    .as_ref()
                    .and_then(|k| load_cache(&self.cfg.cache_dir, k));
                {
                    let mut st = self.state.lock().unwrap();
                    st.init_params_raw = Some(params_raw);
                    st.cache_key = key;
                }
                if let Some(hit) = cached {
                    let resp = format!(
                        "{{\"jsonrpc\":\"2.0\",\"id\":{id_raw},\"result\":{}}}",
                        hit.init_result_raw
                    );
                    write_framed_stdout(&self.stdout, framing, &resp);
                    return;
                }
                // Cache miss: spawn real backend and forward initialize directly.
                if let Err(e) = self.ensure_child_ready(false) {
                    let err = format!(
                        "{{\"jsonrpc\":\"2.0\",\"id\":{id_raw},\"error\":{{\"code\":-32603,\"message\":{}}}}}",
                        json_escape(&e)
                    );
                    write_framed_stdout(&self.stdout, framing, &err);
                    return;
                }
                self.forward_to_child(raw_msg, Some(id_raw), Some("initialize"), framing);
            }
            (Some("notifications/initialized"), None) => {
                let is_running = {
                    let mut st = self.state.lock().unwrap();
                    st.client_initialized = true;
                    st.running.is_some()
                };
                if is_running {
                    self.forward_to_child(raw_msg, None, None, framing);
                }
            }
            (Some("ping"), Some(id_raw)) => {
                let is_running = self.state.lock().unwrap().running.is_some();
                if !is_running {
                    let resp = format!("{{\"jsonrpc\":\"2.0\",\"id\":{id_raw},\"result\":{{}}}}");
                    write_framed_stdout(&self.stdout, framing, &resp);
                    return;
                }
                self.forward_to_child(raw_msg, Some(id_raw), Some("ping"), framing);
            }
            (Some("tools/list"), Some(id_raw)) => {
                let has_cursor = obj
                    .get_raw("params")
                    .and_then(parse_top_object)
                    .and_then(|p| p.get_raw("cursor"))
                    .is_some();
                // Recompute cache key dynamically so mid-session Nix generation / config updates
                // never serve a stale cached schema. Bypass cache for paginated cursor requests.
                let cached_hit = if has_cursor {
                    None
                } else {
                    let mut st = self.state.lock().unwrap();
                    if !self.cfg.no_cache && st.running.is_none() {
                        let init_params = st.init_params_raw.as_deref().unwrap_or("{}");
                        let fresh_key = compute_cache_key(&self.cfg, init_params);
                        if st.cache_key.as_deref() != Some(fresh_key.as_str()) {
                            st.cache_key = Some(fresh_key.clone());
                            st.captured_init_result = None;
                            st.captured_tools_result = None;
                        }
                        load_cache(&self.cfg.cache_dir, &fresh_key)
                    } else {
                        None
                    }
                };
                if let Some(hit) = cached_hit {
                    let resp = format!(
                        "{{\"jsonrpc\":\"2.0\",\"id\":{id_raw},\"result\":{}}}",
                        hit.tools_result_raw
                    );
                    write_framed_stdout(&self.stdout, framing, &resp);
                    return;
                }
                if let Err(e) = self.ensure_child_ready(true) {
                    let err = format!(
                        "{{\"jsonrpc\":\"2.0\",\"id\":{id_raw},\"error\":{{\"code\":-32603,\"message\":{}}}}}",
                        json_escape(&e)
                    );
                    write_framed_stdout(&self.stdout, framing, &err);
                    return;
                }
                let track_method = if has_cursor {
                    Some("tools/list:cursor")
                } else {
                    Some("tools/list")
                };
                self.forward_to_child(raw_msg, Some(id_raw), track_method, framing);
            }
            (Some(other_method), id_opt) => {
                // MCP `notifications/cancelled` allows backend servers to omit a response for
                // the cancelled requestId. Drop it from `in_flight` immediately so neither the
                // idle reaper nor EOF shutdown drain stalls forever waiting for a reply.
                if id_opt.is_none() && other_method == "notifications/cancelled" {
                    let cancel_id = obj
                        .get_raw("params")
                        .and_then(parse_top_object)
                        .and_then(|p| p.get_raw("requestId"))
                        .map(str::to_string);
                    let is_running = {
                        let mut st = self.state.lock().unwrap();
                        if let Some(cid) = cancel_id.as_deref() {
                            st.in_flight.remove(cid);
                            st.pending_methods.remove(cid);
                            if st.in_flight.is_empty() {
                                self.cvar.notify_all();
                            }
                        }
                        st.running.is_some()
                    };
                    if !is_running {
                        return;
                    }
                    self.forward_to_child(raw_msg, None, Some(other_method), framing);
                    return;
                }
                // Any real call (tools/call, resources/*, prompts/*) or notification:
                // Notifications when child is asleep (e.g. roots/list_changed) are ignored unless child is running.
                if id_opt.is_none() && other_method.starts_with("notifications/") {
                    let is_running = self.state.lock().unwrap().running.is_some();
                    if !is_running {
                        return;
                    }
                }
                if let Err(e) = self.ensure_child_ready(true) {
                    if let Some(id_raw) = id_opt {
                        let err = format!(
                            "{{\"jsonrpc\":\"2.0\",\"id\":{id_raw},\"error\":{{\"code\":-32603,\"message\":{}}}}}",
                            json_escape(&e)
                        );
                        write_framed_stdout(&self.stdout, framing, &err);
                    }
                    return;
                }
                self.forward_to_child(raw_msg, id_opt, Some(other_method), framing);
            }
            (None, Some(id_raw)) => {
                // Client response to a server-initiated request (e.g. roots/list).
                let is_running = {
                    let mut st = self.state.lock().unwrap();
                    st.server_in_flight.remove(id_raw);
                    if st.server_in_flight.is_empty() {
                        self.cvar.notify_all();
                    }
                    st.running.is_some()
                };
                if is_running {
                    self.forward_to_child(raw_msg, None, None, framing);
                }
            }
            (None, None) => {}
        }
    }

    fn forward_to_child(
        &self,
        raw_msg: &str,
        track_id: Option<&str>,
        track_method: Option<&str>,
        framing: Framing,
    ) {
        let stdin_arc = {
            let mut st = self.state.lock().unwrap();
            if let Some(id) = track_id {
                st.in_flight.insert(id.to_string());
                if let Some(m) = track_method {
                    st.pending_methods.insert(id.to_string(), m.to_string());
                }
            }
            st.last_activity = Instant::now();
            st.running.as_ref().map(|r| Arc::clone(&r.stdin))
        };
        let write_res = match stdin_arc {
            Some(sin) => write_ndjson_child(&sin, raw_msg).map_err(|e| e.to_string()),
            None => Err("child stdin closed".into()),
        };

        if let Err(e) = write_res {
            if let Some(id) = track_id {
                let mut st = self.state.lock().unwrap();
                st.in_flight.remove(id);
                st.pending_methods.remove(id);
                if st.in_flight.is_empty() {
                    self.cvar.notify_all();
                }
            }
            if let Some(id) = track_id {
                let err = format!(
                    "{{\"jsonrpc\":\"2.0\",\"id\":{id},\"error\":{{\"code\":-32603,\"message\":{}}}}}",
                    json_escape(&format!("forward to MCP backend failed: {e}"))
                );
                write_framed_stdout(&self.stdout, framing, &err);
            }
        }
    }

    fn idle_reaper_loop(self: Arc<Self>) {
        if self.cfg.idle_secs == 0 {
            return;
        }
        let timeout = Duration::from_secs(self.cfg.idle_secs);
        let mut st = self.state.lock().unwrap();
        while !self.stopping.load(Ordering::Acquire) {
            let can_reap = st.running.is_some()
                && st.in_flight.is_empty()
                && st.server_in_flight.is_empty()
                && st.replay_init_id.is_none();
            if !can_reap {
                // Zero-poll indefinite sleep until a child spawns, in-flight RPCs drain, or shutdown.
                st = self.cvar.wait(st).unwrap();
                continue;
            }
            let elapsed = st.last_activity.elapsed();
            if elapsed >= timeout {
                if let Some(r) = st.running.take() {
                    drop(st);
                    terminate_child(r);
                    st = self.state.lock().unwrap();
                }
                continue;
            }
            let rem = timeout - elapsed;
            let (guard, _) = self.cvar.wait_timeout(st, rem).unwrap();
            st = guard;
        }
    }

    fn shutdown(&self) {
        // Drain any in-flight responses (e.g. cold-start pipelined initialize + tools/list
        // followed immediately by stdin EOF) before tearing down the child.
        let drain_deadline = Instant::now() + Duration::from_secs(5);
        let to_kill = {
            let mut st = self.state.lock().unwrap();
            while (st.running.is_some()
                && (!st.in_flight.is_empty() || st.replay_init_id.is_some()))
                || st.flushing_replies > 0
            {
                let now = Instant::now();
                if now >= drain_deadline {
                    break;
                }
                let (guard, _) = self.cvar.wait_timeout(st, drain_deadline - now).unwrap();
                st = guard;
            }
            self.stopping.store(true, Ordering::Release);
            self.cvar.notify_all();
            st.running.take()
        };
        if let Some(r) = to_kill {
            terminate_child(r);
        }
    }
}

fn main() {
    let cfg = match parse_cli() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("mcp-lazy: {e}");
            process::exit(2);
        }
    };

    let proxy = Proxy::new(cfg);
    let reaper = Arc::clone(&proxy);
    let reaper_handle = thread::spawn(move || reaper.idle_reaper_loop());

    let stdin = io::stdin();
    let mut reader = stdin.lock();
    let mut buf = Vec::new();
    let mut chunk = [0u8; 8192];
    let mut framing = Framing::Ndjson;

    loop {
        match reader.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                if buf.len() + n > MAX_FRAME_BYTES + MAX_HEADER_BYTES {
                    let err = r#"{"jsonrpc":"2.0","id":null,"error":{"code":-32600,"message":"MCP input buffer exceeds limit"}}"#;
                    write_framed_stdout(&proxy.stdout, framing, err);
                    break;
                }
                buf.extend_from_slice(&chunk[..n]);
                loop {
                    match drain_one_message(&mut buf, &mut framing) {
                        Ok(Some(msg)) => proxy.handle_client_message(&msg, framing),
                        Ok(None) => break,
                        Err(reason) => {
                            let err = format!(
                                "{{\"jsonrpc\":\"2.0\",\"id\":null,\"error\":{{\"code\":-32600,\"message\":{}}}}}",
                                json_escape(&reason)
                            );
                            write_framed_stdout(&proxy.stdout, framing, &err);
                            proxy.shutdown();
                            let _ = reaper_handle.join();
                            return;
                        }
                    }
                }
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }

    proxy.shutdown();
    let _ = reaper_handle.join();
}
