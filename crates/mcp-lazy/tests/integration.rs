use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::thread;
use std::time::{Duration, SystemTime};

fn bin_path() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_mcp-lazy"))
}

fn make_temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("mcp-lazy-test-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn write_mock_server(dir: &Path) -> PathBuf {
    let script = dir.join("mock-mcp.mjs");
    fs::write(
        &script,
        r#"#!/usr/bin/env node
import { appendFileSync, writeFileSync } from 'node:fs';
import { createInterface } from 'node:readline';

const logFile = process.env.MOCK_LOG;
const pidFile = process.env.MOCK_PID;
if (logFile) appendFileSync(logFile, JSON.stringify({ event: 'spawn', pid: process.pid, cwd: process.cwd(), mode: process.env.MOCK_MODE || 'default' }) + '\n');
if (pidFile) writeFileSync(pidFile, String(process.pid));

let lastInitClient = null;
const rl = createInterface({ input: process.stdin, crlfDelay: Infinity });
rl.on('line', line => {
  if (!line.trim()) return;
  const msg = JSON.parse(line);
  if (msg.method === 'initialize') {
    lastInitClient = msg.params?.clientInfo?.name ?? null;
    process.stdout.write(JSON.stringify({
      jsonrpc: '2.0',
      id: msg.id,
      result: {
        protocolVersion: msg.params?.protocolVersion ?? '2025-03-26',
        capabilities: { tools: { listChanged: process.env.MOCK_CHANGE_TOOLS === '1' } },
        serverInfo: { name: 'mock-mcp', version: '1.0.0' },
      },
    }) + '\n');
    return;
  }
  if (msg.method === 'notifications/initialized') {
    if (logFile) appendFileSync(logFile, JSON.stringify({ event: 'initialized', pid: process.pid }) + '\n');
    return;
  }
  if (msg.method === 'tools/list') {
    const mode = process.env.MOCK_MODE || 'default';
    const tools = mode === 'disabled'
      ? []
      : [{ name: `tool_${mode}`, description: `cwd=${process.cwd()}`, inputSchema: { type: 'object' } }];
    process.stdout.write(JSON.stringify({ jsonrpc: '2.0', id: msg.id, result: { tools } }) + '\n');
    return;
  }
  if (msg.method === 'tools/call') {
    if (process.env.MOCK_CHANGE_TOOLS === '1') {
      process.stdout.write(JSON.stringify({ jsonrpc: '2.0', method: 'notifications/tools/list_changed' }) + '\n');
    }
    process.stdout.write(JSON.stringify({
      jsonrpc: '2.0',
      id: msg.id,
      result: {
        content: [{ type: 'text', text: JSON.stringify({ pid: process.pid, cwd: process.cwd(), client: lastInitClient, arg: msg.params?.arguments }) }],
        isError: false,
      },
    }) + '\n');
  }
});
"#,
    )
    .unwrap();
    script
}

struct Session {
    child: Child,
    stdin: Option<ChildStdin>,
    reader: BufReader<ChildStdout>,
}

impl Session {
    fn spawn(
        cache_dir: &Path,
        cwd: &Path,
        extra_args: &[&str],
        envs: &[(&str, &str)],
        script: &Path,
    ) -> Self {
        let mut cmd = Command::new(bin_path());
        cmd.current_dir(cwd)
            .arg("--cache-dir")
            .arg(cache_dir)
            .args(extra_args)
            .arg("--")
            .arg("node")
            .arg(script)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit());
        for (k, v) in envs {
            cmd.env(k, v);
        }
        let mut child = cmd.spawn().unwrap();
        let stdin = child.stdin.take();
        let stdout = child.stdout.take().unwrap();
        Self {
            child,
            stdin,
            reader: BufReader::new(stdout),
        }
    }

    fn send(&mut self, line: &str) {
        let sin = self.stdin.as_mut().unwrap();
        writeln!(sin, "{line}").unwrap();
        sin.flush().unwrap();
    }

    fn recv(&mut self) -> String {
        let mut line = String::new();
        let n = self.reader.read_line(&mut line).unwrap();
        assert!(n > 0, "unexpected EOF from mcp-lazy");
        line.trim().to_string()
    }

    fn close(mut self) {
        drop(self.stdin.take());
        let st = self.child.wait().unwrap();
        assert!(st.success(), "mcp-lazy exited with {st}");
    }
}

