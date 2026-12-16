//! External commands as data. Every side effect the desk has outside its own
//! process is a `Cmd`, so a plan can be read, tested and shown before it runs.

use anyhow::{Result, bail};
use smol::io::{AsyncBufReadExt as _, AsyncReadExt as _, AsyncWriteExt as _, BufReader};
use smol::stream::{self, Stream, StreamExt as _};
use std::io::{self, Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::process::{Child, Command, Stdio};
use std::time::Duration;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cmd {
    pub program: String,
    pub args: Vec<String>,
    pub cwd: Option<PathBuf>,
    pub stdin: Option<String>,
    /// Variables set for this command on top of what the runner gives it.
    pub env: Vec<(String, String)>,
    /// Start from an empty environment instead of the app's own.
    pub clean_env: bool,
    display_as: Option<String>,
    private_output: bool,
}

impl Cmd {
    pub fn new(program: impl Into<String>) -> Self {
        Self { program: program.into(), args: Vec::new(), cwd: None, stdin: None, env: Vec::new(), clean_env: false, display_as: None, private_output: false }
    }

    pub fn arg(mut self, arg: impl Into<String>) -> Self {
        self.args.push(arg.into());
        self
    }

    pub fn args<I, S>(mut self, args: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.args.extend(args.into_iter().map(Into::into));
        self
    }

    pub fn cwd(mut self, cwd: impl AsRef<Path>) -> Self {
        self.cwd = Some(cwd.as_ref().to_owned());
        self
    }

    pub fn stdin(mut self, text: impl Into<String>) -> Self {
        self.stdin = Some(text.into());
        self
    }

    pub fn env(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.env.push((name.into(), value.into()));
        self
    }

    /// Keep the runner's defaults and this command's `env`, but do not inherit the app's environment.
    pub fn clean_env(mut self) -> Self {
        self.clean_env = true;
        self
    }

    /// Program and arguments as one list, for display and for tests.
    pub fn argv(&self) -> Vec<&str> {
        std::iter::once(self.program.as_str()).chain(self.args.iter().map(String::as_str)).collect()
    }

    pub(crate) fn display_as(mut self, label: impl Into<String>) -> Self {
        self.display_as = Some(label.into());
        self
    }

    /// Both the argument list and the output may contain the same private text.
    pub(crate) fn private_output(mut self) -> Self {
        self.private_output = true;
        self
    }

    /// Whether arguments and output must be kept out of recordings.
    pub fn is_private(&self) -> bool {
        self.private_output
    }

    pub(crate) fn run_for_report(&self, runner: &dyn Runner) -> Result<String> {
        let result = runner.run_action(self).and_then(Output::ok);
        if self.is_private() { result.map(|_| String::new()).map_err(|_| anyhow::anyhow!("Could not {}", self.display())) } else { result }
    }

    /// The explicit display label, without formatting arguments or environment values.
    pub fn display_label(&self) -> Option<&str> {
        self.display_as.as_deref()
    }

    /// One line a person can read, with private arguments omitted when a label is set.
    pub fn display(&self) -> String {
        if let Some(label) = self.display_label() {
            return label.to_owned();
        }
        let quote = |part: &str| {
            if !part.is_empty() && part.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_./=:@,+%".contains(&b)) {
                part.to_owned()
            } else {
                format!("'{}'", part.replace('\'', "'\\''"))
            }
        };
        let env = self.env.iter().filter(|(name, _)| name != "GIT_TRACE2_EVENT").map(|(name, value)| format!("{name}={}", quote(value)));
        env.chain(self.argv().into_iter().map(quote)).collect::<Vec<_>>().join(" ")
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Output {
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
}

impl Output {
    /// The standard output of a command that succeeded, else its error text.
    pub fn ok(self) -> Result<String> {
        if self.code == 0 {
            return Ok(self.stdout);
        }
        let text = if self.stderr.trim().is_empty() { self.stdout.trim() } else { self.stderr.trim() };
        bail!("{text} (exit {})", self.code)
    }
}

/// A command whose output stays open, yielding one record per line. Dropping it stops the command.
pub type Lines = Pin<Box<dyn Stream<Item = std::io::Result<String>> + Send>>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StdoutLimit {
    Bytes(usize),
    Rows(usize),
}

#[derive(Debug)]
pub struct BoundedOutput {
    pub output: Output,
    pub cut: bool,
    /// Total stdout rows before cutting; only filled for a row limit.
    pub rows: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GitStream {
    Stdout,
    Stderr,
}

/// One cancellation signal for every command in an action. Closing the channel
/// wakes all current watchdogs and prevents later commands from starting.
#[derive(Clone)]
pub struct CancelToken {
    signal: async_channel::Sender<()>,
    stopped: async_channel::Receiver<()>,
}

impl PartialEq for CancelToken {
    fn eq(&self, other: &Self) -> bool {
        self.stopped.same_channel(&other.stopped)
    }
}

impl Eq for CancelToken {}

impl Default for CancelToken {
    fn default() -> Self {
        let (signal, stopped) = async_channel::bounded(1);
        Self { signal, stopped }
    }
}

impl CancelToken {
    pub fn cancel(&self) {
        self.signal.close();
    }

    pub fn is_cancelled(&self) -> bool {
        self.stopped.is_closed()
    }

    pub fn check(&self) -> Result<()> {
        if self.is_cancelled() {
            return Err(Cancelled.into());
        }
        Ok(())
    }
}

#[derive(Debug)]
pub struct Cancelled;

impl std::fmt::Display for Cancelled {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Cancelled")
    }
}

impl std::error::Error for Cancelled {}

pub trait Runner: Send + Sync {
    fn run(&self, cmd: &Cmd) -> Result<Output>;

    /// Run a command as part of executing a user action rather than a background read.
    fn run_action(&self, cmd: &Cmd) -> Result<Output> {
        self.run(cmd)
    }

    /// The action this runner is executing, if a person can stop it.
    fn cancellation(&self) -> Option<&CancelToken> {
        None
    }

    /// Like run_streaming, but a person controls the lifetime of this command.
    fn run_cancellable(&self, cmd: &Cmd, stop: &CancelToken, emit: &(dyn Fn(GitStream, &[u8]) + Sync)) -> Result<Output> {
        stop.check()?;
        self.run_streaming(cmd, emit)
    }

    /// Only live process runners can deliver Git Trace2 events during a command.
    /// Canned and sandbox runners should receive the original command unchanged.
    fn supports_hook_trace(&self) -> bool {
        false
    }

    /// Observe raw chunks without changing the returned output. Streams may emit
    /// concurrently; observers must return promptly and handle private output.
    /// Runners backed by canned results emit their captured output after `run`.
    fn run_streaming(&self, cmd: &Cmd, emit: &(dyn Fn(GitStream, &[u8]) + Sync)) -> Result<Output> {
        let output = self.run(cmd)?;
        if !output.stdout.is_empty() {
            emit(GitStream::Stdout, output.stdout.as_bytes());
        }
        if !output.stderr.is_empty() {
            emit(GitStream::Stderr, output.stderr.as_bytes());
        }
        Ok(output)
    }

    /// The local shell argv configured for new Herdr terminals, if known.
    fn herdr_shell(&self) -> Option<Vec<String>> {
        None
    }

    /// Keep a prefix of stdout and preserve the exit status.
    fn run_bounded(&self, cmd: &Cmd, limit: StdoutLimit) -> Result<BoundedOutput> {
        let mut output = self.run(cmd)?;
        let mut capture = Capture::new(limit);
        capture.push(std::mem::take(&mut output.stdout).as_bytes());
        Ok(capture.finish(output))
    }

    /// Observe raw chunks without changing the bounded result. Implementations may emit
    /// concurrently and beyond the stdout limit, as in `run_streaming`.
    /// The default uses `run_bounded` and reports only complete lines of a cut stdout,
    /// because a partial last line could hide a credential delimiter from the observer.
    fn run_bounded_streaming(&self, cmd: &Cmd, limit: StdoutLimit, emit: &(dyn Fn(GitStream, &[u8]) + Sync)) -> Result<BoundedOutput> {
        let bounded = self.run_bounded(cmd, limit)?;
        let stdout = &bounded.output.stdout;
        let stdout = if bounded.cut { stdout.rfind('\n').map_or("", |end| &stdout[..=end]) } else { stdout };
        if !stdout.is_empty() {
            emit(GitStream::Stdout, stdout.as_bytes());
        }
        if !bounded.output.stderr.is_empty() {
            emit(GitStream::Stderr, bounded.output.stderr.as_bytes());
        }
        Ok(bounded)
    }

    fn lines(&self, cmd: &Cmd) -> Result<Lines> {
        bail!("{} cannot stream in this runner", cmd.program)
    }

    /// Stream a finite command and surface an unsuccessful exit as the last item.
    /// Runners backed by canned results can keep implementing only `run`.
    fn checked_lines(&self, cmd: &Cmd) -> Result<Lines> {
        let output = self.run(cmd)?.ok();
        Ok(match output {
            Ok(stdout) => Box::pin(stream::iter(stdout.lines().map(|line| Ok(line.to_owned())).collect::<Vec<_>>())),
            Err(err) => Box::pin(stream::once(Err(io::Error::other(err)))),
        })
    }
}

/// Runs commands on this machine.
pub struct System;

/// Limit background reads; user-controlled actions wait for their cancellation signal.
pub(crate) const DEADLINE: Duration = Duration::from_secs(300);
const GRACE: Duration = Duration::from_secs(5);

enum Limit<'a> {
    Deadline(Duration),
    Action(&'a CancelToken),
}

impl Runner for System {
    fn supports_hook_trace(&self) -> bool {
        true
    }

    fn run(&self, cmd: &Cmd) -> Result<Output> {
        run_within(&with_login_path(cmd), DEADLINE)
    }

    fn run_streaming(&self, cmd: &Cmd, emit: &(dyn Fn(GitStream, &[u8]) + Sync)) -> Result<Output> {
        run_process(&with_login_path(cmd), Limit::Deadline(DEADLINE), GRACE, None, Some(emit))
    }

    fn run_cancellable(&self, cmd: &Cmd, stop: &CancelToken, emit: &(dyn Fn(GitStream, &[u8]) + Sync)) -> Result<Output> {
        run_process(&with_login_path(cmd), Limit::Action(stop), GRACE, None, Some(emit))
    }

    fn herdr_shell(&self) -> Option<Vec<String>> {
        let core_home = std::env::var_os("HERDR_CORE_HOME");
        let home = std::env::var_os("HOME");
        read_herdr_shell(core_home.as_deref().map(Path::new), home.as_deref().map(Path::new))
    }

    fn run_bounded(&self, cmd: &Cmd, limit: StdoutLimit) -> Result<BoundedOutput> {
        run_bounded_process(&with_login_path(cmd), limit, None)
    }

    fn run_bounded_streaming(&self, cmd: &Cmd, limit: StdoutLimit, emit: &(dyn Fn(GitStream, &[u8]) + Sync)) -> Result<BoundedOutput> {
        run_bounded_process(&with_login_path(cmd), limit, Some(emit))
    }

    fn lines(&self, cmd: &Cmd) -> Result<Lines> {
        let mut child = line_command(cmd).stderr(Stdio::null()).spawn().map_err(|err| anyhow::anyhow!("could not start {}: {err}", cmd.program))?;
        let lines = BufReader::new(child.stdout.take().expect("piped stdout")).lines();
        Ok(Box::pin(stream::unfold((lines, child), |(mut lines, child)| async move { lines.next().await.map(|line| (line, (lines, child))) })))
    }

    fn checked_lines(&self, cmd: &Cmd) -> Result<Lines> {
        let mut command = line_command(cmd);
        if cmd.stdin.is_some() {
            command.stdin(Stdio::piped());
        }
        let mut child = command.stderr(Stdio::piped()).spawn().map_err(|err| anyhow::anyhow!("could not start {}: {err}", cmd.program))?;
        let stdout = BufReader::new(child.stdout.take().expect("piped stdout"));
        let input = cmd.stdin.clone().zip(child.stdin.take()).map(|(text, mut stdin)| smol::spawn(async move { stdin.write_all(text.as_bytes()).await }));
        let mut stderr = child.stderr.take().expect("piped stderr");
        // Drain concurrently so the child can still write to stdout if stderr fills up.
        let stderr = smol::spawn(async move {
            let mut bytes = Vec::new();
            stderr.read_to_end(&mut bytes).await?;
            Ok::<_, io::Error>(bytes)
        });
        Ok(Box::pin(stream::unfold(Some((stdout, child, stderr, input, Vec::new())), |state| async move {
            let (mut stdout, mut child, stderr, input, mut line) = state?;
            line.clear();
            match stdout.read_until(b'\n', &mut line).await {
                Ok(0) => {
                    let exit = async {
                        let status = child.status().await?;
                        let stderr = stderr.await?;
                        Output { code: status.code().unwrap_or(-1), stdout: String::new(), stderr: String::from_utf8_lossy(&stderr).into_owned() }
                            .ok()
                            .map_err(io::Error::other)?;
                        if let Some(input) = input {
                            input.await?;
                        }
                        Ok::<_, io::Error>(())
                    }
                    .await;
                    exit.err().map(|err| (Err(err), None))
                }
                Ok(_) => {
                    if line.last() == Some(&b'\n') {
                        line.pop();
                        if line.last() == Some(&b'\r') {
                            line.pop();
                        }
                    }
                    let row = String::from_utf8_lossy(&line).into_owned();
                    Some((Ok(row), Some((stdout, child, stderr, input, line))))
                }
                Err(err) => Some((Err(err), None)),
            }
        })))
    }
}

fn read_herdr_shell(core_home: Option<&Path>, home: Option<&Path>) -> Option<Vec<String>> {
    let config = match core_home.filter(|dir| !dir.as_os_str().is_empty()) {
        Some(dir) => dir.join("config.toml"),
        None => home?.join(".config/herdr-core/config.toml"),
    };
    parse_herdr_shell(&std::fs::read_to_string(config).ok()?)
}

fn parse_herdr_shell(text: &str) -> Option<Vec<String>> {
    #[derive(serde::Deserialize)]
    #[serde(untagged)]
    enum Shell {
        Argv(Vec<String>),
        Program(String),
    }
    #[derive(serde::Deserialize)]
    struct Settings {
        shell: Option<Shell>,
    }
    let argv = match toml::from_str::<Settings>(text).ok()?.shell? {
        Shell::Argv(argv) => argv,
        Shell::Program(program) => vec![program],
    };
    (argv.first().is_some_and(|program| !program.trim().is_empty()) && !argv.iter().any(|arg| arg.contains('\0'))).then_some(argv)
}

fn line_command(cmd: &Cmd) -> smol::process::Command {
    let mut command = smol::process::Command::new(&cmd.program);
    command.args(&cmd.args).stdin(Stdio::null()).stdout(Stdio::piped()).kill_on_drop(true).reap_on_drop(true);
    if cmd.clean_env {
        command.env_clear();
    }
    if let Some(path) = login_path() {
        command.env("PATH", path);
    }
    command.envs(cmd.env.iter().map(|(name, value)| (name, value)));
    if let Some(cwd) = &cmd.cwd {
        command.current_dir(cwd);
    }
    command
}

static WANT_LOGIN_PATH: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static LOGIN_PATH: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();

/// Makes every command find programs on the PATH the user's login shell sets.
/// An app that launchd starts (from Finder, the Dock, Spotlight or Raycast) gets
/// only `/usr/bin:/bin:/usr/sbin:/sbin`, where `gh`, `hc`, `wt` and `acli` are not.
/// The shell is read on a thread of its own, since an interactive one can take a
/// second; a command that starts before it answers waits for it.
pub fn adopt_login_path() {
    WANT_LOGIN_PATH.store(true, std::sync::atomic::Ordering::SeqCst);
    std::thread::spawn(login_path);
}

fn login_path() -> Option<&'static str> {
    if !WANT_LOGIN_PATH.load(std::sync::atomic::Ordering::SeqCst) {
        return None;
    }
    LOGIN_PATH
        .get_or_init(|| {
            let shell = std::env::var("SHELL").ok().filter(|shell| !shell.is_empty()).unwrap_or_else(|| "/bin/zsh".into());
            // Interactive too, because tools such as mise add their folders only in an interactive shell's rc file.
            let probe = Cmd::new(shell).args(["-l", "-i", "-c", &format!("echo {PATH_MARK}; /usr/bin/printenv PATH")]);
            path_after_mark(&run_within(&probe, Duration::from_secs(10)).ok()?.stdout)
        })
        .as_deref()
}

fn with_login_path(cmd: &Cmd) -> std::borrow::Cow<'_, Cmd> {
    let Some(path) = login_path() else { return std::borrow::Cow::Borrowed(cmd) };
    // First, so a command that sets its own PATH keeps it.
    let mut cmd = cmd.clone();
    cmd.env.insert(0, ("PATH".into(), path.to_owned()));
    std::borrow::Cow::Owned(cmd)
}

