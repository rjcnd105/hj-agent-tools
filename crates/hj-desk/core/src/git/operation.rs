//! In-progress Git state belongs to one checkout, including a detached rebase.
use super::{git, read};
use crate::run::Runner;
use anyhow::{Result, bail, ensure};
use std::{
    fs,
    path::{Path, PathBuf},
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Kind {
    Merge { heads: String },
    Rebase { branch: String, position: Option<(usize, usize)>, onto: String, original: String, stopped: String },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Operation {
    pub kind: Kind,
    pub conflicts: Vec<String>,
    head: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Finish {
    Continue,
    Abort,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IndexEdit {
    Stage(Option<String>),
    Unstage(Option<String>),
    MarkResolved(String),
    Resolve(crate::diff::Resolution),
    TakeOurs(String),
    TakeTheirs(String),
}

fn metadata(dir: &Path) -> Result<PathBuf> {
    let link = dir.join(".git");
    if !link.is_file() {
        return Ok(link);
    }
    let text = fs::read_to_string(link)?;
    Ok(dir.join(text.strip_prefix("gitdir: ").ok_or_else(|| anyhow::anyhow!("Invalid Git directory link"))?.trim_end_matches(['\r', '\n'])))
}

fn marker(path: &Path, file: &str) -> Result<String> {
    Ok(fs::read_to_string(path.join(file))?.trim_end().to_owned())
}

pub(crate) fn in_progress(dir: &Path) -> Result<Option<Kind>> {
    let root = metadata(dir)?;
    for (folder, index, limit) in [("rebase-merge", "msgnum", "end"), ("rebase-apply", "next", "last")] {
        let state = root.join(folder);
        if !state.is_dir() || state.join("applying").exists() {
            continue;
        }
        let number = |file| marker(&state, file).ok()?.parse::<usize>().ok();
        let position = number(index).zip(number(limit)).filter(|(n, end)| *n > 0 && n <= end);
        let branch = marker(&state, "head-name")?;
        return Ok(Some(Kind::Rebase {
            branch: branch.strip_prefix("refs/heads/").unwrap_or(&branch).to_owned(),
            position,
            onto: marker(&state, "onto")?,
            original: marker(&state, "orig-head")?,
            stopped: marker(&state, "stopped-sha").or_else(|_| marker(&state, "original-commit")).unwrap_or_default(),
        }));
    }
    if root.join("MERGE_HEAD").try_exists()? {
        return Ok(Some(Kind::Merge { heads: marker(&root, "MERGE_HEAD")? }));
    }
    Ok(None)
}

pub(crate) fn unmerged_entries(runner: &dyn Runner, dir: &Path, path: Option<&str>) -> Result<String> {
    runner.run(&read(dir).args(["--literal-pathspecs", "ls-files", "--unmerged", "-z", "--"]).args(path))?.ok()
}

fn unmerged(runner: &dyn Runner, dir: &Path, path: Option<&str>) -> Result<Vec<String>> {
    let entries = unmerged_entries(runner, dir, path)?;
    let mut files: Vec<_> = entries.split_terminator('\0').filter_map(|line| line.split_once('\t').map(|(_, p)| p.to_owned())).collect();
    files.dedup();
    Ok(files)
}

impl Kind {
    pub fn name(&self) -> &'static str {
        match self {
            Self::Merge { .. } => "merge",
            Self::Rebase { .. } => "rebase",
        }
    }
}

impl Operation {
    pub fn read(runner: &dyn Runner, dir: &Path) -> Result<Option<Self>> {
        let Some(kind) = in_progress(dir)? else { return Ok(None) };
        let head = runner.run(&read(dir).args(["rev-parse", "--verify", "HEAD"]))?.ok()?.trim_end().to_owned();
        Ok(Some(Self { kind, head, conflicts: unmerged(runner, dir, None)? }))
    }

    pub fn title(&self) -> String {
        match &self.kind {
            Kind::Merge { .. } => "Merge in progress".to_owned(),
            Kind::Rebase { branch, position, .. } => match position {
                Some((step, total)) => format!("Rebase {step}/{total} · {branch}"),
                None => format!("Rebase in progress · {branch}"),
            },
        }
    }

    pub fn sides(&self) -> (&'static str, &'static str) {
        match self.kind {
            Kind::Merge { .. } => ("checked-out branch", "branch being merged"),
            Kind::Rebase { .. } => ("new base plus earlier commits", "commit being replayed"),
        }
    }

    pub(crate) fn finish(&self, runner: &dyn Runner, dir: &Path, how: Finish) -> Result<()> {
        ensure!(Self::read(runner, dir)?.as_ref() == Some(self), "The {} changed. Check its current progress first.", self.kind.name());
        let flag = match how {
            Finish::Abort => "--abort",
            Finish::Continue => {
                ensure!(self.conflicts.is_empty(), "Resolve all conflicts before continuing");
                "--continue"
            }
        };
        runner.run_action(&git(dir).args([self.kind.name(), flag]))?.ok()?;
        Ok(())
    }
}

impl IndexEdit {
    pub(crate) fn describe(&self) -> String {
        match self {
            Self::Stage(path) => format!("Stage {}", path.as_deref().unwrap_or("all changes")),
            Self::Unstage(path) => format!("Unstage {}", path.as_deref().unwrap_or("all changes")),
            Self::MarkResolved(path) => format!("Mark {path} resolved"),
            Self::Resolve(file) => format!("Save and stage {}", file.path()),
            Self::TakeOurs(path) => format!("Use ours for {path}"),
            Self::TakeTheirs(path) => format!("Use theirs for {path}"),
        }
    }

    pub(crate) fn apply(&self, runner: &dyn Runner, dir: &Path) -> Result<()> {
        let cmd = || git(dir).env("GIT_LITERAL_PATHSPECS", "1");
        match self {
            Self::Stage(file) | Self::Unstage(file) => {
                ensure!(unmerged(runner, dir, file.as_deref())?.is_empty(), "Resolve conflicted files individually first");
                let change = if matches!(self, Self::Stage(_)) { cmd().args(["add", "--all"]) } else { cmd().args(["reset", "--quiet"]) };
                runner.run_action(&change.args(["--", file.as_deref().unwrap_or(".")]))?.ok()?;
            }
            Self::Resolve(file) => {
                file.save(runner, dir)?;
                Self::MarkResolved(file.path().to_owned()).apply(runner, dir)?;
            }
            Self::MarkResolved(path) | Self::TakeOurs(path) | Self::TakeTheirs(path) => {
                ensure!(unmerged(runner, dir, Some(path))? == [path.as_str()], "{path} is no longer conflicted");
                if matches!(self, Self::MarkResolved(_)) {
                    let check = runner.run(&cmd().env("LC_ALL", "C").args(["--no-optional-locks", "diff", "--check", "--", path]))?;
                    if check.stdout.contains("leftover conflict marker") {
                        bail!("{path} still has conflict markers. Edit the file before marking it resolved.");
                    }
                    // Status 2 also covers ordinary whitespace warnings, which are not conflicts.
                    if check.code != 2 {
                        check.ok()?;
                    }
                } else {
                    let flag = if matches!(self, Self::TakeOurs(_)) { "--ours" } else { "--theirs" };
                    runner.run_action(&cmd().args(["checkout", flag, "--", path]))?.ok()?;
                }
                runner.run_action(&cmd().args(["add", "--", path]))?.ok()?;
            }
        }
        Ok(())
    }
}