fn count_spawns(log_file: &Path) -> usize {
    let Ok(text) = fs::read_to_string(log_file) else {
        return 0;
    };
    text.lines()
        .filter(|l| l.contains("\"event\":\"spawn\""))
        .count()
}

fn initialize_and_list(session: &mut Session) -> String {
    session.send(r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26"}}"#);
    assert!(session.recv().contains("mock-mcp"));
    session.send(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#);
    session.send(r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#);
    session.recv()
}

fn write_dated_file(path: &Path, mtime: SystemTime) {
    let file = fs::File::create(path).unwrap();
    file.set_times(fs::FileTimes::new().set_modified(mtime))
        .unwrap();
}

#[test]
fn tools_list_changed_invalidates_cache_for_next_session() {
    let dir = make_temp_dir("tools-list-changed");
    let cache_dir = dir.join("cache");
    let script = write_mock_server(&dir);
    let log_file = dir.join("events.jsonl");
    let log = log_file.to_str().unwrap();
    // MOCK_MODE is deliberately not part of the cache key.
    let mut s = Session::spawn(
        &cache_dir,
        &dir,
        &[],
        &[
            ("MOCK_LOG", log),
            ("MOCK_MODE", "before"),
            ("MOCK_CHANGE_TOOLS", "1"),
        ],
        &script,
    );
    assert!(initialize_and_list(&mut s).contains("tool_before"));
    let bucket = cache_dir.join("v1");
    let cached = fs::read_dir(&bucket)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    assert!(cached.is_file());

    s.send(r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"tool_before"}}"#);
    assert_eq!(
        s.recv(),
        r#"{"jsonrpc":"2.0","method":"notifications/tools/list_changed"}"#
    );
    let removed_on_notification = !cached.exists();
    assert!(s.recv().contains(r#""id":3,"result""#));
    s.close();

    assert!(
        removed_on_notification,
        "notification must delete the cached file"
    );
    assert!(
        !cached.exists(),
        "the following tools/call response must not restore stale tools"
    );
    let mut next = Session::spawn(
        &cache_dir,
        &dir,
        &[],
        &[("MOCK_LOG", log), ("MOCK_MODE", "after")],
        &script,
    );
    let tools = initialize_and_list(&mut next);
    next.close();
    assert!(
        tools.contains("tool_after"),
        "next session must send a fresh tools/list: {tools}"
    );
    assert_eq!(count_spawns(&log_file), 2);
    assert!(
        cached.is_file(),
        "fresh tools should repopulate the same cache key"
    );
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn cache_save_prunes_owned_expired_entries_and_preserves_unrelated_files() {
    let dir = make_temp_dir("cache-prune");
    let cache_dir = dir.join("cache");
    let bucket = cache_dir.join("v1");
    fs::create_dir_all(&bucket).unwrap();
    let script = write_mock_server(&dir);
    let now = SystemTime::now();
    let day = Duration::from_secs(24 * 60 * 60);
    let expired_time = now - day * 31;
    let expired = bucket.join(format!("mcp-lazy-{:064x}.json", 1u64));
    let oldest_live = bucket.join(format!("mcp-lazy-{:064x}.json", 2u64));
    let skipped = [
        bucket.join("unrelated.json"),
        bucket.join(".tmp-expired.json"),
        bucket.join("notes.txt"),
        cache_dir.join("outside.json"),
    ];
    write_dated_file(&expired, expired_time);
    write_dated_file(&oldest_live, now - day * 29);
    for path in &skipped {
        write_dated_file(path, expired_time);
    }

    let mut s = Session::spawn(&cache_dir, &dir, &[], &[], &script);
    initialize_and_list(&mut s);
    s.close();
    assert!(
        !expired.exists(),
        "TTL must apply to owned cache files even below the entry limit"
    );
    assert!(oldest_live.is_file());
    let first_saved = fs::read_dir(&bucket)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| *path != oldest_live && !skipped.contains(path))
        .expect("first session must write a cache entry");

    let newer: Vec<_> = (0u64..254)
        .map(|i| bucket.join(format!("mcp-lazy-{:064x}.json", 100 + i)))
        .collect();
    for path in &newer {
        write_dated_file(path, now - day);
    }
    let next_cwd = dir.join("next-cwd");
    fs::create_dir(&next_cwd).unwrap();
    let mut next = Session::spawn(&cache_dir, &next_cwd, &[], &[], &script);
    initialize_and_list(&mut next);
    next.close();

    assert!(
        !oldest_live.exists(),
        "the 257th live owned entry must evict the oldest mtime"
    );
    assert!(
        newer.iter().chain(&skipped).all(|path| path.is_file()),
        "unrelated json/txt/tmp files must never be deleted"
    );
    assert!(first_saved.is_file());
    assert_eq!(fs::read_dir(&bucket).unwrap().count(), 256 + 3);
    fs::remove_dir_all(&dir).unwrap();
}

fn pid_alive(pid: i32) -> bool {
    unsafe {
        extern "C" {
            fn kill(pid: i32, sig: i32) -> i32;
        }
        kill(pid, 0) == 0
    }
}

#[test]
fn warm_cache_zero_spawns_and_exact_isolation_and_idle_reap() {
    let dir = make_temp_dir("full");
    let cache_dir = dir.join("cache");
    let cwd_a = dir.join("repo/a");
    let cwd_b = dir.join("repo/b");
    fs::create_dir_all(&cwd_a).unwrap();
    fs::create_dir_all(&cwd_b).unwrap();
    let cfg_file = dir.join("config.json");
    fs::write(&cfg_file, r#"{"v":1}"#).unwrap();
    let log_file = dir.join("events.jsonl");
    let pid_file = dir.join("child.pid");
    let script = write_mock_server(&dir);

    let extra = [
        "--idle-secs",
        "1",
        "--cache-env",
        "MOCK_MODE",
        "--cache-file",
        cfg_file.to_str().unwrap(),
    ];
    let envs_default = [
        ("MOCK_LOG", log_file.to_str().unwrap()),
        ("MOCK_PID", pid_file.to_str().unwrap()),
        ("MOCK_MODE", "default"),
    ];

    // 1. Cold session in cwd_a populates cache (1 spawn).
    {
        let mut s = Session::spawn(&cache_dir, &cwd_a, &extra, &envs_default, &script);
        s.send(r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26","clientInfo":{"name":"claude-code"}}}"#);
        let r1 = s.recv();
        assert!(r1.contains("mock-mcp"), "r1={r1}");
        s.send(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#);
        s.send(r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#);
        let r2 = s.recv();
        assert!(r2.contains("tool_default"), "r2={r2}");
        assert_eq!(count_spawns(&log_file), 1);
        s.close();
    }

    // Verify clean exit (no orphan child).
    let pid1: i32 = fs::read_to_string(&pid_file).unwrap().trim().parse().unwrap();
    assert!(!pid_alive(pid1), "child {pid1} should be dead after client EOF");

    // 2. Warm session in same cwd_a + same env + same config file -> 0 spawns on initialize/tools/list/ping!
    // Then tools/call lazily spawns child #2 with replayed clientInfo, then idle timeout reaps it,
    // then second tools/call transparently spawns child #3!
    {
        let mut s = Session::spawn(&cache_dir, &cwd_a, &extra, &envs_default, &script);
        s.send(r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26","clientInfo":{"name":"claude-code"}}}"#);
        let r1 = s.recv();
        assert!(r1.contains("mock-mcp"));
        s.send(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#);
        s.send(r#"{"jsonrpc":"2.0","id":2,"method":"ping"}"#);
        assert_eq!(s.recv(), r#"{"jsonrpc":"2.0","id":2,"result":{}}"#);
        s.send(r#"{"jsonrpc":"2.0","id":3,"method":"tools/list"}"#);
        let r3 = s.recv();
        assert!(r3.contains("tool_default"));
        assert_eq!(count_spawns(&log_file), 1, "warm cache hit must not spawn child");

        // Trigger lazy spawn via tools/call
        s.send(r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"tool_default","arguments":{"x":1}}}"#);
        let r4 = s.recv();
        assert!(r4.contains("claude-code"), "initialize clientInfo must be replayed: {r4}");
        assert_eq!(count_spawns(&log_file), 2);
        let pid2: i32 = fs::read_to_string(&pid_file).unwrap().trim().parse().unwrap();

        // Wait for idle reaper (idle_secs=1 + poll 500ms + graceful shutdown)
        thread::sleep(Duration::from_millis(2200));
        assert!(!pid_alive(pid2), "idle child {pid2} should be reaped");

        // Second tools/call transparently respawns child #3
        s.send(r#"{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"tool_default","arguments":{"x":2}}}"#);
        let r5 = s.recv();
        assert!(r5.contains("claude-code"), "respawn must replay initialize: {r5}");
        assert_eq!(count_spawns(&log_file), 3);
        s.close();
    }

    // 3. Different subdirectory cwd_b MUST miss cache (prevents cross-bank pollution).
    {
        let mut s = Session::spawn(&cache_dir, &cwd_b, &extra, &envs_default, &script);
        s.send(r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26","clientInfo":{"name":"claude-code"}}}"#);
        let _ = s.recv();
        s.send(r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#);
        let r2 = s.recv();
        assert!(r2.contains("repo/b"), "must see cwd_b tools: {r2}");
        assert_eq!(count_spawns(&log_file), 4);
        s.close();
    }

    // 4. Different env (MOCK_MODE=disabled) MUST miss cache and return 0 tools.
    {
        let envs_disabled = [
            ("MOCK_LOG", log_file.to_str().unwrap()),
            ("MOCK_PID", pid_file.to_str().unwrap()),
            ("MOCK_MODE", "disabled"),
        ];
        let mut s = Session::spawn(&cache_dir, &cwd_a, &extra, &envs_disabled, &script);
        s.send(r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26","clientInfo":{"name":"claude-code"}}}"#);
        let _ = s.recv();
        s.send(r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#);
        let r2 = s.recv();
        assert!(r2.contains("\"tools\":[]"), "disabled mode must expose 0 tools: {r2}");
        assert_eq!(count_spawns(&log_file), 5);
        s.close();
    }

    // 5. Mutating watched config file MUST invalidate cache.
    fs::write(&cfg_file, r#"{"v":2}"#).unwrap();
    {
        let mut s = Session::spawn(&cache_dir, &cwd_a, &extra, &envs_default, &script);
        s.send(r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26","clientInfo":{"name":"claude-code"}}}"#);
        let _ = s.recv();
        s.send(r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#);
        let _ = s.recv();
        assert_eq!(count_spawns(&log_file), 6, "config file change must bust cache");
        s.close();
    }

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn supports_json_rpc_batch_and_mid_session_config_invalidation() {
    let dir = make_temp_dir("batch");
    let cache_dir = dir.join("cache");
    let cwd = dir.join("repo");
    fs::create_dir_all(&cwd).unwrap();
    let cfg_file = dir.join("config.json");
    fs::write(&cfg_file, r#"{"gen":1}"#).unwrap();
    let script = dir.join("batch-mcp.mjs");
    fs::write(
        &script,
        r#"#!/usr/bin/env node
import { readFileSync } from 'node:fs';
import { createInterface } from 'node:readline';
const cfgPath = process.env.CFG_PATH;
function handleOne(msg) {
  if (msg.method === 'initialize') {
    return { jsonrpc: '2.0', id: msg.id, result: { protocolVersion: '2025-03-26', capabilities: { tools: {} }, serverInfo: { name: 'batch-mcp', version: '1.0' } } };
  }
  if (msg.method === 'notifications/initialized') return null;
  if (msg.method === 'tools/list') {
    const gen = JSON.parse(readFileSync(cfgPath, 'utf8')).gen;
    return { jsonrpc: '2.0', id: msg.id, result: { tools: [{ name: `gen_${gen}` }] } };
  }
  if (msg.method === 'ping') return { jsonrpc: '2.0', id: msg.id, result: {} };
  if (msg.method === 'tools/call') return { jsonrpc: '2.0', id: msg.id, result: { content: [{ type: 'text', text: String(msg.params?.name) }], isError: false } };
  return null;
}
const rl = createInterface({ input: process.stdin, crlfDelay: Infinity });
rl.on('line', line => {
  if (!line.trim()) return;
  const parsed = JSON.parse(line);
  if (Array.isArray(parsed)) {
    const out = parsed.map(handleOne).filter(Boolean);
    if (out.length) process.stdout.write(JSON.stringify(out) + '\n');
  } else {
    const r = handleOne(parsed);
    if (r) process.stdout.write(JSON.stringify(r) + '\n');
  }
});
"#,
    )
    .unwrap();

    let extra = [
        "--idle-secs",
        "1",
        "--cache-file",
        cfg_file.to_str().unwrap(),
    ];
    let envs = [("CFG_PATH", cfg_file.to_str().unwrap())];

    // 1) Populate gen 1 cache.
    {
        let mut s = Session::spawn(&cache_dir, &cwd, &extra, &envs, &script);
        s.send(r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26"}}"#);
        let _ = s.recv();
        s.send(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#);
        s.send(r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#);
        assert!(s.recv().contains("gen_1"));
        s.close();
    }

    // 2) Warm session: empty batch returns -32600, real batch lazily spawns & succeeds,
    //    and after idle reap + config file update (simulating mid-session darwin-switch),
    //    tools/list recomputes the cache key and sees gen_2!
    {
        let mut s = Session::spawn(&cache_dir, &cwd, &extra, &envs, &script);
        s.send(r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26"}}"#);
        let _ = s.recv();
        s.send(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#);

        s.send("[]");
        assert!(s.recv().contains("-32600"));

        s.send(r#"[{"jsonrpc":"2.0","id":"b1","method":"ping"},{"jsonrpc":"2.0","id":"b2","method":"tools/call","params":{"name":"gen_1"}}]"#);
        let batch_resp = s.recv();
        assert!(batch_resp.starts_with('[') && batch_resp.contains("\"b1\"") && batch_resp.contains("\"b2\""), "batch_resp={batch_resp}");

        // Wait for idle reap, then simulate Nix generation / config update mid-session.
        thread::sleep(Duration::from_millis(2200));
        fs::write(&cfg_file, r#"{"gen":2}"#).unwrap();

        s.send(r#"{"jsonrpc":"2.0","id":3,"method":"tools/list"}"#);
        let fresh = s.recv();
        assert!(fresh.contains("gen_2"), "mid-session config change must bypass stale cache: {fresh}");
        s.close();
    }

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn handles_multiline_content_length_and_paginated_tools_list() {
    let dir = make_temp_dir("cl-paginated");
    let cache_dir = dir.join("cache");
    let script = dir.join("paged-mcp.mjs");
    fs::write(
        &script,
        r#"#!/usr/bin/env node
import { createInterface } from 'node:readline';
const rl = createInterface({ input: process.stdin, crlfDelay: Infinity });
rl.on('line', line => {
  if (!line.trim()) return;
  const msg = JSON.parse(line);
  if (msg.method === 'initialize') {
    process.stdout.write(JSON.stringify({ jsonrpc: '2.0', id: msg.id, result: { protocolVersion: '2025-03-26', capabilities: { tools: {} }, serverInfo: { name: 'paged' } } }) + '\n');
  } else if (msg.method === 'tools/list') {
    if (msg.params?.cursor === 'p2') {
      process.stdout.write(JSON.stringify({ jsonrpc: '2.0', id: msg.id, result: { tools: [{ name: 'tool_page_2' }] } }) + '\n');
    } else {
      process.stdout.write(JSON.stringify({ jsonrpc: '2.0', id: msg.id, result: { tools: [{ name: 'tool_page_1' }], nextCursor: 'p2' } }) + '\n');
    }
  }
});
"#,
    )
    .unwrap();

    // Send a pretty-printed multiline Content-Length initialize + paginated tools/list
    let mut cmd = Command::new(bin_path());
    cmd.current_dir(&dir)
        .arg("--cache-dir")
        .arg(&cache_dir)
        .arg("--")
        .arg("node")
        .arg(&script)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit());
    let mut child = cmd.spawn().unwrap();
    let mut sin = child.stdin.take().unwrap();
    let mut reader = BufReader::new(child.stdout.take().unwrap());

    let send_cl = |w: &mut ChildStdin, body: &str| {
        write!(w, "Content-Length: {}\r\n\r\n{body}", body.len()).unwrap();
        w.flush().unwrap();
    };
    let read_cl = |r: &mut BufReader<ChildStdout>| -> String {
        let mut header = String::new();
        let mut content_len = 0usize;
        loop {
            header.clear();
            let n = r.read_line(&mut header).unwrap();
            assert!(n > 0, "unexpected EOF reading Content-Length header");
            let trimmed = header.trim();
            if trimmed.is_empty() {
                break;
            }
            if let Some(v) = trimmed.strip_prefix("Content-Length:") {
                content_len = v.trim().parse().unwrap();
            }
        }
        let mut body = vec![0u8; content_len];
        std::io::Read::read_exact(r, &mut body).unwrap();
        String::from_utf8(body).unwrap()
    };

    send_cl(
        &mut sin,
        "{\n  \"jsonrpc\": \"2.0\",\n  \"id\": 1,\n  \"method\": \"initialize\",\n  \"params\": {\n    \"protocolVersion\": \"2025-03-26\"\n  }\n}",
    );
    let r1 = read_cl(&mut reader);
    assert!(r1.contains("\"name\":\"paged\""), "multiline Content-Length failed: {r1}");

    send_cl(
        &mut sin,
        r#"{"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}}"#,
    );
    let r2 = read_cl(&mut reader);
    assert!(r2.contains("tool_page_1"), "missing page 1: {r2}");

    send_cl(
        &mut sin,
        r#"{"jsonrpc":"2.0","id":3,"method":"tools/list","params":{"cursor":"p2"}}"#,
    );
    let r3 = read_cl(&mut reader);
    assert!(r3.contains("tool_page_2"), "missing page 2: {r3}");

    drop(sin);
    let st = child.wait().unwrap();
    assert!(st.success());
    // Paginated tools/list MUST NOT be written into cache.
    let bucket = cache_dir.join("v1");
    assert!(!bucket.exists() || fs::read_dir(&bucket).unwrap().count() == 0);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn cold_start_pipelined_eof_drains_replies_and_populates_cache() {
    let dir = make_temp_dir("cold-eof");
    let cache_dir = dir.join("cache");
    let script = write_mock_server(&dir);
    let bin = env!("CARGO_BIN_EXE_mcp-lazy");

    let mut child = Command::new(bin)
        .args([
            "--idle-secs",
            "5",
            "--cache-dir",
            cache_dir.to_str().unwrap(),
            "--",
            "node",
            script.to_str().unwrap(),
        ])
        .current_dir(&dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn mcp-lazy");

    // Pipe initialize + tools/list and close stdin immediately (EOF before child replies).
    let mut sin = child.stdin.take().unwrap();
    writeln!(
        sin,
        r#"{{"jsonrpc":"2.0","id":1,"method":"initialize","params":{{"protocolVersion":"2025-03-26","clientInfo":{{"name":"pipe"}}}}}}"#
    )
    .unwrap();
    writeln!(
        sin,
        r#"{{"jsonrpc":"2.0","id":2,"method":"tools/list","params":{{}}}}"#
    )
    .unwrap();
    sin.flush().unwrap();
    drop(sin);

    let output = child.wait_with_output().unwrap();
    assert!(output.status.success());
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.contains("\"id\":1"), "missing init reply: {stdout}");
    assert!(
        stdout.contains("tool_default"),
        "missing tools/list reply on pipelined EOF: {stdout}"
    );
    let bucket = cache_dir.join("v1");
    assert!(
        bucket.is_dir() && fs::read_dir(&bucket).unwrap().count() >= 1,
        "cold pipelined EOF must still persist cache"
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn cancelled_notification_clears_in_flight_so_reaper_and_eof_do_not_stall() {
    let dir = make_temp_dir("cancel");
    let cache_dir = dir.join("cache");
    let script = dir.join("silent-cancel-mcp.mjs");
    fs::write(
        &script,
        r#"import readline from "node:readline";
const rl = readline.createInterface({ input: process.stdin });
rl.on("line", (line) => {
  if (!line.trim()) return;
  const m = JSON.parse(line);
  if (m.method === "initialize") {
    console.log(JSON.stringify({ jsonrpc: "2.0", id: m.id, result: { protocolVersion: "2025-03-26", capabilities: { tools: {} }, serverInfo: { name: "cancel", version: "1" } } }));
  } else if (m.method === "tools/list") {
    console.log(JSON.stringify({ jsonrpc: "2.0", id: m.id, result: { tools: [{ name: "hang", description: "h", inputSchema: { type: "object" } }] } }));
  }
  // Intentionally omit reply to tools/call ("hang") to simulate client-cancelled request.
});
"#,
    )
    .unwrap();
    let bin = env!("CARGO_BIN_EXE_mcp-lazy");
    let mut child = Command::new(bin)
        .args([
            "--idle-secs",
            "1",
            "--cache-dir",
            cache_dir.to_str().unwrap(),
            "--",
            "node",
            script.to_str().unwrap(),
        ])
        .current_dir(&dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn mcp-lazy");

    let mut sin = child.stdin.take().unwrap();
    let mut reader = BufReader::new(child.stdout.take().unwrap());
    writeln!(
        sin,
        r#"{{"jsonrpc":"2.0","id":1,"method":"initialize","params":{{"protocolVersion":"2025-03-26"}}}}"#
    )
    .unwrap();
    sin.flush().unwrap();
    let mut line = String::new();
    reader.read_line(&mut line).unwrap();
    assert!(line.contains("cancel"));

    // Send slow call id=99 that never replies, then immediately cancel it.
    writeln!(
        sin,
        r#"{{"jsonrpc":"2.0","id":99,"method":"tools/call","params":{{"name":"hang","arguments":{{}}}}}}"#
    )
    .unwrap();
    writeln!(
        sin,
        r#"{{"jsonrpc":"2.0","method":"notifications/cancelled","params":{{"requestId":99,"reason":"user"}}}}"#
    )
    .unwrap();
    sin.flush().unwrap();

    // Closing stdin must NOT stall for the 5-second EOF drain timeout.
    let t0 = std::time::Instant::now();
    drop(sin);
    let st = child.wait().unwrap();
    let elapsed = t0.elapsed();
    assert!(st.success());
    assert!(
        elapsed.as_millis() < 1500,
        "EOF after notifications/cancelled stalled for {}ms (expected <1500ms)",
        elapsed.as_millis()
    );
    let _ = fs::remove_dir_all(&dir);
}