const PATH_MARK: &str = "__HJ_DESK_PATH__";

/// The line after the mark: whatever an rc file prints comes before it.
fn path_after_mark(stdout: &str) -> Option<String> {
    let (_, after) = stdout.rsplit_once(&format!("{PATH_MARK}\n"))?;
    let path = after.lines().next()?.trim();
    path.contains('/').then(|| path.to_owned())
}

fn run_within(cmd: &Cmd, deadline: Duration) -> Result<Output> {
    run_process(cmd, Limit::Deadline(deadline), GRACE, None, None)
}

type ChunkObserver<'a> = dyn Fn(GitStream, &[u8]) + Sync + 'a;

fn run_bounded_process(cmd: &Cmd, limit: StdoutLimit, emit: Option<&ChunkObserver<'_>>) -> Result<BoundedOutput> {
    let mut capture = Capture::new(limit);
    let output = run_process(cmd, Limit::Deadline(DEADLINE), GRACE, Some(&mut capture), emit)?;
    Ok(capture.finish(output))
}

fn signal_group(group: u32, signal: &str) -> bool {
    Command::new("/bin/kill").args([signal, "--", &format!("-{group}")]).stderr(Stdio::null()).status().is_ok_and(|status| status.success())
}

fn watchdog(group: u32, limit: &Limit<'_>, grace: Duration, finished: async_channel::Receiver<()>) -> bool {
    let done = || async {
        let _ = finished.recv().await;
        false
    };
    let stop = async {
        match limit {
            Limit::Deadline(after) => {
                smol::Timer::after(*after).await;
            }
            Limit::Action(token) => {
                let _ = token.stopped.recv().await;
            }
        }
        true
    };
    if !smol::block_on(smol::future::or(done(), stop)) {
        return false;
    }
    // Git removes index.lock on TERM. A hook can outlive Git even after
    // closing both pipes, so the leader's exit alone does not end the grace.
    if signal_group(group, "-TERM") {
        let until = std::time::Instant::now() + grace;
        let grace_expired = smol::block_on(smol::future::or(done(), async {
            smol::Timer::at(until).await;
            true
        }));
        // The last descendant may still be exiting when the pipes close.
        while !grace_expired && std::time::Instant::now() < until {
            if !signal_group(group, "-0") {
                return true;
            }
            std::thread::sleep(Duration::from_millis(50).min(until.saturating_duration_since(std::time::Instant::now())));
        }
        signal_group(group, "-KILL");
    }
    true
}

