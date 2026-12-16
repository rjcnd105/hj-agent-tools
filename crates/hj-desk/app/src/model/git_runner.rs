//! Attribute Git activity at the runner boundary without changing command results.

use super::{
    Snapshot,
    git_logs::{GitLogs, GitStatus, RunId, RunScope},
    hook_trace::HookTrace,
};
use anyhow::Result;
use hj_desk_core::{
    config::Config,
    run::{BoundedOutput, CancelToken, Cancelled, Cmd, GitStream, Lines, Output, Runner, StdoutLimit},
};
use smol::stream::{self, StreamExt as _};
use std::{
    path::{Path, PathBuf},
    sync::{Arc, RwLock},
};

#[cfg(test)]
#[path = "git_runner_tests.rs"]
mod tests;

struct Checkout {
    path: PathBuf,
    repo: String,
    relative: String,
    desks: Arc<[String]>,
}

pub(crate) struct GitRunner {
    inner: Arc<dyn Runner>,
    pub(crate) logs: GitLogs,
    roots: Arc<[Checkout]>,
    worktrees: Arc<RwLock<Vec<Checkout>>>,
    action: Option<(String, u64, CancelToken)>,
}

impl GitRunner {
    pub(crate) fn new(inner: Arc<dyn Runner>, config: &Config, logs: GitLogs) -> Self {
        let roots = config
            .repos
            .iter()
            .map(|repo| Checkout {
                path: repo.path.clone(),
                repo: repo.id.clone(),
                relative: ".".into(),
                desks: config.desks.iter().filter(|desk| repo.in_desk(desk)).map(|desk| desk.name.clone()).collect(),
            })
            .collect();
        Self { inner, logs, roots, worktrees: Arc::default(), action: None }
    }

    pub(crate) fn for_action(&self, desk: String, job: u64) -> Self {
        Self {
            inner: self.inner.clone(),
            logs: self.logs.clone(),
            roots: self.roots.clone(),
            worktrees: self.worktrees.clone(),
            action: Some((desk, job, CancelToken::default())),
        }
    }

    pub(crate) fn update_worktrees(&self, snapshot: &Snapshot) {
        let mut worktrees = self.worktrees.write().unwrap();
        worktrees.clear();
        for root in &*self.roots {
            let Some(env) = snapshot.repo_env(&root.repo) else { continue };
            worktrees.extend(env.worktrees.iter().filter(|tree| tree.path != root.path).map(|tree| {
                let relative = root.path.parent().and_then(|parent| tree.path.strip_prefix(parent).ok()).map_or_else(
                    || tree.path.file_name().map_or_else(|| "worktree".into(), |name| format!("worktree/{}", name.to_string_lossy())),
                    |path| format!("../{}", path.display()),
                );
                Checkout { path: tree.path.clone(), repo: root.repo.clone(), relative, desks: root.desks.clone() }
            }));
        }
    }

    fn scope(&self, cmd: &Cmd, action: bool) -> Option<RunScope> {
        if cmd.program != "git" && !(action && cmd.program == "wt") {
            return None;
        }
        let path = match cmd.args.as_slice() {
            [flag, path, ..] if flag == "-C" => Some(Path::new(path)),
            _ => cmd.cwd.as_deref(),
        };
        let worktrees = self.worktrees.read().unwrap();
        let checkout = path.and_then(|path| {
            self.roots.iter().chain(worktrees.iter()).filter(|root| path.starts_with(&root.path)).max_by_key(|root| root.path.as_os_str().len())
        });
        let (desks, action) = if let Some((desk, job, _)) = self.action.as_ref().filter(|_| action) {
            (vec![desk.clone()], Some(*job))
        } else {
            (checkout?.desks.to_vec(), None)
        };
        if desks.is_empty() {
            return None;
        }
        let (repo, cwd) = checkout.map_or_else(
            || ("Git".into(), ".".into()),
            |root| {
                let suffix = path.and_then(|path| path.strip_prefix(&root.path).ok()).unwrap_or(Path::new(""));
                let cwd =
                    if suffix.as_os_str().is_empty() { root.relative.clone() } else { Path::new(&root.relative).join(suffix).to_string_lossy().into_owned() };
                (root.repo.clone(), cwd)
            },
        );
        Some(RunScope { desks, repo, cwd, action })
    }

    fn begin(&self, cmd: &Cmd, action: bool) -> Option<Recording> {
        let scope = self.scope(cmd, action)?;
        let id = match self.cancellation().filter(|_| action) {
            Some(stop) => self.logs.begin_action(scope, cmd, stop.clone()),
            None => self.logs.begin(scope, cmd),
        };
        Some(Recording { id, logs: self.logs.clone(), finished: false })
    }

    fn run_recorded(&self, cmd: &Cmd, recording: Recording, emit: &(dyn Fn(GitStream, &[u8]) + Sync), stop: Option<&CancelToken>) -> Result<Output> {
        let observe = |source, bytes: &[u8]| {
            recording.logs.append(recording.id, source, bytes);
            emit(source, bytes);
        };
        let result = match stop {
            Some(stop) => self.inner.run_cancellable(cmd, stop, &observe),
            None => self.inner.run_streaming(cmd, &observe),
        };
        recording.finish(status(result.as_ref().map(|output| output.code)));
        result
    }

