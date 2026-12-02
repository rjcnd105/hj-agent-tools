//! An owner-local review record and the state changes driven by Herdr events.

use crate::git;
use crate::run::Cmd;
use crate::store;
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};

pub const MAX_RUNNING: usize = 3;
pub const PATCH_FILE: &str = "changes.patch";
pub const WORKTREE_PATCH_SCRIPT: &str = "worktree-patch.sh";
pub const RESULT_FILE: &str = "result.md";
const RECORD_VERSION: u32 = 1;

/// Stable identity: moving a Draft or a branch tip does not make a second subject.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Subject {
    pub repo: String,
    pub scope: ScopeKey,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ScopeKey {
    Draft(PathBuf),
    Commit(String),
    Branch { tip_ref: String, base_ref: String },
    Compare { old_sha: String, new: CompareHead },
    Pr(u64),
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum CompareHead {
    Commit(String),
    Worktree(PathBuf),
}

/// The resolved content the Agent reviewed, separate from its stable subject.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Revision {
    pub base_sha: Option<String>,
    pub head_sha: Option<String>,
    pub draft_digest: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Verdict {
    Ok,
    Findings,
}

pub fn parse_verdict(result: &str) -> Verdict {
    if result.lines().next() == Some("Verdict: ok") { Verdict::Ok } else { Verdict::Findings }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum State {
    Queued,
    Running { waiting: bool },
    Done { verdict: Verdict },
    Failed { reason: String },
    Cancelled,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Review {
    pub id: String,
    pub subject: Subject,
    pub revision: Revision,
    pub label: String,
    pub agent: String,
    pub folder: Option<PathBuf>,
    pub terminal: Option<String>,
    pub state: State,
    /// Seconds since the epoch, provided by the caller.
    pub queued_at: i64,
    pub started_at: Option<i64>,
    pub finished_at: Option<i64>,
    /// True for every review using a dedicated review Worktree, including when shared.
    pub owns_worktree: bool,
}

impl Review {
    pub fn queued(id: String, subject: Subject, revision: Revision, label: String, agent: String, now: i64) -> Self {
        Self {
            id,
            subject,
            revision,
            label,
            agent,
            folder: None,
            terminal: None,
            state: State::Queued,
            queued_at: now,
            started_at: None,
            finished_at: None,
            owns_worktree: false,
        }
    }

    pub fn outdated(&self, current: &Revision) -> bool {
        self.revision != *current
    }

    pub fn save(&self, state_dir: &Path) -> Result<()> {
        Ok(store::save(&record_dir(state_dir, &self.id)?, "review", RECORD_VERSION, self)?)
    }
}

/// Claim a slot before launching an Agent so parallel starts cannot exceed the cap.
pub fn next_to_start(reviews: &[Review]) -> Option<usize> {
    if reviews.iter().filter(|review| matches!(review.state, State::Running { .. })).count() >= MAX_RUNNING {
        return None;
    }
    reviews.iter().enumerate().filter(|(_, review)| review.state == State::Queued).min_by_key(|(_, review)| review.queued_at).map(|(index, _)| index)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event<'a> {
    Starting,
    TerminalAppeared(&'a str),
    Status { from: Option<&'a str>, to: Option<&'a str>, result: Option<&'a str> },
    TerminalGone { result: Option<&'a str> },
    StartFailed(&'a str),
    Cancel,
}

/// A reported stop matters only after the terminal was working.
pub fn result_edge(from: Option<&str>, to: Option<&str>) -> bool {
    from == Some("working") && matches!(to, Some("idle" | "blocked" | "done"))
}

/// Does not read the result file itself. Its caller reads it only on
/// [`result_edge`] or when the review terminal exits, and passes the contents here.
pub fn apply_event(review: &mut Review, event: Event<'_>, now: i64) {
    match (&review.state, event) {
        (State::Queued, Event::Starting) | (State::Queued, Event::TerminalAppeared(_)) => {
            review.state = State::Running { waiting: false };
            review.started_at = Some(now);
            if let Event::TerminalAppeared(address) = event {
                review.terminal = Some(address.into());
            }
        }
        (State::Running { .. }, Event::TerminalAppeared(address)) => review.terminal = Some(address.into()),
        (State::Running { .. }, Event::Status { to: Some("working"), .. }) => review.state = State::Running { waiting: false },
        (State::Running { .. }, Event::Status { from, to, result }) if result_edge(from, to) => {
            if let Some(result) = result {
                finish(review, State::Done { verdict: parse_verdict(result) }, now);
            } else {
                review.state = State::Running { waiting: true };
            }
        }
        (State::Running { .. }, Event::TerminalGone { result }) => {
            review.terminal = None;
            let state = match result {
                Some(result) => State::Done { verdict: parse_verdict(result) },
                None => State::Failed { reason: "The agent stopped without writing a review".into() },
            };
            finish(review, state, now);
        }
        (_, Event::TerminalGone { .. }) => review.terminal = None,
        (State::Queued | State::Running { .. }, Event::StartFailed(error)) => {
            let reason = error.lines().find(|line| !line.trim().is_empty()).unwrap_or("Could not start the review agent");
            finish(review, State::Failed { reason: reason.into() }, now);
        }
        (State::Queued, Event::Cancel) => finish(review, State::Cancelled, now),
        _ => {}
    }
}

fn finish(review: &mut Review, state: State, now: i64) {
    review.state = state;
    review.finished_at = Some(now);
}

fn segment(value: &str) -> bool {
    matches!(Path::new(value).components().next(), Some(Component::Normal(name)) if name == value)
}

pub fn record_dir(state_dir: &Path, id: &str) -> Result<PathBuf> {
    ensure!(segment(id), "Invalid review ID");
    Ok(state_dir.join("review").join(id))
}

pub fn load(state_dir: &Path) -> io::Result<Vec<Review>> {
    let entries = match fs::read_dir(state_dir.join("review")) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        result => result?,
    };
    let mut reviews = Vec::new();
    for entry in entries {
        let entry = entry?;
        if entry.file_type()?.is_dir()
            && let Some(record) = store::load::<Review>(&entry.path(), "review", RECORD_VERSION)
            && entry.file_name() == record.data.id.as_str()
        {
            reviews.push(record.data);
        }
    }
    // Stable order also breaks a queue tie after restart.
    reviews.sort_by(|a, b| (a.queued_at, &a.id).cmp(&(b.queued_at, &b.id)));
    Ok(reviews)
}

pub fn worktree_path(state_dir: &Path, repo_id: &str, sha: &str) -> Result<PathBuf> {
    ensure!(segment(repo_id), "Invalid Repository ID");
    ensure!(matches!(sha.len(), 40 | 64) && sha.bytes().all(|byte| byte.is_ascii_hexdigit()), "Invalid review commit SHA");
    Ok(state_dir.join("review").join(repo_id).join(&sha[..7]))
}

pub fn add_worktree_cmd(repo: &Path, state_dir: &Path, repo_id: &str, sha: &str) -> Result<Cmd> {
    let path = worktree_path(state_dir, repo_id, sha)?;
    // A normal Git checkout can still run a Repository's post-checkout hook.
    Ok(git::git(repo).args(["-c", "core.hooksPath=/dev/null", "worktree", "add", "--detach", "--"]).arg(path.to_string_lossy()).arg(sha))
}

/// The caller runs these in order after it stops the Agent, under the Repository's action lane.
pub fn remove_worktree_cmds(repo: &Path, state_dir: &Path, review: &Review, others: &[Review]) -> Vec<Cmd> {
    let Some(folder) = review.folder.as_deref() else { return Vec::new() };
    let expected = review.revision.head_sha.as_deref().and_then(|sha| worktree_path(state_dir, &review.subject.repo, sha).ok());
    if !review.owns_worktree
        || review.terminal.is_some()
        || matches!(review.state, State::Running { .. })
        || expected.as_deref() != Some(folder)
        || others.iter().any(|other| other.id != review.id && other.folder.as_deref() == Some(folder))
    {
        return Vec::new();
    }
    vec![git::git(repo).args(["worktree", "remove", "--force", "--"]).arg(folder.to_string_lossy()), git::git(repo).args(["worktree", "prune"])]
}