fn run_process(cmd: &Cmd, limit: Limit<'_>, grace: Duration, capture: Option<&mut Capture>, emit: Option<&ChunkObserver<'_>>) -> Result<Output> {
    use std::os::unix::process::CommandExt;
    if let Limit::Action(token) = limit {
        token.check()?;
    }
    let mut command = Command::new(&cmd.program);
    command.args(&cmd.args).stdout(Stdio::piped()).stderr(Stdio::piped());
    if cmd.clean_env {
        command.env_clear();
    }
    // Git must never stop to ask on a terminal the desk does not have.
    command.env("GIT_TERMINAL_PROMPT", "0").env("GIT_EDITOR", "true");
    command.envs(cmd.env.iter().map(|(name, value)| (name, value)));
    // Its own group, so stopping it also stops what it started (git's ssh).
    command.process_group(0);
    if let Some(cwd) = &cmd.cwd {
        command.current_dir(cwd);
    }
    command.stdin(if cmd.stdin.is_some() { Stdio::piped() } else { Stdio::null() });
    let child = command.spawn().map_err(|err| anyhow::anyhow!("could not start {}: {err}", cmd.program))?;
    let group = child.id();
    let out = std::thread::scope(|threads| -> Result<_> {
        let (finished, wait) = async_channel::bounded(1);
        let monitor = threads.spawn(|| watchdog(group, &limit, grace, wait));
        let out = if capture.is_some() || emit.is_some() || cmd.stdin.is_some() {
            collect_pipes(child, cmd.stdin.as_deref(), capture, emit)
        } else {
            child.wait_with_output()
        };
        drop(finished);
        if monitor.join().expect("command watchdog") {
            match limit {
                Limit::Action(_) => return Err(Cancelled.into()),
                Limit::Deadline(deadline) => bail!("{} did not finish within {} seconds and was stopped", cmd.display(), deadline.as_secs_f32()),
            }
        }
        Ok(out?)
    })?;
    Ok(Output {
        code: out.status.code().unwrap_or(-1),
        stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
    })
}