    fn run_bounded_recorded(&self, cmd: &Cmd, limit: StdoutLimit, recording: Recording, emit: &(dyn Fn(GitStream, &[u8]) + Sync)) -> Result<BoundedOutput> {
        // The caller's stdout cap is independent of the bounded Git Logs capture.
        let result = self.inner.run_bounded_streaming(cmd, limit, &|source, bytes| {
            recording.logs.append(recording.id, source, bytes);
            emit(source, bytes);
        });
        recording.finish(status(result.as_ref().map(|out| out.output.code)));
        result
    }
}

fn status(result: Result<i32, &anyhow::Error>) -> GitStatus {
    // Errors from a runner can include raw argv, output and absolute paths.
    match result {
        Ok(code) => GitStatus::Exit(code),
        Err(err) if err.is::<Cancelled>() => GitStatus::Cancelled,
        Err(_) => GitStatus::Failed("Git could not finish".into()),
    }
}

struct Recording {
    logs: GitLogs,
    id: RunId,
    finished: bool,
}

impl Recording {
    fn finish(mut self, status: GitStatus) {
        self.finished = true;
        self.logs.finish(self.id, status);
    }
}

impl Drop for Recording {
    fn drop(&mut self) {
        if !self.finished {
            self.logs.finish(self.id, GitStatus::Failed("Git output was interrupted".into()));
        }
    }
}

impl Runner for GitRunner {
    fn run(&self, cmd: &Cmd) -> Result<Output> {
        self.begin(cmd, false).map_or_else(|| self.inner.run(cmd), |recording| self.run_recorded(cmd, recording, &|_, _| {}, None))
    }

    fn cancellation(&self) -> Option<&CancelToken> {
        self.action.as_ref().map(|(_, _, stop)| stop)
    }

    fn run_action(&self, cmd: &Cmd) -> Result<Output> {
        if let Some(stop) = self.cancellation() {
            stop.check()?;
        }
        if cmd.program == "sh"
            && let Some((_, seq, stop)) = &self.action
        {
            let recording = Recording { id: self.logs.track_only(*seq, stop.clone()), logs: self.logs.clone(), finished: false };
            let result = self.inner.run_cancellable(cmd, stop, &|_, _| {});
            recording.finish(status(result.as_ref().map(|output| output.code)));
            return result;
        }
        let Some(recording) = self.begin(cmd, true) else { return self.inner.run_action(cmd) };
        let trace = self.action.as_ref().filter(|_| self.supports_hook_trace()).and_then(|(_, seq, _)| HookTrace::start(cmd, &self.logs, *seq, recording.id));
        self.run_recorded(trace.as_ref().map_or(cmd, |trace| &trace.cmd), recording, &|_, _| {}, self.cancellation())
    }

    fn run_streaming(&self, cmd: &Cmd, emit: &(dyn Fn(GitStream, &[u8]) + Sync)) -> Result<Output> {
        self.begin(cmd, false).map_or_else(|| self.inner.run_streaming(cmd, emit), |recording| self.run_recorded(cmd, recording, emit, None))
    }

    fn supports_hook_trace(&self) -> bool {
        self.inner.supports_hook_trace()
    }

    fn herdr_shell(&self) -> Option<Vec<String>> {
        self.inner.herdr_shell()
    }

    fn run_bounded(&self, cmd: &Cmd, limit: StdoutLimit) -> Result<BoundedOutput> {
        match self.begin(cmd, false) {
            Some(recording) => self.run_bounded_recorded(cmd, limit, recording, &|_, _| {}),
            None => self.inner.run_bounded(cmd, limit),
        }
    }

    fn run_bounded_streaming(&self, cmd: &Cmd, limit: StdoutLimit, emit: &(dyn Fn(GitStream, &[u8]) + Sync)) -> Result<BoundedOutput> {
        match self.begin(cmd, false) {
            Some(recording) => self.run_bounded_recorded(cmd, limit, recording, emit),
            None => self.inner.run_bounded_streaming(cmd, limit, emit),
        }
    }

    fn lines(&self, cmd: &Cmd) -> Result<Lines> {
        self.inner.lines(cmd)
    }

    fn checked_lines(&self, cmd: &Cmd) -> Result<Lines> {
        let Some(recording) = self.begin(cmd, false) else { return self.inner.checked_lines(cmd) };
        let lines = match self.inner.checked_lines(cmd) {
            Ok(lines) => lines,
            Err(error) => {
                recording.finish(status(Err(&error)));
                return Err(error);
            }
        };
        Ok(Box::pin(stream::unfold((lines, Some(recording)), |(mut lines, mut recording)| async move {
            match lines.next().await {
                Some(Ok(line)) => {
                    if let Some(recording) = &recording {
                        recording.logs.append(recording.id, GitStream::Stdout, line.as_bytes());
                        recording.logs.append(recording.id, GitStream::Stdout, b"\n");
                    }
                    Some((Ok(line), (lines, recording)))
                }
                Some(Err(error)) => {
                    if let Some(recording) = recording.take() {
                        recording.finish(GitStatus::Failed("Git output was interrupted".into()));
                    }
                    Some((Err(error), (lines, None)))
                }
                None => {
                    if let Some(recording) = recording {
                        recording.finish(GitStatus::Exit(0));
                    }
                    None
                }
            }
        })))
    }
}
