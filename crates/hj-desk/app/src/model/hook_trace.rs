//! A command owns its Trace2 listener. Descendants can keep the socket open
//! after Git exits, so shutdown follows the command, never the last EOF.

use super::git_logs::{GitLogs, RunId};
use hj_desk_core::run::Cmd;
use serde::Deserialize;
use smol::{
    LocalExecutor, channel,
    io::AsyncReadExt as _,
    net::unix::{UnixListener, UnixStream},
};
use std::{
    cell::RefCell,
    fs::Permissions,
    os::unix::fs::PermissionsExt as _,
    rc::Rc,
    sync::Arc,
    thread::{self, JoinHandle},
};
use tempfile::TempDir;

#[cfg(test)]
#[path = "hook_trace_tests.rs"]
mod tests;

const TARGET: &str = "GIT_TRACE2_EVENT";

pub(super) struct HookTrace {
    pub cmd: Cmd,
    stop: channel::Sender<()>,
    worker: Option<JoinHandle<()>>,
    // TempDir removes the socket after Drop has joined the listener.
    _dir: TempDir,
}

impl HookTrace {
    pub fn start(cmd: &Cmd, logs: &GitLogs, seq: u64, id: RunId) -> Option<Self> {
        if std::env::var_os(TARGET).is_some() || cmd.env.iter().any(|(name, _)| name == TARGET) {
            return None;
        }
        let dir = tempfile::Builder::new().prefix("h").permissions(Permissions::from_mode(0o700)).tempdir().ok()?;
        Self::bind(cmd, logs, seq, id, dir)
    }

    fn bind(cmd: &Cmd, logs: &GitLogs, seq: u64, id: RunId, dir: TempDir) -> Option<Self> {
        let path = dir.path().join("s");
        // macOS sun_path has 104 bytes including the trailing NUL.
        if !path.is_absolute() || path.as_os_str().len() >= 104 {
            return None;
        }
        let target = format!("af_unix:stream:{}", path.to_str()?);
        let listener = UnixListener::bind(path).ok()?;
        let (stop, stopped) = channel::bounded(1);
        let logs = logs.clone();
        let worker = thread::Builder::new()
            .name("hj-hook-trace".into())
            .spawn(move || {
                let executor = Rc::new(LocalExecutor::new());
                // A strong reference from the accept task would keep its own executor alive.
                let pool = Rc::downgrade(&executor);
                let hooks = Rc::new(Hooks { logs, seq, id, active: RefCell::default() });
                executor
                    .spawn(async move {
                        while let Ok((stream, _)) = listener.accept().await {
                            let Some(pool) = pool.upgrade() else { break };
                            pool.spawn(read_events(stream, hooks.clone())).detach();
                        }
                    })
                    .detach();
                let _ = smol::block_on(executor.run(stopped.recv()));
            })
            .ok()?;
        Some(Self { cmd: cmd.clone().env(TARGET, target), stop, worker: Some(worker), _dir: dir })
    }
}

impl Drop for HookTrace {
    fn drop(&mut self) {
        self.stop.close();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

async fn read_events(mut stream: UnixStream, hooks: Rc<Hooks>) {
    // Drain even oversized or malformed records: closing a pipe early must not
    // interrupt tracing in a process that is still running.
    const MAX_EVENT: usize = 16 * 1024;
    let mut buf = [0; 4096];
    let mut line = Vec::new();
    let mut oversized = false;
    while let Ok(n) = stream.read(&mut buf).await {
        if n == 0 {
            break;
        }
        for part in buf[..n].split_inclusive(|b| *b == b'\n') {
            oversized |= line.len() + part.len() > MAX_EVENT;
            if !oversized {
                line.extend_from_slice(part);
            }
            if part.ends_with(b"\n") {
                if !oversized && let Ok(event) = serde_json::from_slice(&line) {
                    hooks.observe(event);
                }
                line.clear();
                oversized = false;
            }
        }
        smol::future::yield_now().await;
    }
}

// Borrow only the fields needed to pair hook starts and exits. In particular,
// serde skips argv instead of constructing a JSON value for it.
#[derive(Deserialize)]
struct Event<'a> {
    event: &'a str,
    sid: &'a str,
    child_id: u64,
    child_class: Option<&'a str>,
    hook_name: Option<&'a str>,
}

struct Hooks {
    logs: GitLogs,
    seq: u64,
    id: RunId,
    // wt can run more than one top-level Git process with the same child_id.
    active: RefCell<Vec<(String, u64, Arc<str>)>>,
}

impl Hooks {
    fn observe(&self, event: Event<'_>) {
        let Event { event, sid, child_id, child_class, hook_name } = event;
        if sid.is_empty() || sid.len() > 256 || sid.contains('/') {
            return;
        }
        let mut active = self.active.borrow_mut();
        let index = active.iter().position(|(session, id, _)| session == sid && *id == child_id);
        match (event, child_class, hook_name) {
            ("child_start", Some("hook"), Some(name)) if index.is_none() && active.len() < 32 => {
                if !(1..=32).contains(&name.len()) || !name.bytes().all(|b| b.is_ascii_lowercase() || b == b'-') {
                    return;
                }
                active.push((sid.into(), child_id, name.into()));
            }
            // Git does not repeat child_class or hook_name on child_exit.
            ("child_exit", None | Some("hook"), _) => {
                let Some(index) = index else { return };
                active.remove(index);
            }
            _ => return,
        }
        self.logs.set_hook(self.seq, self.id, active.last().map(|(_, _, name)| name.clone()));
    }
}