/// Drain both pipes while writing stdin. A child can fill either pipe before reading input.
fn collect_pipes(
    mut child: Child,
    input: Option<&str>,
    mut capture: Option<&mut Capture>,
    emit: Option<&ChunkObserver<'_>>,
) -> io::Result<std::process::Output> {
    let stdout = child.stdout.take().expect("piped stdout");
    let mut stderr = child.stderr.take().expect("piped stderr");
    let stdin = child.stdin.take();
    std::thread::scope(|threads| {
        let stderr = threads.spawn(move || {
            let mut bytes = Vec::new();
            if let Some(emit) = emit {
                read_chunks(stderr, |chunk| {
                    bytes.extend_from_slice(chunk);
                    emit(GitStream::Stderr, chunk);
                })?;
            } else {
                stderr.read_to_end(&mut bytes)?;
            }
            Ok::<_, io::Error>(bytes)
        });
        let stdin = input.zip(stdin).map(|(input, mut stdin)| threads.spawn(move || stdin.write_all(input.as_bytes())));
        let mut bytes = Vec::new();
        let read = read_chunks(stdout, |chunk| {
            if let Some(capture) = &mut capture {
                capture.push(chunk);
            } else {
                bytes.extend_from_slice(chunk);
            }
            if let Some(emit) = emit {
                emit(GitStream::Stdout, chunk);
            }
        });
        let status = child.wait()?;
        let stderr = stderr.join().expect("stderr reader")?;
        if let Some(stdin) = stdin {
            stdin.join().expect("stdin writer")?;
        }
        read?;
        Ok(std::process::Output { status, stdout: bytes, stderr })
    })
}

