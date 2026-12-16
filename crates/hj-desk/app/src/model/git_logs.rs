//! In-memory Git Logs. Only sanitized display data leaves this store.

use hj_desk_core::run::{CancelToken, Cmd, GitStream};
use smol::channel::{self, Receiver, Sender};
use std::collections::{BTreeMap, VecDeque};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

pub(crate) const MAX_RUNS: usize = 128;
const MAX_ROWS: usize = 256;
const MAX_OUTPUT_BYTES: usize = 32 * 1024;
const MAX_LINE_BYTES: usize = 4 * 1024;
const MAX_SCOPE_BYTES: usize = 16 * 1024;
const CUT: &str = "[truncated]";
const MASK: &str = "[redacted]";

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct RunId(pub u64);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GitStatus {
    Running,
    Cancelled,
    Exit(i32),
    Failed(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitRun {
    pub id: RunId,
    pub started: SystemTime,
    pub repo: String,
    pub cwd: String,
    pub command: String,
    pub action: Option<u64>,
    pub status: GitStatus,
    pub elapsed: Duration,
}

pub struct GitOutput {
    pub lines: Vec<GitLine>,
    pub truncated: bool,
}

#[derive(Default)]
pub struct RunList {
    /// Includes this Desk's background runs even when the Actions filter hides them.
    pub retained: Vec<RunId>,
    pub visible: Vec<GitRun>,
}

#[cfg(test)]
#[derive(Debug, PartialEq, Eq)]
pub struct GitSnapshot {
    pub run: GitRun,
    pub lines: Vec<GitLine>,
    pub truncated: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitLine {
    pub text: String,
    pub stderr: bool,
}

pub struct RunScope {
    pub desks: Vec<String>,
    pub repo: String,
    pub cwd: String,
    pub action: Option<u64>,
}

#[derive(Clone)]
pub struct GitLogs {
    state: Arc<Mutex<State>>,
    changed: Sender<()>,
    changes: Receiver<()>,
}

impl Default for GitLogs {
    fn default() -> Self {
        let (changed, changes) = channel::bounded(1);
        Self { state: Arc::new(Mutex::new(State::default())), changed, changes }
    }
}

#[derive(Default)]
struct State {
    next: u64,
    runs: BTreeMap<RunId, Run>,
    live: GitLive,
}

/// Cheap snapshot for the watcher and Footer. A job can have overlapping
/// commands: finishing its newest run must reveal the previous one.
#[derive(Clone, Default, PartialEq, Eq)]
pub(crate) struct GitLive(Arc<BTreeMap<(u64, RunId), LiveRun>>);

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct LiveRun {
    desks: Arc<Vec<String>>,
    pub hook: Option<Arc<str>>,
    pub stop: Option<CancelToken>,
}

impl LiveRun {
    pub fn visible(&self, desk: &str) -> bool {
        self.desks.iter().any(|name| name == desk)
    }
}

impl GitLive {
    pub fn latest(&self, seq: u64) -> Option<(RunId, &LiveRun)> {
        self.0.range((seq, RunId(0))..=(seq, RunId(u64::MAX))).next_back().map(|((_, id), run)| (*id, run))
    }
}

struct Run {
    header: GitRun,
    metadata_truncated: bool,
    desks: Arc<Vec<String>>,
    clock: Instant,
    private: bool,
    capture: Capture,
}

impl Run {
    fn running(&self) -> bool {
        self.header.status == GitStatus::Running
    }

    fn visible(&self, desk: &str, all: bool) -> bool {
        (all || self.header.action.is_some()) && self.desks.iter().any(|name| name == desk)
    }

    fn summary(&self) -> GitRun {
        let mut summary = self.header.clone();
        if self.running() {
            summary.elapsed = self.clock.elapsed();
        }
        summary
    }

    fn output(&self) -> GitOutput {
        let (lines, truncated) = self.capture.snapshot();
        GitOutput { lines, truncated: truncated || self.metadata_truncated }
    }
}

impl GitLogs {
    /// Coalescing invalidation for one watcher. Read a new snapshot after receiving it.
    pub fn changes(&self) -> Receiver<()> {
        self.changes.clone()
    }

    pub fn begin(&self, scope: RunScope, cmd: &Cmd) -> RunId {
        self.begin_run(scope, command_summary(cmd), cmd.is_private(), cmd.program == "wt", None)
    }

    pub(crate) fn begin_action(&self, scope: RunScope, cmd: &Cmd, stop: CancelToken) -> RunId {
        self.begin_run(scope, command_summary(cmd), cmd.is_private(), cmd.program == "wt", Some(stop))
    }

    /// Shell actions may carry private script arguments. Only their Stop
    /// handle is live; no Desk can open a Git log for them.
    pub(crate) fn track_only(&self, seq: u64, stop: CancelToken) -> RunId {
        let mut state = self.state.lock().unwrap();
        state.next += 1;
        let id = RunId(state.next);
        Arc::make_mut(&mut state.live.0).insert((seq, id), LiveRun { desks: Arc::default(), hook: None, stop: Some(stop) });
        drop(state);
        self.notify();
        id
    }

    fn begin_run(&self, scope: RunScope, (command, mut truncated): (String, bool), private: bool, hide_paths: bool, stop: Option<CancelToken>) -> RunId {
        let mut state = self.state.lock().unwrap();
        state.next += 1;
        let id = RunId(state.next);
        if state.runs.len() == MAX_RUNS {
            let mut completed = state.runs.iter().filter(|(_, run)| !run.running());
            let evict = completed.clone().find(|(_, run)| run.header.action.is_none()).or_else(|| completed.next());
            let Some((&evict, _)) = evict else {
                // The log cap must never hide Stop. No Desk can open a log
                // for this command, but retain its handle until it finishes.
                drop(state);
                return scope.action.zip(stop).map_or(id, |(seq, stop)| self.track_only(seq, stop));
            };
            state.runs.remove(&evict);
        }
        let mut scope_bytes = 0;
        let mut desks = Vec::new();
        for desk in scope.desks {
            // Charge overhead as well so empty/very short names cannot evade the cap.
            let cost = desk.len().saturating_add(size_of::<String>());
            if cost > MAX_SCOPE_BYTES - scope_bytes {
                truncated = true;
            } else if !desks.contains(&desk) {
                scope_bytes += cost;
                desks.push(desk.into_boxed_str().into_string());
            }
        }
        let repo = sanitize_metadata(&scope.repo, &mut truncated);
        let cwd = sanitize_metadata(&scope.cwd, &mut truncated);
        let desks = Arc::new(desks);
        if let Some(seq) = scope.action {
            Arc::make_mut(&mut state.live.0).insert((seq, id), LiveRun { desks: desks.clone(), hook: None, stop });
        }
        state.runs.insert(
            id,
            Run {
                header: GitRun {
                    id,
                    started: SystemTime::now(),
                    repo,
                    cwd,
                    command,
                    action: scope.action,
                    status: GitStatus::Running,
                    elapsed: Duration::ZERO,
                },
                metadata_truncated: truncated,
                desks,
                clock: Instant::now(),
                private,
                capture: Capture { pending: std::array::from_fn(|_| Pending { hide_paths, ..Pending::default() }), ..Capture::default() },
            },
        );
        drop(state);
        self.notify();
        id
    }

    pub fn append(&self, id: RunId, source: GitStream, chunk: &[u8]) {
        let mut state = self.state.lock().unwrap();
        let Some(run) = state.runs.get_mut(&id).filter(|run| !run.private && run.running()) else {
            return;
        };
        let changed = run.capture.append(usize::from(source == GitStream::Stderr), chunk);
        drop(state);
        if changed {
            self.notify();
        }
    }

    pub fn finish(&self, id: RunId, status: GitStatus) {
        if status == GitStatus::Running {
            return;
        }
        let mut state = self.state.lock().unwrap();
        let Some(run) = state.runs.get_mut(&id).filter(|run| run.running()) else {
            if let Some(key) = state.live.0.keys().find(|(_, live)| *live == id).copied() {
                Arc::make_mut(&mut state.live.0).remove(&key);
                drop(state);
                self.notify();
            }
            return;
        };
        run.capture.finish();
        run.header.elapsed = run.clock.elapsed();
        run.header.status = match status {
            GitStatus::Failed(_) if run.private => GitStatus::Failed("Command failed".into()),
            GitStatus::Failed(message) => GitStatus::Failed(sanitize_metadata(&message, &mut run.metadata_truncated)),
            status => status,
        };
        if let Some(seq) = run.header.action {
            Arc::make_mut(&mut state.live.0).remove(&(seq, id));
        }
        drop(state);
        self.notify();
    }

    /// Start order within this Desk. Membership and headers come from one lock;
    /// listing never copies output, even if each retained run filled its capture.
    pub fn list(&self, desk: &str, all: bool) -> RunList {
        let state = self.state.lock().unwrap();
        let mut list = RunList::default();
        for (&id, run) in state.runs.iter().filter(|(_, run)| run.visible(desk, true)) {
            list.retained.push(id);
            if all || run.header.action.is_some() {
                list.visible.push(run.summary());
            }
        }
        list
    }

    pub fn output(&self, desk: &str, all: bool, id: RunId) -> Option<GitOutput> {
        self.state.lock().unwrap().runs.get(&id).filter(|run| run.visible(desk, all)).map(Run::output)
    }

    /// Copy reads one run, with its header and output taken at the same instant.
    pub fn entry(&self, desk: &str, all: bool, id: RunId) -> Option<(GitRun, GitOutput)> {
        self.state.lock().unwrap().runs.get(&id).filter(|run| run.visible(desk, all)).map(|run| (run.summary(), run.output()))
    }

    #[cfg(test)]
    pub fn snapshot(&self, desk: &str, all: bool) -> Vec<GitSnapshot> {
        self.state
            .lock()
            .unwrap()
            .runs
            .values()
            .filter(|run| run.visible(desk, all))
            .map(|run| {
                let GitOutput { lines, truncated } = run.output();
                GitSnapshot { run: run.summary(), lines, truncated }
            })
            .collect()
    }

    /// Clear this Desk's completed rows in the selected filter. Other Desk associations stay.
    pub fn clear_completed(&self, desk: &str, all: bool) {
        let mut state = self.state.lock().unwrap();
        let mut changed = false;
        state.runs.retain(|_, run| {
            if run.running() || !run.visible(desk, all) {
                return true;
            }
            changed = true;
            Arc::make_mut(&mut run.desks).retain(|name| name != desk);
            !run.desks.is_empty()
        });
        drop(state);
        if changed {
            self.notify();
        }
    }

    pub fn live(&self) -> GitLive {
        self.state.lock().unwrap().live.clone()
    }

    pub(crate) fn set_hook(&self, seq: u64, id: RunId, hook: Option<Arc<str>>) {
        let mut state = self.state.lock().unwrap();
        if let Some(run) = Arc::make_mut(&mut state.live.0).get_mut(&(seq, id)) {
            run.hook = hook;
            drop(state);
            self.notify();
        }
    }

    pub fn action_footer(&self, desk: &str, job: Option<u64>) -> (usize, Option<RunId>) {
        let mut count = 0;
        let mut latest = None;
        for (&(seq, id), run) in self.live().0.iter() {
            if run.visible(desk) {
                count += 1;
                if Some(seq) == job {
                    latest = Some(id);
                }
            }
        }
        (count, latest)
    }

    #[cfg(test)]
    pub(crate) fn output_reads(&self) -> OutputReads {
        let mut total = OutputReads::default();
        for run in self.state.lock().unwrap().runs.values() {
            let read = run.capture.reads.get();
            total.runs += read.runs;
            total.lines += read.lines;
            total.bytes += read.bytes;
        }
        total
    }

    fn notify(&self) {
        let _ = self.changed.try_send(());
    }
}

#[cfg(test)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct OutputReads {
    pub runs: usize,
    pub lines: usize,
    pub bytes: usize,
}

#[derive(Default)]
struct Capture {
    pending: [Pending; 2],
    rows: VecDeque<(u64, GitLine)>,
    next_row: u64,
    bytes: usize,
    truncated: bool,
    #[cfg(test)]
    reads: std::cell::Cell<OutputReads>,
}

#[derive(Default)]
struct Pending {
    hide_paths: bool,
    ansi: Ansi,
    row: Option<u64>,
    raw: Vec<u8>,
    cr: bool,
    cut: bool,
}

impl Capture {
    fn append(&mut self, stream: usize, chunk: &[u8]) -> bool {
        let mut changed = false;
        for &byte in chunk {
            for byte in self.pending[stream].ansi.bytes(byte).into_iter().flatten() {
                let pending = &mut self.pending[stream];
                match byte {
                    b'\r' => pending.cr = true,
                    b'\n' => {
                        self.complete(stream);
                        changed = true;
                    }
                    _ => {
                        if pending.row.is_none() {
                            self.next_row += 1;
                            pending.row = Some(self.next_row);
                        }
                        if std::mem::take(&mut pending.cr) {
                            // An overwrite updates this row without moving it past
                            // intervening rows from the other stream.
                            pending.raw.clear();
                            pending.cut = false;
                        }
                        if !pending.cut {
                            changed = true;
                            if pending.raw.len() == MAX_LINE_BYTES {
                                // Do not keep a prefix whose missing tail could
                                // have established that it contained credentials.
                                pending.raw.clear();
                                pending.cut = true;
                                self.truncated = true;
                            } else {
                                pending.raw.push(byte);
                            }
                        }
                    }
                }
            }
        }
        changed
    }

    fn complete(&mut self, stream: usize) {
        let pending = &mut self.pending[stream];
        let row = pending.row.take().unwrap_or_else(|| {
            self.next_row += 1;
            self.next_row
        });
        let (text, cut) = pending.display(false);
        self.truncated |= cut;
        pending.raw.clear();
        pending.cr = false;
        pending.cut = false;
        self.bytes += text.len();
        // At most one pending line from the other stream can complete out of order.
        let at = self.rows.partition_point(|(earlier, _)| *earlier < row);
        self.rows.insert(at, (row, GitLine { text, stderr: stream == 1 }));
        // Leave room for the two live rows even when displaying a partial snapshot.
        while self.rows.len() > MAX_ROWS - 2 || self.bytes > MAX_OUTPUT_BYTES - 2 * MAX_LINE_BYTES {
            let (_, oldest) = self.rows.pop_front().unwrap();
            self.bytes -= oldest.text.len();
            self.truncated = true;
        }
    }

    fn finish(&mut self) {
        for stream in 0..self.pending.len() {
            if self.pending[stream].row.is_some() {
                self.complete(stream);
            }
        }
        self.pending = Default::default();
    }

    fn snapshot(&self) -> (Vec<GitLine>, bool) {
        let mut rows: Vec<_> = self.rows.iter().map(|(order, line)| (*order, line.clone())).collect();
        let mut truncated = self.truncated;
        for (stream, pending) in self.pending.iter().enumerate() {
            if let Some(order) = pending.row {
                let at = rows.partition_point(|(earlier, _)| *earlier < order);
                let (text, cut) = pending.display(true);
                rows.insert(at, (order, GitLine { text, stderr: stream == 1 }));
                truncated |= cut;
            }
        }
        #[cfg(test)]
        {
            let read = self.reads.get();
            self.reads.set(OutputReads {
                runs: read.runs + 1,
                lines: read.lines + rows.len(),
                bytes: read.bytes + rows.iter().map(|(_, line)| line.text.len()).sum::<usize>(),
            });
        }
        (rows.into_iter().map(|(_, line)| line).collect(), truncated)
    }
}

impl Pending {
    fn display(&self, provisional: bool) -> (String, bool) {
        if self.cut {
            return (CUT.into(), true);
        }
        let text: String = String::from_utf8_lossy(&self.raw).chars().filter(|&c| !is_display_control(c)).collect();
        let safe = redact(&text, provisional, self.hide_paths);
        if safe.len() > MAX_LINE_BYTES { (CUT.into(), true) } else { (safe, false) }
    }
}

fn is_display_control(c: char) -> bool {
    c.is_control() || matches!(c, '\u{061c}' | '\u{200b}' | '\u{200e}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}')
}

/// Keep terminal escapes out of both display text and the redaction input.
/// State is per pipe: the other pipe cannot finish an escape sequence.
#[derive(Default)]
struct Ansi {
    mode: Escape,
    utf8_tail: u8,
    c2: bool,
}

#[derive(Clone, Copy, Default)]
enum Escape {
    #[default]
    Text,
    Esc,
    Intermediate,
    Csi,
    Control {
        osc: bool,
        esc: bool,
    },
}

impl Ansi {
    fn bytes(&mut self, byte: u8) -> [Option<u8>; 2] {
        let text = matches!(self.mode, Escape::Text);
        let mut prefix = None;
        if std::mem::take(&mut self.c2) {
            // UTF-8 can encode C1 controls as C2 80..9F. Other continuation
            // bytes (including inside OSC payloads) are never C1 controls.
            match byte {
                0x80..=0x9f => return [None, self.control(byte)],
                0xa0..=0xbf => return [text.then_some(0xc2), text.then_some(byte)],
                _ => prefix = text.then_some(0xc2),
            }
        }
        let next = match byte {
            0x80..=0xbf if self.utf8_tail > 0 => {
                self.utf8_tail -= 1;
                text.then_some(byte)
            }
            0xc2 => {
                self.utf8_tail = 0;
                self.c2 = true;
                None
            }
            0xc3..=0xf4 => {
                self.utf8_tail = if byte < 0xe0 {
                    1
                } else if byte < 0xf0 {
                    2
                } else {
                    3
                };
                text.then_some(byte)
            }
            _ => {
                self.utf8_tail = 0;
                self.control(byte)
            }
        };
        [prefix, next]
    }

    fn control(&mut self, byte: u8) -> Option<u8> {
        use Escape::*;
        self.mode = match self.mode {
            Text => match byte {
                0x1b => Esc,
                0x9b => Csi,
                0x90 | 0x98 | 0x9d..=0x9f => Control { osc: byte == 0x9d, esc: false },
                b'\t' => return Some(b' '),
                b'\n' | b'\r' => return Some(byte),
                0..=0x1f | 0x7f..=0x9f => return None,
                _ => return Some(byte),
            },
            Esc => match byte {
                b'[' => Csi,
                b']' | b'P' | b'X' | b'^' | b'_' => Control { osc: byte == b']', esc: false },
                0x20..=0x2f => Intermediate,
                0x1b => Esc,
                _ => Text,
            },
            Intermediate | Csi => match byte {
                0x1b => Esc,
                0x18 | 0x1a | 0x40..=0x7e => Text,
                0x30..=0x3f if matches!(self.mode, Intermediate) => Text,
                _ => self.mode,
            },
            Control { osc, esc } => match byte {
                0x9c | 0x18 | 0x1a => Text,
                0x07 if osc => Text,
                b'\\' if esc => Text,
                _ => Control { osc, esc: byte == 0x1b },
            },
        };
        None
    }
}

fn sanitize_metadata(raw: &str, truncated: &mut bool) -> String {
    if raw.len() > MAX_LINE_BYTES {
        *truncated = true;
        return CUT.into();
    }
    let mut pending = Pending::default();
    for byte in raw.bytes() {
        for byte in pending.ansi.bytes(byte).into_iter().flatten() {
            pending.raw.push(if matches!(byte, b'\r' | b'\n') { b' ' } else { byte });
        }
    }
    let (text, cut) = pending.display(false);
    *truncated |= cut;
    text
}

fn command_summary(cmd: &Cmd) -> (String, bool) {
    let mut truncated = false;
    if let Some(label) = cmd.display_label() {
        return (sanitize_metadata(label, &mut truncated), truncated);
    }
    if cmd.is_private() || cmd.program.len() > MAX_LINE_BYTES {
        // Unlabelled private commands expose the program name only.
        return (sanitize_metadata(&cmd.program, &mut truncated), truncated);
    }
    let mut display = Cmd::new(&cmd.program);
    let mut args = cmd.args.iter().peekable();
    let mut globals = Path::new(&cmd.program).file_name().is_some_and(|name| name == "git" || name == "wt");
    let mut option_value = false;
    let mut size = cmd.program.len();
    while let Some(arg) = args.next() {
        if globals && !std::mem::take(&mut option_value) {
            if arg == "-C" && args.peek().is_some_and(|path| Path::new(path).is_absolute()) {
                args.next();
                continue;
            }
            option_value = matches!(arg.as_str(), "-C" | "-c");
            globals = arg.starts_with('-');
        }
        size = size.saturating_add(1).saturating_add(arg.len());
        if size > MAX_LINE_BYTES {
            return (CUT.into(), true);
        }
        display.args.push(arg.clone());
    }
    (sanitize_metadata(&display.display(), &mut truncated), truncated)
}

fn redact(text: &str, provisional: bool, hide_paths: bool) -> String {
    let bytes = text.as_bytes();
    let mut safe = String::new();
    let mut from = 0;
    let mut at = 0;
    while at < bytes.len() {
        if bytes[at..].starts_with(b"://") {
            let start = at + 3;
            // An apostrophe is valid in RFC 3986 userinfo.
            at = start + bytes[start..].iter().position(|&b| b.is_ascii_whitespace() || b"/?#\"<>".contains(&b)).unwrap_or(bytes.len() - start);
            let end = if provisional && at == bytes.len() {
                // The current hostname could instead be an unfinished credential.
                Some(at)
            } else {
                bytes[start..at].iter().rposition(|&b| b == b'@').map(|offset| start + offset)
            };
            if let Some(end) = end {
                safe.push_str(&text[from..start]);
                safe.push_str(MASK);
                from = end;
            }
        } else if hide_paths && bytes[at] == b'/' && (at == 0 || !bytes[at - 1].is_ascii_alphanumeric()) {
            // Treat any separator as a possible path boundary, including the end of file://.
            // Worktrunk can echo checkout paths with spaces, so mask through the end of the line.
            safe.push_str(&text[from..at]);
            safe.push_str(MASK);
            return safe;
        } else if key_byte(bytes[at]) {
            let start = at;
            while at < bytes.len() && key_byte(bytes[at]) {
                at += 1;
            }
            let word = &text[start..at];
            let cli = word.starts_with("--");
            let field = is_sensitive(word.trim_start_matches('-'));
            let scheme = ["Basic", "Bearer"].iter().any(|s| word.eq_ignore_ascii_case(s));
            if field || scheme {
                let mut sep = at;
                if field && bytes.get(sep).is_some_and(|b| matches!(b, b'\'' | b'"')) {
                    sep += 1;
                }
                let split = sep;
                while bytes.get(sep).is_some_and(u8::is_ascii_whitespace) {
                    sep += 1;
                }
                if field && bytes.get(sep).is_some_and(|b| matches!(b, b':' | b'=')) {
                    sep += 1;
                } else if !(scheme || cli) || split == sep {
                    continue;
                }
                // Be conservative about shell quoting, embedded whitespace and
                // malformed headers: these records have no trusted value delimiter.
                safe.push_str(text[from..sep].trim_end());
                safe.push(' ');
                safe.push_str(MASK);
                return safe;
            }
        } else {
            at += 1;
        }
    }
    safe.push_str(&text[from..]);
    safe
}

fn key_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-')
}

fn is_sensitive(key: &str) -> bool {
    const KEYS: &[&str] = &[
        "authorization",
        "proxy-authorization",
        "cookie",
        "set-cookie",
        "token",
        "access-token",
        "refresh-token",
        "id-token",
        "oauth-token",
        "oauth2-token",
        "api-token",
        "private-token",
        "auth-token",
        "github-token",
        "gh-token",
        "gitlab-token",
        "api-key",
        "apikey",
        "x-api-key",
        "x-auth-token",
        "x-access-token",
        "password",
        "passwd",
        "secret",
        "client-secret",
        "personal-access-token",
        "bearer-token",
        "secret-key",
        "jwt",
        "credential",
        "credentials",
        "http-authorization",
        "http-proxy-authorization",
    ];
    KEYS.iter().any(|candidate| key.bytes().map(|b| if b == b'_' { b'-' } else { b.to_ascii_lowercase() }).eq(candidate.bytes()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use GitStream::{Stderr, Stdout};

    fn scope(desks: &[&str], action: Option<u64>) -> RunScope {
        RunScope { desks: desks.iter().map(|desk| (*desk).into()).collect(), repo: "repo".into(), cwd: "/tmp/tree".into(), action }
    }

    fn begin(logs: &GitLogs, action: Option<u64>) -> RunId {
        logs.begin(scope(&["A"], action), &Cmd::new("git").arg("status"))
    }

    fn ids(logs: &GitLogs, desk: &str, all: bool) -> Vec<RunId> {
        logs.snapshot(desk, all).iter().map(|entry| entry.run.id).collect()
    }

    #[test]
    fn lifecycle_notifies_one_shared_watcher_and_freezes_duration_on_finish() {
        let logs = GitLogs::default();
        let changes = logs.changes();
        assert_eq!(changes.capacity(), Some(1));
        assert!(changes.try_recv().is_err());
        let writer = logs.clone();
        let id = std::thread::spawn(move || {
            let id = begin(&writer, Some(7));
            writer.append(id, Stdout, b"partial");
            id
        })
        .join()
        .unwrap();
        assert_eq!(changes.try_recv(), Ok(()));
        assert!(changes.try_recv().is_err());
        let live = logs.snapshot("A", false).remove(0);
        assert_eq!(live.run.id, id);
        assert_eq!(live.run.status, GitStatus::Running);
        assert_eq!(live.lines, vec![GitLine { text: "partial".into(), stderr: false }]);
        logs.finish(id, GitStatus::Exit(2));
        assert_eq!(changes.try_recv(), Ok(()));
        let done = logs.snapshot("A", false).remove(0);
        assert_eq!(done.run.status, GitStatus::Exit(2));
        assert_eq!(done.lines, live.lines);
        assert!(done.run.elapsed >= live.run.elapsed);
        logs.append(id, Stdout, b"ignored");
        logs.finish(id, GitStatus::Exit(0));
        assert!(changes.try_recv().is_err());
        assert_eq!(logs.snapshot("A", false), [done]);
    }

    #[test]
    fn desk_and_action_filter_apply_to_snapshots_clear_and_running_footer() {
        let logs = GitLogs::default();
        let action = begin(&logs, Some(7));
        let new_action = begin(&logs, Some(7));
        let other_job = begin(&logs, Some(9));
        let shared = logs.begin(scope(&["A", "B"], None), &Cmd::new("git"));
        let running_background = begin(&logs, None);
        let only_b = logs.begin(scope(&["B"], Some(7)), &Cmd::new("git"));
        logs.begin(scope(&[], None), &Cmd::new("git"));
        assert_eq!(ids(&logs, "A", false), [action, new_action, other_job]);
        assert_eq!(ids(&logs, "A", true), [action, new_action, other_job, shared, running_background]);
        assert_eq!(ids(&logs, "B", true), [shared, only_b]);
        assert!(ids(&logs, "unknown", true).is_empty());
        assert_eq!(logs.action_footer("A", Some(7)), (3, Some(new_action)));
        assert_eq!(logs.action_footer("A", None), (3, None));
        assert_eq!(logs.action_footer("B", Some(7)), (1, Some(only_b)));
        for id in [new_action, other_job, shared, only_b] {
            logs.finish(id, GitStatus::Exit(0));
        }
        assert_eq!(logs.action_footer("A", Some(7)), (1, Some(action)));
        assert_eq!(logs.action_footer("A", Some(9)), (1, None));
        logs.clear_completed("A", false);
        assert_eq!(ids(&logs, "A", true), [action, shared, running_background]);
        logs.clear_completed("A", true);
        assert_eq!(ids(&logs, "A", true), [action, running_background]);
        assert_eq!(ids(&logs, "B", true), [shared, only_b]);
        logs.clear_completed("B", true);
        assert!(ids(&logs, "B", true).is_empty());
    }

    #[test]
    fn partial_progress_overwrites_in_place_but_crlf_completes() {
        let logs = GitLogs::default();
        let id = begin(&logs, None);
        logs.append(id, Stdout, b"start 1%\r");
        logs.append(id, Stderr, b"notice\n");
        assert_eq!(logs.snapshot("A", true)[0].lines[0].text, "start 1%");
        logs.append(id, Stdout, b"start 2%\r");
        logs.append(id, Stdout, b"\nlast");
        assert_eq!(
            logs.snapshot("A", true)[0].lines,
            [
                GitLine { text: "start 2%".into(), stderr: false },
                GitLine { text: "notice".into(), stderr: true },
                GitLine { text: "last".into(), stderr: false }
            ]
        );
    }

    #[test]
    fn no_snapshot_exposes_a_credential_at_any_byte_boundary() {
        let cases = [
            ("edge https://zz-user:o'zz-secret@host.example/repo\n", "edge https://[redacted]@host.example/repo"),
            ("remote: Auth\x1b[31morization: Basic zz-secret\r\n", "remote: Authorization: [redacted]"),
            ("=> Send header: cOoKiE: session=zz-cookie; theme=other-cookie\n", "=> Send header: cOoKiE: [redacted]"),
            ("<= Recv header: SeT-CoOkIe: sid=zz-session; Path=/; HttpOnly", "<= Recv header: SeT-CoOkIe: [redacted]"),
            ("BEARER\tzz-secret\n", "BEARER [redacted]"),
            ("Basic zz-secret", "Basic [redacted]"),
            ("{\"refresh_\u{200b}token\" : \"zz-secret with spaces\"}\n", "{\"refresh_token\" : [redacted]"),
            ("https://host/?access_token=zz-secret&ok=true\n", "https://host/?access_token= [redacted]"),
            ("private-token=zz-secret\n", "private-token= [redacted]"),
            ("--api-key 'zz-secret with quotes'\n", "--api-key [redacted]"),
        ];
        for (raw, expected) in cases {
            for stream in [Stdout, Stderr] {
                let logs = GitLogs::default();
                let id = begin(&logs, Some(1));
                for byte in raw.bytes() {
                    logs.append(id, stream, &[byte]);
                    for line in &logs.snapshot("A", false)[0].lines {
                        assert!(!line.text.contains("zz-"), "credential prefix exposed: {}", line.text);
                    }
                }
                logs.finish(id, GitStatus::Exit(0));
                assert_eq!(logs.snapshot("A", false)[0].lines, [GitLine { text: expected.into(), stderr: stream == Stderr }]);
            }
        }
    }

    #[test]
    fn strips_terminal_sequences_per_pipe_and_reassembles_utf8() {
        let logs = GitLogs::default();
        let id = begin(&logs, None);
        for b in "before\x1b[36m한글\x1b(0\x1b]8;;https://ignore.invalid/ќhidden\x1b\\-after\u{009b}0m!\x00\n".bytes() {
            logs.append(id, Stdout, &[b]);
            if b == b']' {
                logs.append(id, Stderr, b"different pipe\n");
            }
        }
        assert_eq!(
            logs.snapshot("A", true)[0].lines,
            [GitLine { text: "before한글-after!".into(), stderr: false }, GitLine { text: "different pipe".into(), stderr: true }]
        );
    }

    #[test]
    fn snapshot_copy_projection_has_no_raw_secrets_or_redundant_cwd() {
        let logs = GitLogs::default();
        let cmd = Cmd::new("/usr/bin/git")
            .args(["-c", "color.ui=always", "-C", "/some path", "push", "https://zz-user:zz-url@host/repo"])
            .env("MY_ENV", "zz-env")
            .stdin("zz-stdin");
        let id = logs.begin(scope(&["A"], Some(1)), &cmd);
        logs.append(id, Stderr, b"Proxy-Authorization: Bearer zz-out\n");
        logs.finish(id, GitStatus::Failed("password=zz-error".into()));
        let run = logs.snapshot("A", false).remove(0);
        assert_eq!(run.run.command, "/usr/bin/git -c color.ui=always push https://[redacted]@host/repo");
        assert_eq!(run.run.cwd, "/tmp/tree");
        assert_eq!(run.run.status, GitStatus::Failed("password= [redacted]".into()));
        let copied = serde_json::json!({"command": run.run.command, "cwd": run.run.cwd, "repo": run.run.repo, "status": format!("{:?}", run.run.status), "lines": run.lines.into_iter().map(|line| line.text).collect::<Vec<_>>()});
        let serialized = copied.to_string();
        assert!(!serialized.contains("zz-"), "{serialized}");
        assert!(!serialized.contains("MY_ENV"), "{serialized}");
        assert_eq!(command_summary(&Cmd::new("git").args(["log", "-C", "/file"])).0, "git log -C /file");
        assert_eq!(command_summary(&Cmd::new("git").args(["-C", "relative", "-C", "/path", "log"])).0, "git -C relative log");
    }

    #[test]
    fn private_runs_suppress_both_pipes_and_failure_details() {
        let logs = GitLogs::default();
        let id = logs.begin_run(scope(&["A"], Some(1)), ("safe label".into(), false), true, false, None);
        let changes = logs.changes();
        assert_eq!(changes.try_recv(), Ok(()));
        logs.append(id, Stdout, b"private stdout");
        logs.append(id, Stderr, b"private stderr");
        assert!(changes.try_recv().is_err());
        logs.finish(id, GitStatus::Failed("private error".into()));
        let run = logs.snapshot("A", false).remove(0);
        assert_eq!(run.run.command, "safe label");
        assert_eq!(run.run.status, GitStatus::Failed("Command failed".into()));
        assert!(run.lines.is_empty());
    }

    #[test]
    fn bounds_bytes_and_rows_and_keeps_recent_lines_and_action_history() {
        let logs = GitLogs::default();
        let action = begin(&logs, Some(7));
        let active = begin(&logs, Some(8));
        let oversized = format!("https://{}@host", "secret".repeat(MAX_LINE_BYTES));
        logs.append(action, Stdout, oversized.as_bytes());
        assert_eq!(logs.snapshot("A", false)[0].lines[0].text, CUT);
        logs.append(action, Stdout, b"\n");
        for line in ["\n".repeat(MAX_ROWS + 5), format!("{}\n", "a".repeat(MAX_LINE_BYTES)).repeat(MAX_ROWS)] {
            logs.append(action, Stdout, line.as_bytes());
            let run = logs.snapshot("A", false).remove(0);
            assert!(run.truncated);
            assert!(run.lines.len() <= MAX_ROWS);
            assert!(run.lines.iter().map(|line| line.text.len()).sum::<usize>() <= MAX_OUTPUT_BYTES);
        }
        logs.append(action, Stderr, b"tail");
        logs.finish(action, GitStatus::Exit(0));
        for _ in 0..MAX_RUNS * 2 {
            let id = begin(&logs, None);
            logs.finish(id, GitStatus::Exit(0));
        }
        let runs = logs.snapshot("A", true);
        assert_eq!(runs.len(), MAX_RUNS);
        assert_eq!(runs[0].run.id, action);
        assert_eq!(runs[0].lines.last().unwrap().text, "tail");
        assert_eq!(runs[1].run.id, active);
        assert_eq!(runs[1].run.status, GitStatus::Running);
    }
}