fn read_chunks(mut pipe: impl io::Read, mut consume: impl FnMut(&[u8])) -> io::Result<()> {
    let mut buf = [0_u8; 8192];
    loop {
        match pipe.read(&mut buf) {
            Ok(0) => return Ok(()),
            Ok(read) => consume(&buf[..read]),
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(err),
        }
    }
}

struct Capture {
    limit: StdoutLimit,
    bytes: Vec<u8>,
    newlines: usize,
    partial: bool,
    cut: bool,
}

impl Capture {
    fn new(limit: StdoutLimit) -> Self {
        Self { limit, bytes: Vec::new(), newlines: 0, partial: false, cut: false }
    }

    fn push(&mut self, chunk: &[u8]) {
        let keep = match self.limit {
            StdoutLimit::Bytes(max) => max.saturating_sub(self.bytes.len()).min(chunk.len()),
            StdoutLimit::Rows(max) => {
                let mut keep = if self.newlines >= max { 0 } else { chunk.len() };
                for (index, byte) in chunk.iter().enumerate() {
                    if *byte == b'\n' {
                        self.newlines += 1;
                        if self.newlines == max {
                            keep = index + 1;
                        }
                    }
                }
                if let Some(last) = chunk.last() {
                    self.partial = *last != b'\n';
                }
                keep
            }
        };
        self.cut |= keep < chunk.len();
        self.bytes.extend_from_slice(&chunk[..keep]);
    }

    fn finish(self, mut output: Output) -> BoundedOutput {
        output.stdout = String::from_utf8(self.bytes).unwrap_or_else(|err| String::from_utf8_lossy(err.as_bytes()).into_owned());
        let mut cut = self.cut;
        if let StdoutLimit::Bytes(max) = self.limit
            && output.stdout.len() > max
        {
            output.stdout.truncate(output.stdout.floor_char_boundary(max));
            cut = true;
        }
        output.stdout.shrink_to_fit();
        BoundedOutput { output, cut, rows: self.newlines + usize::from(self.partial) }
    }
}

#[cfg(test)]
#[path = "run_tests.rs"]
mod stop_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_quotes_only_what_needs_it() {
        let cmd = Cmd::new("git").args(["commit", "-m", "fix: it's done"]);
        assert_eq!(cmd.display(), r#"git commit -m 'fix: it'\''s done'"#);
    }

    #[test]
    fn system_reports_exit_code_and_output() {
        let out = System.run(&Cmd::new("sh").args(["-c", "printf hi; exit 3"])).unwrap();
        assert_eq!((out.code, out.stdout.as_str()), (3, "hi"));
        assert!(out.ok().is_err());
    }

    #[test]
    fn streaming_observes_both_partial_git_hook_streams_before_release() {
        use std::os::unix::fs::PermissionsExt as _;
        use std::time::Instant;

        let repo = tempfile::tempdir().unwrap();
        let git = |program| Cmd::new(program).cwd(repo.path()).clean_env().env("GIT_CONFIG_NOSYSTEM", "1").env("GIT_CONFIG_GLOBAL", "/dev/null");
        System.run(&git("git").args(["init", "--quiet", "--template="])).unwrap().ok().unwrap();
        let hooks = repo.path().join(".git/hooks");
        std::fs::create_dir(&hooks).unwrap();
        let hook = hooks.join("pre-commit");
        // Git routes hook stdout to stderr. FD 3 lets the hook write to the
        // commit command's stdout as well, without adding a buffering layer.
        std::fs::write(
            &hook,
            "#!/bin/sh\nprintf 'hook-out' >&3\nprintf 'hook-err' >&2\nwhile [ ! -f .git/release-hook ]; do /bin/sleep 0.02; done\nprintf '%s' '-done' >&3\nprintf '%s' '-done' >&2\n",
        )
        .unwrap();
        std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o700)).unwrap();
        let commit = git("sh").args([
            "-c",
            "exec 3>&1; exec git -c user.name=Test -c user.email=test@example.invalid -c core.hooksPath=.git/hooks commit --quiet --allow-empty -m test",
        ]);
        let (send, recv) = std::sync::mpsc::channel();
        let (before_release, output) = std::thread::scope(|threads| {
            let worker = threads.spawn(|| {
                System.run_streaming(&commit, &|stream, chunk| {
                    let _ = send.send((stream, chunk.to_vec()));
                })
            });
            let mut stdout = Vec::new();
            let mut stderr = Vec::new();
            let limit = Instant::now() + Duration::from_secs(5);
            while (stdout.len() < b"hook-out".len() || stderr.len() < b"hook-err".len())
                && let Ok((stream, chunk)) = recv.recv_timeout(limit.saturating_duration_since(Instant::now()))
            {
                match stream {
                    GitStream::Stdout => stdout.extend(chunk),
                    GitStream::Stderr => stderr.extend(chunk),
                }
            }
            // Release even if the observer emitted nothing, so the test fails
            // at the assertion rather than waiting for the command deadline.
            std::fs::write(repo.path().join(".git/release-hook"), []).unwrap();
            ((stdout, stderr), worker.join().unwrap().unwrap())
        });
        assert_eq!(before_release, (b"hook-out".to_vec(), b"hook-err".to_vec()), "observer must emit before releasing the hook: {output:?}");
        assert_eq!((output.code, output.stdout.as_str(), output.stderr.as_str()), (0, "hook-out-done", "hook-err-done"));
    }

    #[test]
    fn streaming_drains_before_stdin_is_consumed_and_preserves_raw_bytes() {
        let input = "in".repeat(512 * 1024);
        // Fill stdout before consuming stdin; serial writes and reads would deadlock.
        let cmd =
            Cmd::new("sh").args(["-c", "dd if=/dev/zero bs=4096 count=256 2>/dev/null; printf '\\377'; printf 'err\\377' >&2; cat; exit 3"]).stdin(&input);
        let stdout = std::sync::Mutex::new(Vec::new());
        let stderr = std::sync::Mutex::new(Vec::new());
        let emit = |stream, chunk: &[u8]| {
            let bytes = match stream {
                GitStream::Stdout => &stdout,
                GitStream::Stderr => &stderr,
            };
            bytes.lock().unwrap().extend_from_slice(chunk);
        };
        let output = run_process(&cmd, Limit::Deadline(Duration::from_secs(10)), GRACE, None, Some(&emit)).unwrap();
        let mut expected = vec![0; 1024 * 1024];
        expected.push(255);
        expected.extend(input.as_bytes());
        assert_eq!(stdout.into_inner().unwrap(), expected);
        assert_eq!(stderr.into_inner().unwrap(), b"err\xff");
        assert_eq!(output.code, 3);
        assert_eq!(output.stdout, String::from_utf8_lossy(&expected));
        assert_eq!(output.stderr, "err\u{fffd}");
    }

    #[test]
    fn clean_env_keeps_only_runner_defaults_and_explicit_variables() {
        let cmd = Cmd::new("/usr/bin/env").env("PATH", "/usr/bin:/bin").env("DEMO_SANDBOX", "only").clean_env();
        let output = System.run(&cmd).unwrap().ok().unwrap();
        let mut vars: Vec<_> = output.lines().collect();
        vars.sort_unstable();
        assert_eq!(vars, ["DEMO_SANDBOX=only", "GIT_EDITOR=true", "GIT_TERMINAL_PROMPT=0", "PATH=/usr/bin:/bin"]);
    }

    #[test]
    fn bounded_capture_drains_stdout_and_preserves_the_exit_status() {
        let cmd = Cmd::new("sh").args(["-c", "awk 'BEGIN { for (i=0;i<20000;i++) print \"abc\" }'; printf end; printf detail >&2; exit 3"]);
        let rows = System.run_bounded(&cmd, StdoutLimit::Rows(5)).unwrap();
        assert_eq!((rows.output.code, rows.output.stderr.as_str(), rows.rows, rows.cut), (3, "detail", 20_001, true));
        assert_eq!(rows.output.stdout, "abc\n".repeat(5));
        assert!(rows.output.stdout.capacity() <= 6 * "abc\n".len());
        let bytes = System.run_bounded(&cmd, StdoutLimit::Bytes(9)).unwrap();
        assert_eq!((bytes.output.code, bytes.output.stdout.as_str(), bytes.cut), (3, "abc\nabc\na", true));
        assert!(bytes.output.stdout.capacity() <= 9);
    }

    #[test]
    fn bounded_streaming_observes_both_pipes_before_child_can_exit() {
        use std::time::Instant;

        let dir = tempfile::tempdir().unwrap();
        let cmd = Cmd::new("/bin/sh").cwd(dir.path()).args([
            "-c",
            "printf 'first\\nbefore'; printf 'err-before' >&2; while [ ! -f release ]; do /bin/sleep 0.02; done; printf '\\nlast'; printf '%s' '-after' >&2; exit 7",
        ]);
        let (send, recv) = std::sync::mpsc::channel();
        let (before, output, after) = std::thread::scope(|threads| {
            let runner: &dyn Runner = &System;
            let worker = threads.spawn(move || {
                runner.run_bounded_streaming(&cmd, StdoutLimit::Rows(1), &|stream, chunk| {
                    let _ = send.send((stream, chunk.to_vec()));
                })
            });
            let mut stdout = Vec::new();
            let mut stderr = Vec::new();
            let deadline = Instant::now() + Duration::from_secs(5);
            while (stdout.len() < b"first\nbefore".len() || stderr.len() < b"err-before".len())
                && let Ok((stream, chunk)) = recv.recv_timeout(deadline.saturating_duration_since(Instant::now()))
            {
                match stream {
                    GitStream::Stdout => stdout.extend(chunk),
                    GitStream::Stderr => stderr.extend(chunk),
                }
            }
            // Release even on a missing observation, so the regression fails promptly.
            std::fs::write(dir.path().join("release"), []).unwrap();
            let output = worker.join().unwrap().unwrap();
            ((stdout, stderr), output, recv.try_iter().collect::<Vec<_>>())
        });
        assert_eq!(before, (b"first\nbefore".to_vec(), b"err-before".to_vec()), "both pipes must emit while the child is blocked: {output:?}");
        let (mut stdout, mut stderr) = before;
        for (stream, chunk) in after {
            match stream {
                GitStream::Stdout => stdout.extend(chunk),
                GitStream::Stderr => stderr.extend(chunk),
            }
        }
        assert_eq!(stdout, b"first\nbefore\nlast");
        assert_eq!(stderr, b"err-before-after");
        assert!(output.cut);
        assert_eq!(output.rows, 3);
        assert_eq!(output.output, Output { code: 7, stdout: "first\n".into(), stderr: "err-before-after".into() });
    }

    #[test]
    fn bounded_streaming_default_preserves_custom_capture_and_omits_a_cut_line() {
        struct Fixture(&'static str, bool);
        impl Runner for Fixture {
            fn run(&self, _: &Cmd) -> Result<Output> {
                panic!("run_bounded_streaming must delegate to the custom run_bounded");
            }

            fn run_bounded(&self, cmd: &Cmd, limit: StdoutLimit) -> Result<BoundedOutput> {
                assert_eq!(cmd.program, "fixture");
                assert_eq!(limit, StdoutLimit::Rows(7));
                Ok(BoundedOutput { output: Output { code: 3, stdout: self.0.into(), stderr: "detail".into() }, cut: self.1, rows: 17 })
            }
        }
        for (stdout, cut, safe) in
            [("ok\nhttps://unfinished", true, "ok\n"), ("https://unfinished", true, ""), ("ok\n", true, "ok\n"), ("partial", false, "partial")]
        {
            let emitted = std::sync::Mutex::new(Vec::new());
            let result = Fixture(stdout, cut)
                .run_bounded_streaming(&Cmd::new("fixture"), StdoutLimit::Rows(7), &|stream, chunk| emitted.lock().unwrap().push((stream, chunk.to_vec())))
                .unwrap();
            let mut expected = Vec::new();
            if !safe.is_empty() {
                expected.push((GitStream::Stdout, safe.as_bytes().to_vec()));
            }
            expected.push((GitStream::Stderr, b"detail".to_vec()));
            assert_eq!(emitted.into_inner().unwrap(), expected);
            assert_eq!((result.cut, result.rows), (cut, 17));
            assert_eq!(result.output, Output { code: 3, stdout: stdout.into(), stderr: "detail".into() });
        }
    }

    #[test]
    fn herdr_shell_config_reads_only_the_top_level_shell_and_preserves_argv() {
        assert_eq!(
            parse_herdr_shell("# config\nshell = [\n  '/opt/shared tools/fish', # executable\n  \"--lo\\u0067in\",\n]\n[unrelated]\nother = true\n"),
            Some(vec!["/opt/shared tools/fish".into(), "--login".into()])
        );
        assert_eq!(parse_herdr_shell("shell = '/opt/shared tools/zsh'\n"), Some(vec!["/opt/shared tools/zsh".into()]));
        for invalid in ["", "[nested]\nshell = 'fish'", "shell = []", "shell = ''", "shell = [7]", "shell = ['fish'", "shell = ['fish', '\0']"] {
            assert_eq!(parse_herdr_shell(invalid), None, "{invalid:?}");
        }
    }

    #[test]
    fn herdr_shell_config_prefers_the_override_without_reading_the_real_home() {
        let home = tempfile::tempdir().unwrap();
        let override_dir = tempfile::tempdir().unwrap();
        let default = home.path().join(".config/herdr-core");
        std::fs::create_dir_all(&default).unwrap();
        std::fs::write(default.join("config.toml"), "shell = 'zsh'\n").unwrap();
        std::fs::write(override_dir.path().join("config.toml"), "shell = ['fish', '--login']\n").unwrap();
        assert_eq!(read_herdr_shell(Some(override_dir.path()), Some(home.path())), Some(vec!["fish".into(), "--login".into()]));
        assert_eq!(read_herdr_shell(None, Some(home.path())), Some(vec!["zsh".into()]));
        assert_eq!(read_herdr_shell(Some(&default.join("missing")), Some(home.path())), None);
    }

    #[test]
    fn the_login_path_is_the_line_after_the_mark() {
        assert_eq!(path_after_mark("welcome!\n__HJ_DESK_PATH__\n/a/bin:/usr/bin\n").as_deref(), Some("/a/bin:/usr/bin"));
        assert_eq!(
            path_after_mark("echo __HJ_DESK_PATH__\n__HJ_DESK_PATH__\n/b:/usr/bin\n").as_deref(),
            Some("/b:/usr/bin"),
            "an rc file that echoes the command"
        );
        assert_eq!(path_after_mark("no mark\n/a:/b\n"), None);
        assert_eq!(path_after_mark("__HJ_DESK_PATH__\n\n"), None, "a shell that printed no PATH");
    }

    #[test]
    fn login_path_starts_without_waiting_and_reaches_the_first_command() {
        use std::os::unix::fs::PermissionsExt as _;

        const GATE: &str = "HJ_DESK_TEST_LOGIN_PATH_GATE";
        const PATH: &str = "/probe/bin:/usr/bin:/bin";
        if let Some(gate) = std::env::var_os(GATE) {
            // The isolated process leaves the login shell blocked until startup can continue.
            adopt_login_path();
            std::fs::write(gate, []).unwrap();
            let path = System.run(&Cmd::new("/usr/bin/printenv").arg("PATH")).unwrap().ok().unwrap();
            assert_eq!(path.trim(), PATH, "the first command must wait for the probe, not use the inherited PATH");
            return;
        }

        let dir = tempfile::tempdir().unwrap();
        let shell = dir.path().join("shell");
        std::fs::write(&shell, format!("#!/bin/sh\nwhile [ ! -f \"${GATE}\" ]; do /bin/sleep 0.02; done\nprintf '%s\\n' '{PATH_MARK}' '{PATH}'\n")).unwrap();
        std::fs::set_permissions(&shell, std::fs::Permissions::from_mode(0o700)).unwrap();
        // Login PATH lives in a process-wide OnceLock; isolate it from the other Runner tests.
        let output = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "run::tests::login_path_starts_without_waiting_and_reaches_the_first_command"])
            .env(GATE, dir.path().join("continue"))
            .env("SHELL", shell)
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(output.status.success() && stdout.contains("1 passed"), "isolated login-path test failed: {stdout}");
    }

    #[test]
    fn a_command_finds_its_program_on_the_path_it_is_given() {
        let out = run_within(&Cmd::new("hj-desk-no-such-program").env("PATH", "/nowhere"), Duration::from_secs(5));
        assert!(out.is_err());
        let out = run_within(&Cmd::new("printenv").arg("PATH").env("PATH", "/nowhere:/usr/bin"), Duration::from_secs(5)).unwrap();
        assert_eq!(out.stdout.trim(), "/nowhere:/usr/bin");
    }

    #[test]
    fn private_command_output_cannot_reach_an_action_report() {
        struct Echo(i32);
        impl Runner for Echo {
            fn run(&self, _: &Cmd) -> Result<Output> {
                panic!("report commands must be marked as actions");
            }

            fn run_action(&self, cmd: &Cmd) -> Result<Output> {
                assert!(cmd.is_private());
                assert_eq!(cmd.display_label(), Some("reply to t1"));
                Ok(Output { code: self.0, stdout: "private reply text".into(), stderr: "private reply text".into() })
            }
        }
        let cmd = Cmd::new("hc").args(["send", "--", "t1", "private reply text"]).display_as("reply to t1").private_output();
        assert_eq!(cmd.run_for_report(&Echo(0)).unwrap(), "");
        assert_eq!(cmd.run_for_report(&Echo(1)).unwrap_err().to_string(), "Could not reply to t1");
    }

    #[test]
    fn timeout_uses_the_display_label_without_exposing_private_arguments() {
        let cmd = Cmd::new("sh").args(["-c", "sleep 4", "private reply text"]).display_as("reply to t1");
        let err = run_within(&cmd, Duration::from_millis(100)).unwrap_err().to_string();
        assert!(err.starts_with("reply to t1 did not finish"), "{err}");
        assert!(!err.contains("private reply text"), "{err}");
    }

    #[test]
    fn a_command_past_its_deadline_is_stopped_with_what_it_started() {
        let cmd = Cmd::new("sh").args(["-c", "sleep 30 & sleep 30"]);
        let discard = |_, _: &[u8]| {};
        for emit in [None, Some(&discard as &ChunkObserver<'_>)] {
            let started = std::time::Instant::now();
            let err = run_process(&cmd, Limit::Deadline(Duration::from_millis(200)), GRACE, None, emit).unwrap_err().to_string();
            assert!(err.contains("did not finish within 0.2 seconds"), "{err}");
            assert!(started.elapsed() < Duration::from_secs(5), "the grandchild kept the pipes open");
        }
    }
}
