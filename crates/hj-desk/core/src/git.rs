//! Reading a repository through the git CLI. Reads take no locks and write
//! nothing under `.git`, so they are safe beside an agent that is committing.

pub mod graph;
pub mod operation;

use crate::forge::ForgeRef;
use crate::run::{Cmd, DEADLINE, Lines, Runner};
use anyhow::Result;
use serde::{Deserialize, Serialize};
use smol::stream::StreamExt as _;
use std::{
    path::{Path, PathBuf},
    time::Duration,
};

pub fn git(repo: &Path) -> Cmd {
    Cmd::new("git").arg("-C").arg(repo.to_string_lossy())
}

fn read(repo: &Path) -> Cmd {
    git(repo).arg("--no-optional-locks")
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum RefKind {
    Local,
    /// A branch on a remote; `remote` is the remote's name.
    Remote {
        remote: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Branch {
    /// Short name: `feature/x` for a local branch, `origin/feature/x` for a remote one.
    pub name: String,
    pub kind: RefKind,
    pub sha: String,
    /// Short upstream name, such as `origin/feature/x`.
    pub upstream: Option<String>,
    pub ahead: u32,
    pub behind: u32,
    /// The upstream was deleted on the remote.
    pub gone: bool,
    /// The worktree that has this branch checked out.
    pub worktree: Option<PathBuf>,
    pub is_head: bool,
    pub committed_at: i64,
    pub subject: String,
}

impl Branch {
    /// The branch name without its remote: `feature/x` for `origin/feature/x`.
    pub fn bare_name(&self) -> &str {
        match &self.kind {
            RefKind::Local => &self.name,
            RefKind::Remote { remote } => self.name.strip_prefix(remote.as_str()).and_then(|rest| rest.strip_prefix('/')).unwrap_or(&self.name),
        }
    }
}

const BRANCH_FORMAT: &str =
    "%(refname)%00%(objectname)%00%(upstream:short)%00%(upstream:track,nobracket)%00%(worktreepath)%00%(HEAD)%00%(committerdate:unix)%00%(subject)";

/// The branch git refused to create because it already exists, read from git's error text.
pub fn existing_branch(error: &str) -> Option<&str> {
    let (_, rest) = error.split_once("a branch named '")?;
    let (name, rest) = rest.split_once('\'')?;
    (!name.is_empty() && rest.starts_with(" already exists")).then_some(name)
}

pub fn branches(runner: &dyn Runner, repo: &Path) -> Result<Vec<Branch>> {
    let out = runner.run(&read(repo).args(["for-each-ref", "--format", BRANCH_FORMAT, "refs/heads", "refs/remotes"]))?.ok()?;
    Ok(out.lines().filter_map(parse_branch).collect())
}

fn parse_branch(line: &str) -> Option<Branch> {
    let mut fields = line.split('\0');
    let refname = fields.next()?;
    let sha = fields.next()?.to_owned();
    let upstream = fields.next().filter(|s| !s.is_empty()).map(str::to_owned);
    let track = fields.next().unwrap_or("");
    let worktree = fields.next().filter(|s| !s.is_empty()).map(PathBuf::from);
    let is_head = fields.next() == Some("*");
    let committed_at = fields.next().and_then(|s| s.parse().ok()).unwrap_or(0);
    let subject = fields.next().unwrap_or("").to_owned();
    let (name, kind) = if let Some(name) = refname.strip_prefix("refs/heads/") {
        (name.to_owned(), RefKind::Local)
    } else {
        let name = refname.strip_prefix("refs/remotes/")?;
        let (remote, rest) = name.split_once('/')?;
        if rest == "HEAD" {
            return None;
        }
        (name.to_owned(), RefKind::Remote { remote: remote.to_owned() })
    };
    let count = |word: &str| track.split(", ").find_map(|part| part.strip_prefix(word)?.trim().parse().ok()).unwrap_or(0);
    Some(Branch { name, kind, sha, upstream, ahead: count("ahead"), behind: count("behind"), gone: track == "gone", worktree, is_head, committed_at, subject })
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Worktree {
    pub path: PathBuf,
    pub sha: String,
    /// None when the worktree is on a detached HEAD.
    pub branch: Option<String>,
    /// The repository's own checkout, which cannot be removed.
    pub is_main: bool,
    pub locked: bool,
    pub prunable: bool,
}

pub fn worktrees(runner: &dyn Runner, repo: &Path) -> Result<Vec<Worktree>> {
    let out = runner.run(&read(repo).args(["worktree", "list", "--porcelain"]))?.ok()?;
    Ok(parse_worktrees(&out))
}

fn parse_worktrees(text: &str) -> Vec<Worktree> {
    let mut list: Vec<Worktree> = Vec::new();
    for block in text.split("\n\n").filter(|b| !b.trim().is_empty()) {
        let mut tree = Worktree { path: PathBuf::new(), sha: String::new(), branch: None, is_main: list.is_empty(), locked: false, prunable: false };
        for line in block.lines() {
            let (key, value) = line.split_once(' ').unwrap_or((line, ""));
            match key {
                "worktree" => tree.path = PathBuf::from(value),
                "HEAD" => tree.sha = value.to_owned(),
                "branch" => tree.branch = Some(value.strip_prefix("refs/heads/").unwrap_or(value).to_owned()),
                "locked" => tree.locked = true,
                "prunable" => tree.prunable = true,
                _ => {}
            }
        }
        if !tree.path.as_os_str().is_empty() {
            list.push(tree);
        }
    }
    list
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Commit {
    pub sha: String,
    pub parents: Vec<String>,
    pub author: String,
    pub authored_at: i64,
    pub subject: String,
    /// Decorations: branch, remote branch and tag names pointing here.
    pub refs: Vec<String>,
}

const COMMIT_FORMAT: &str = "%H%x00%P%x00%an%x00%at%x00%s%x00%D";
const ALL_REFS: [&str; 3] = ["--branches", "--remotes", "--tags"];

/// The newest `limit` commits reachable from `revs` (all branches when empty),
/// children before parents.
pub fn log(runner: &dyn Runner, repo: &Path, revs: &[&str], limit: usize) -> Result<Vec<Commit>> {
    let mut cmd = read(repo).args(["log", "--topo-order", "--decorate=short", "--no-color"]).arg(format!("--format={COMMIT_FORMAT}")).arg(format!("-n{limit}"));
    cmd = if revs.is_empty() { cmd.args(ALL_REFS).arg("HEAD") } else { cmd.args(revs.iter().copied()) };
    read_commits(runner, cmd, false)
}

pub struct GraphCommit {
    pub commit: Commit,
    pub email: String,
}

/// A one-shot page. Long-lived consumers should use `GraphWalk` to avoid re-walking skipped commits.
pub fn graph_log(runner: &dyn Runner, repo: &Path, skip: usize, limit: usize, authors: &[String]) -> Result<Vec<GraphCommit>> {
    let cmd = graph_log_cmd(repo, authors).args(ALL_REFS).arg(format!("--skip={skip}")).arg(format!("-n{limit}"));
    Ok(read_commit_output(runner, cmd)?.lines().filter_map(parse_graph_commit).collect())
}

/// Graph always includes HEAD. Other roots are explicit except in the All scope.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GraphRoots {
    pub all_refs: bool,
    /// Full local/remote ref names and detached Worktree commit IDs from the Snapshot.
    pub revisions: Vec<String>,
}

/// One repository-wide Git walk in date order, with children before parents.
/// Dropping it kills and reaps a live child.
pub struct GraphWalk {
    lines: Option<Lines>,
    // One lookahead makes `more` accurate even when the last page is full.
    next: Option<GraphCommit>,
}

pub struct GraphPage {
    pub commits: Vec<GraphCommit>,
    pub more: bool,
}

impl GraphWalk {
    pub fn start(runner: &dyn Runner, repo: &Path, authors: &[String], roots: &GraphRoots) -> Result<Self> {
        let mut cmd = graph_log_cmd(repo, authors);
        if roots.all_refs {
            cmd = cmd.args(ALL_REFS);
        }
        if !roots.revisions.is_empty() {
            let mut input = String::new();
            for rev in &roots.revisions {
                let full_ref = (rev.starts_with("refs/heads/") || rev.starts_with("refs/remotes/")) && !rev.contains(['\r', '\n', '\0']);
                let oid = matches!(rev.len(), 40 | 64) && rev.bytes().all(|b| b.is_ascii_hexdigit());
                anyhow::ensure!(full_ref || oid, "Invalid Graph root");
                input.push_str(rev);
                input.push('\n');
            }
            // No argv growth as the number of tracked refs or Worktrees increases.
            cmd = cmd.arg("--stdin").stdin(input);
        }
        let lines = runner.checked_lines(&cmd.args(["--end-of-options", "--"]))?;
        Ok(Self { lines: Some(lines), next: None })
    }

    pub async fn page(&mut self, limit: usize) -> Result<GraphPage> {
        self.page_within(limit, DEADLINE).await
    }

    async fn page_within(&mut self, limit: usize, deadline: Duration) -> Result<GraphPage> {
        anyhow::ensure!(limit > 0, "Graph page size must be positive");
        // Bound an active read like other Git commands, not time spent between pages.
        let page = smol::future::or(self.read_page(limit), async {
            smol::Timer::after(deadline).await;
            anyhow::bail!("Git history page timed out after {deadline:?}");
        })
        .await;
        if page.is_err() {
            self.lines = None;
            self.next = None;
        }
        page
    }

    async fn read_page(&mut self, limit: usize) -> Result<GraphPage> {
        let mut commits = Vec::new();
        while commits.len() < limit {
            let next = match self.next.take() {
                Some(next) => Some(next),
                None => self.read_commit().await?,
            };
            let Some(next) = next else { break };
            commits.push(next);
        }
        self.next = self.read_commit().await?;
        Ok(GraphPage { commits, more: self.next.is_some() })
    }

    async fn read_commit(&mut self) -> Result<Option<GraphCommit>> {
        let Some(lines) = &mut self.lines else { return Ok(None) };
        while let Some(line) = lines.next().await {
            match line {
                Ok(line) => {
                    if let Some(commit) = parse_graph_commit(&line) {
                        return Ok(Some(commit));
                    }
                }
                Err(err) => {
                    self.lines = None;
                    if !unborn_history(&err.to_string()) {
                        return Err(err.into());
                    }
                    return Ok(None);
                }
            }
        }
        self.lines = None;
        Ok(None)
    }
}

fn graph_log_cmd(repo: &Path, authors: &[String]) -> Cmd {
    let mut cmd = read(repo)
        // The picker lists raw %an/%ae; --author must match the same identity.
        .args(["log", "--date-order", "--decorate=full", "--no-color", "--extended-regexp", "--no-use-mailmap"])
        // Keep unborn HEAD empty and keep refs/stash out before Git pages the walk.
        .args(["--ignore-missing", "HEAD"])
        .arg(format!("--format={COMMIT_FORMAT}%x00%ae"));
    for email in authors {
        // Git matches the complete author identity. Match its bracketed email
        // and quote ERE metacharacters rather than matching the display name.
        let mut pattern = String::from("--author=<");
        for c in email.chars() {
            if matches!(c, '.' | '[' | ']' | '\\' | '^' | '$' | '*' | '+' | '?' | '(' | ')' | '{' | '}' | '|') {
                pattern.push('\\');
            }
            pattern.push(c);
        }
        pattern.push('>');
        cmd = cmd.arg(pattern);
    }
    cmd
}

fn parse_graph_commit(line: &str) -> Option<GraphCommit> {
    let (line, email) = line.rsplit_once('\0')?;
    Some(GraphCommit { commit: parse_commit(line, true)?, email: email.to_owned() })
}

pub fn user_email(runner: &dyn Runner, repo: &Path) -> Result<Option<String>> {
    let out = runner.run(&read(repo).args(["config", "--get", "user.email"]))?;
    if out.code == 1 {
        return Ok(None);
    }
    let value = out.ok()?;
    let email = value.trim();
    Ok((!email.is_empty()).then(|| email.to_owned()))
}

/// Read only the selected commit and its complete message, not its ancestors.
pub fn commit_detail(runner: &dyn Runner, repo: &Path, sha: &str) -> Result<(Commit, String)> {
    let out = runner
        .run(&read(repo).args(["show", "--no-patch", "--decorate=short", "--no-color"]).arg(format!("--format={COMMIT_FORMAT}%x00%B")).args([sha, "--"]))?
        .ok()?;
    let fields: Vec<_> = out.splitn(7, '\0').collect();
    let [header @ .., message] = fields.as_slice() else { anyhow::bail!("Missing commit {sha}") };
    let commit = parse_commit(&header.join("\0"), false).ok_or_else(|| anyhow::anyhow!("Missing commit {sha}"))?;
    Ok((commit, message.trim_end_matches('\n').to_owned()))
}

fn read_commits(runner: &dyn Runner, cmd: Cmd, full_refs: bool) -> Result<Vec<Commit>> {
    Ok(read_commit_output(runner, cmd)?.lines().filter_map(|line| parse_commit(line, full_refs)).collect())
}

fn read_commit_output(runner: &dyn Runner, cmd: Cmd) -> Result<String> {
    let out = runner.run(&cmd.arg("--"))?;
    // A repository without commits is empty, not broken.
    if out.code != 0 && unborn_history(&out.stderr) {
        return Ok(String::new());
    }
    out.ok()
}

fn unborn_history(message: &str) -> bool {
    message.contains("does not have any commits")
}

fn parse_commit(line: &str, full_refs: bool) -> Option<Commit> {
    let mut fields = line.split('\0');
    let sha = fields.next().filter(|s| !s.is_empty())?.to_owned();
    let parents = fields.next()?.split_whitespace().map(str::to_owned).collect();
    let author = fields.next()?.to_owned();
    let authored_at = fields.next()?.parse().ok()?;
    let subject = fields.next()?.to_owned();
    let refs = fields
        .next()
        .unwrap_or("")
        .split(", ")
        .filter(|r| !r.is_empty())
        .flat_map(|r| match r.strip_prefix("HEAD -> ") {
            Some(branch) if full_refs => [Some("HEAD"), Some(branch)],
            Some(branch) => [Some(branch), None],
            None => [Some(r), None],
        })
        .flatten()
        .map(str::to_owned)
        .collect();
    Some(Commit { sha, parents, author, authored_at, subject, refs })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    Added,
    Modified,
    Deleted,
    Renamed,
    Untracked,
    Conflicted,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileStatus {
    pub path: String,
    /// What is staged for the next commit, if anything.
    pub staged: Option<Change>,
    /// What differs in the folder from what is staged, if anything.
    pub unstaged: Option<Change>,
}

pub fn status(runner: &dyn Runner, worktree: &Path) -> Result<Vec<FileStatus>> {
    let out = runner.run(&read(worktree).args(["status", "--porcelain=v1", "-z", "--untracked-files=all"]))?.ok()?;
    Ok(parse_status(&out))
}

fn parse_status(text: &str) -> Vec<FileStatus> {
    let mut files = Vec::new();
    let mut entries = text.split('\0');
    while let Some(entry) = entries.next() {
        if entry.len() < 4 {
            continue;
        }
        let (x, y) = (entry.as_bytes()[0], entry.as_bytes()[1]);
        let path = entry[3..].to_owned();
        if x == b'R' || x == b'C' {
            entries.next(); // the path it was renamed from
        }
        let conflicted = matches!((x, y), (b'U', _) | (_, b'U') | (b'A', b'A') | (b'D', b'D'));
        let change = |c: u8| match c {
            b'A' => Some(Change::Added),
            b'M' | b'T' => Some(Change::Modified),
            b'D' => Some(Change::Deleted),
            b'R' | b'C' => Some(Change::Renamed),
            b'?' => Some(Change::Untracked),
            _ => None,
        };
        files.push(if conflicted {
            FileStatus { path, staged: None, unstaged: Some(Change::Conflicted) }
        } else if x == b'?' {
            FileStatus { path, staged: None, unstaged: Some(Change::Untracked) }
        } else {
            FileStatus { path, staged: change(x), unstaged: change(y) }
        });
    }
    files
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stash {
    /// `stash@{0}`
    pub name: String,
    pub sha: String,
    pub message: String,
}

pub fn stashes(runner: &dyn Runner, repo: &Path) -> Result<Vec<Stash>> {
    let out = runner.run(&read(repo).args(["stash", "list", "--format=%gd%x00%H%x00%gs"]))?.ok()?;
    Ok(out
        .lines()
        .filter_map(|line| {
            let mut fields = line.split('\0');
            Some(Stash { name: fields.next()?.to_owned(), sha: fields.next()?.to_owned(), message: fields.next()?.to_owned() })
        })
        .collect())
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tag {
    pub name: String,
    pub sha: String,
}

pub fn tags(runner: &dyn Runner, repo: &Path) -> Result<Vec<Tag>> {
    let out = runner.run(&read(repo).args(["for-each-ref", "--format=%(refname:short)%00%(*objectname)%00%(objectname)", "refs/tags"]))?.ok()?;
    Ok(out
        .lines()
        .filter_map(|line| {
            let mut fields = line.split('\0');
            let name = fields.next()?.to_owned();
            let peeled = fields.next()?;
            let own = fields.next()?;
            Some(Tag { name, sha: if peeled.is_empty() { own } else { peeled }.to_owned() })
        })
        .collect())
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Remote {
    pub name: String,
    /// The fetch URL.
    pub url: String,
}

pub fn remotes(runner: &dyn Runner, repo: &Path) -> Result<Vec<Remote>> {
    let out = runner.run(&read(repo).args(["remote", "-v"]))?.ok()?;
    Ok(parse_remotes(&out))
}

/// The forge a folder's `origin` remote points at, when it is one this app knows.
pub fn origin_forge(runner: &dyn Runner, repo: &Path) -> Option<ForgeRef> {
    remotes(runner, repo).ok()?.into_iter().find(|remote| remote.name == "origin").and_then(|remote| ForgeRef::from_remote_url(&remote.url))
}

fn parse_remotes(text: &str) -> Vec<Remote> {
    text.lines()
        .filter(|line| line.ends_with("(fetch)"))
        .filter_map(|line| {
            let (name, rest) = line.split_once('\t')?;
            Some(Remote { name: name.to_owned(), url: rest.trim_end_matches("(fetch)").trim().to_owned() })
        })
        .collect()
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommitFile {
    pub path: String,
    pub change: Change,
}

/// The files one commit changed, against its first parent. Keep the destination of a rename.
pub fn commit_changes(runner: &dyn Runner, repo: &Path, sha: &str) -> Result<Vec<CommitFile>> {
    let out = runner
        .run(&read(repo).args(["show", "--format=", "--name-status", "-z", "--find-renames", "--first-parent", "--diff-merges=first-parent", sha, "--"]))?
        .ok()?;
    parse_commit_changes(&out)
}

fn parse_commit_changes(out: &str) -> Result<Vec<CommitFile>> {
    let mut fields = out.split_terminator('\0');
    let mut files = Vec::new();
    while let Some(status) = fields.next() {
        let (change, uses_destination) = match status.trim().as_bytes().first() {
            Some(b'A') => (Change::Added, false),
            Some(b'M' | b'T') => (Change::Modified, false),
            Some(b'D') => (Change::Deleted, false),
            Some(b'R') => (Change::Renamed, true),
            Some(b'C') => (Change::Added, true),
            _ => anyhow::bail!("Unknown commit file status: {status:?}"),
        };
        if uses_destination && fields.next().is_none() {
            anyhow::bail!("Missing source path for {status}");
        }
        let path = fields.next().filter(|path| !path.is_empty()).ok_or_else(|| anyhow::anyhow!("Missing path for {status}"))?;
        files.push(CommitFile { path: path.to_owned(), change });
    }
    Ok(files)
}

/// The paths one commit changed, against its first parent.
pub fn commit_files(runner: &dyn Runner, repo: &Path, sha: &str) -> Result<Vec<String>> {
    Ok(commit_changes(runner, repo, sha)?.into_iter().map(|file| file.path).collect())
}

/// The branch new work starts from and merges back to: the remote's default
/// branch, else `main`, `master` or `dev` if one exists.
pub fn default_branch(runner: &dyn Runner, repo: &Path) -> Result<Option<String>> {
    if let Some(name) = remote_default_branch(runner, repo)? {
        return Ok(Some(name));
    }
    Ok(local_default_branch(&branches(runner, repo)?).map(str::to_owned))
}

/// Same lookup when the caller already has the local/remote branch listing.
pub fn default_branch_with_refs(runner: &dyn Runner, repo: &Path, refs: &[Branch]) -> Result<Option<String>> {
    Ok(remote_default_branch(runner, repo)?.or_else(|| local_default_branch(refs).map(str::to_owned)))
}

fn remote_default_branch(runner: &dyn Runner, repo: &Path) -> Result<Option<String>> {
    let head = runner.run(&read(repo).args(["symbolic-ref", "--short", "refs/remotes/origin/HEAD"]))?;
    Ok(if head.code == 0 { head.stdout.trim().strip_prefix("origin/").map(str::to_owned) } else { None })
}

fn local_default_branch(refs: &[Branch]) -> Option<&'static str> {
    ["main", "master", "dev", "develop"].into_iter().find(|name| refs.iter().any(|b| b.kind == RefKind::Local && b.name == *name))
}

#[cfg(test)]
mod tests {
    #[test]
    fn existing_branch_is_read_only_from_git_refusing_to_create_it() {
        let refusal = "fatal: a branch named 'feature/ABC-1-a' already exists (exit 255)";
        assert_eq!(super::existing_branch(refusal), Some("feature/ABC-1-a"));
        for other in ["fatal: 'x' is already checked out at '/w'", "fatal: a branch named 'x' not found", "fatal: a branch named '' already exists"] {
            assert_eq!(super::existing_branch(other), None, "{other}");
        }
    }

    use super::*;

    #[test]
    fn parses_branches_with_tracking_and_worktree() {
        let local = parse_branch("refs/heads/feature/ABC-1-x\0abc\0origin/feature/ABC-1-x\0ahead 2, behind 1\0/w/x\0*\x00170\0subject").unwrap();
        assert_eq!((local.ahead, local.behind, local.is_head), (2, 1, true));
        assert_eq!(local.worktree.as_deref(), Some(Path::new("/w/x")));
        let remote = parse_branch("refs/remotes/origin/feature/a\0abc\0\0\0\0 \x00170\0s").unwrap();
        assert_eq!(remote.bare_name(), "feature/a");
        assert!(parse_branch("refs/remotes/origin/HEAD\0abc\0\0\0\0 \x00170\0s").is_none());
        assert!(parse_branch("refs/heads/old\0abc\0origin/old\0gone\0\0 \x00170\0s").unwrap().gone);
    }

    #[test]
    fn parses_worktree_listing() {
        let trees = parse_worktrees("worktree /r\nHEAD aaa\nbranch refs/heads/main\n\nworktree /w/x\nHEAD bbb\ndetached\nlocked\n\n");
        assert_eq!(trees.len(), 2);
        assert!(trees[0].is_main && !trees[1].is_main);
        assert_eq!(trees[0].branch.as_deref(), Some("main"));
        assert!(trees[1].branch.is_none() && trees[1].locked);
    }

    #[test]
    fn parses_status_entries() {
        let files = parse_status("M  staged.rs\0 M edited.rs\0?? new.rs\0R  to.rs\0from.rs\0UU both.rs\0");
        assert_eq!(files.len(), 5);
        assert_eq!((files[0].staged, files[0].unstaged), (Some(Change::Modified), None));
        assert_eq!(files[1].unstaged, Some(Change::Modified));
        assert_eq!(files[2].unstaged, Some(Change::Untracked));
        assert_eq!((files[3].path.as_str(), files[3].staged), ("to.rs", Some(Change::Renamed)));
        assert_eq!(files[4].unstaged, Some(Change::Conflicted));
    }

    #[test]
    fn parses_commit_changes_without_losing_path_whitespace_or_rename_destinations() {
        let files = parse_commit_changes("A\0 new\nfile \0M\0edited\0D\0gone\0R100\0before\0after\0T\0link\0C060\0src\0copy\0").unwrap();
        assert_eq!(
            files.iter().map(|file| (file.path.as_str(), file.change)).collect::<Vec<_>>(),
            [
                (" new\nfile ", Change::Added),
                ("edited", Change::Modified),
                ("gone", Change::Deleted),
                ("after", Change::Renamed),
                ("link", Change::Modified),
                ("copy", Change::Added)
            ]
        );
        assert!(parse_commit_changes("").unwrap().is_empty());
        assert!(parse_commit_changes("R080\0from\0").is_err());
    }

    #[test]
    fn graph_pages_walk_refs_and_detached_head_but_never_stash_commits() {
        use crate::run::System;

        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path();
        let run = |args: &[&str]| {
            System.run(&git(repo).env("GIT_CONFIG_NOSYSTEM", "1").env("GIT_CONFIG_GLOBAL", "/dev/null").args(args.iter().copied())).unwrap().ok().unwrap()
        };
        run(&["-c", "init.templateDir=", "init", "-qb", "main"]);
        assert!(graph_log(&System, repo, 0, 1, &[]).unwrap().is_empty());
        let stream = || {
            smol::block_on(async {
                let roots = GraphRoots { all_refs: true, ..GraphRoots::default() };
                let mut walk = GraphWalk::start(&System, repo, &[], &roots).unwrap();
                let mut subjects = Vec::new();
                loop {
                    let page = walk.page(1).await.unwrap();
                    subjects.extend(page.commits.into_iter().map(|entry| entry.commit.subject));
                    if !page.more {
                        return subjects;
                    }
                }
            })
        };
        assert!(stream().is_empty());
        run(&["config", "user.name", "Fixture"]);
        run(&["config", "user.email", "graph@example.test"]);
        std::fs::write(repo.join("tracked"), "base").unwrap();
        run(&["add", "tracked"]);
        run(&["commit", "-qm", "Base"]);
        for (name, subject) in [
            ("refs/heads/feature/topic", "Local branch"),
            ("refs/remotes/origin/topic", "Remote branch"),
            ("refs/tags/v1", "Tagged commit"),
            ("HEAD", "Detached tip"),
        ] {
            run(&["switch", "-q", "--detach", "main"]);
            run(&["commit", "-q", "--allow-empty", "-m", subject]);
            if name != "HEAD" {
                run(&["update-ref", name, "HEAD"]);
            }
        }
        let walk = || (0..6).flat_map(|skip| graph_log(&System, repo, skip, 1, &[]).unwrap()).map(|entry| entry.commit.subject).collect::<Vec<_>>();
        let before = walk();
        let mut subjects = before.clone();
        subjects.sort();
        assert_eq!(subjects, ["Base", "Detached tip", "Local branch", "Remote branch", "Tagged commit"]);

        std::fs::write(repo.join("tracked"), "staged").unwrap();
        run(&["add", "tracked"]);
        std::fs::write(repo.join("untracked"), "new").unwrap();
        run(&["stash", "push", "-qu"]);
        assert_eq!(stashes(&System, repo).unwrap().len(), 1, "the stash is still visible through the stash API");
        assert_eq!(walk(), before, "stashing must not insert synthetic commits or change Graph page offsets");
        assert_eq!(stream(), before, "streaming must preserve the stash-free roots and order");
    }

    #[test]
    fn graph_walk_a_stalled_page_times_out_and_drops_its_stream() {
        use std::sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        };

        struct Dropped(Arc<AtomicBool>);
        impl Drop for Dropped {
            fn drop(&mut self) {
                self.0.store(true, Ordering::Relaxed);
            }
        }
        let dropped = Arc::new(AtomicBool::new(false));
        let lines = smol::stream::unfold(Dropped(Arc::clone(&dropped)), |guard| async move {
            std::future::pending::<()>().await;
            Some((Ok(String::new()), guard))
        });
        let mut walk = GraphWalk { lines: Some(Box::pin(lines)), next: None };
        smol::block_on(async {
            let Err(error) = walk.page_within(1, Duration::ZERO).await else { panic!("a stalled page must time out") };
            assert!(error.to_string().contains("timed out"));
            assert!(dropped.load(Ordering::Relaxed), "the timed-out page must release its stream");
            assert!(walk.page(1).await.unwrap().commits.is_empty());
        });
    }

    #[test]
    fn graph_walk_rejects_an_unreadable_repository_instead_of_showing_empty_history() {
        let dir = tempfile::tempdir().unwrap();
        smol::block_on(async {
            let mut walk = GraphWalk::start(&crate::run::System, &dir.path().join("missing"), &[], &GraphRoots::default()).unwrap();
            let Err(error) = walk.page(1).await else { panic!("missing repository must report a Git error, not EOF") };
            assert!(error.to_string().contains("missing"), "{error:#}");
        });
    }

    #[test]
    fn graph_walk_streams_four_pages_from_one_child_and_restarts_after_ref_change() {
        use crate::run::{Output, System};
        use std::{fmt::Write as _, fs, process::Command, time::Duration};

        struct CountGit(PathBuf);
        impl CountGit {
            fn measured(&self, cmd: &Cmd) -> Cmd {
                // The shell records the process ID and becomes Git; it does not supervise a child.
                assert_eq!(cmd.program, "git");
                Cmd::new("sh")
                    .args(["-c", "printf '%s\\n' \"$$\" >> \"$1\"; shift; exec git \"$@\"", "graph-walk-fixture"])
                    .arg(self.0.to_string_lossy())
                    .args(cmd.args.iter().cloned())
                    .env("GIT_CONFIG_NOSYSTEM", "1")
                    .env("GIT_CONFIG_GLOBAL", "/dev/null")
                    .stdin(cmd.stdin.clone().unwrap_or_default())
            }

            fn pids(&self) -> Vec<String> {
                fs::read_to_string(&self.0).unwrap().lines().map(str::to_owned).collect()
            }
        }
        impl Runner for CountGit {
            fn run(&self, cmd: &Cmd) -> Result<Output> {
                System.run(&self.measured(cmd))
            }

            fn checked_lines(&self, cmd: &Cmd) -> Result<Lines> {
                assert!(!cmd.args.iter().any(|arg| arg.starts_with("--skip")));
                System.checked_lines(&self.measured(cmd))
            }
        }
        let git = |repo: &Path| git(repo).env("GIT_CONFIG_NOSYSTEM", "1").env("GIT_CONFIG_GLOBAL", "/dev/null");
        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path();
        let run = |args: &[&str]| System.run(&git(repo).args(args.iter().copied())).unwrap().ok().unwrap();
        run(&["-c", "init.templateDir=", "init", "-qb", "main"]);
        // A branch diverges at 40 and merges at 70. Each subject is large enough
        // that Git cannot finish writing the remaining pages into the pipe.
        let subject = "x".repeat(16 * 1024);
        let mut input = String::new();
        for ix in 1..=100 {
            let branch = if (41..=60).contains(&ix) { "side" } else { "main" };
            let email = if ix % 2 == 0 { "graph+even@example.test" } else { "graph@example.test" };
            writeln!(
                input,
                "commit refs/heads/{branch}\nmark :{ix}\ncommitter Fixture <{email}> {} +0000\ndata {}\n{subject}",
                1_700_000_000 + ix,
                subject.len()
            )
            .unwrap();
            if ix > 1 {
                writeln!(input, "from :{}", if ix == 61 { 40 } else { ix - 1 }).unwrap();
            }
            if ix == 70 {
                writeln!(input, "merge :60").unwrap();
            }
            writeln!(input).unwrap();
        }
        System.run(&git(repo).args(["fast-import", "--quiet"]).stdin(input)).unwrap().ok().unwrap();
        let full = run(&["rev-list", "--date-order", "--branches", "--remotes", "--tags", "HEAD", "--"]);
        let roots = GraphRoots { all_refs: true, revisions: vec!["refs/heads/main".into()] };
        let expected: Vec<_> = full.lines().collect();
        assert_eq!(expected.len(), 100);
        let baseline = CountGit(repo.join("baseline-pids"));
        let stream = CountGit(repo.join("stream-pids"));
        let state = |pid: &str| String::from_utf8(Command::new("ps").args(["-p", pid, "-o", "state="]).output().unwrap().stdout).unwrap();

        smol::block_on(async {
            const SIZE: usize = 20;
            let mut walk = GraphWalk::start(&stream, repo, &[], &roots).unwrap();
            for index in 0..4 {
                let page = walk.page(SIZE).await.unwrap();
                let old_page = graph_log(&baseline, repo, index * SIZE, SIZE, &[]).unwrap();
                let shas = |page: Vec<GraphCommit>| page.into_iter().map(|entry| entry.commit.sha).collect::<Vec<_>>();
                assert!(page.more);
                assert_eq!(shas(page.commits), expected[index * SIZE..(index + 1) * SIZE]);
                assert_eq!(shas(old_page), expected[index * SIZE..(index + 1) * SIZE]);
            }
            let pids = stream.pids();
            assert_eq!(baseline.pids().len(), 4);
            assert_eq!(pids.len(), 1);
            eprintln!("4 × {SIZE} rows, actual Git processes: --skip {} → streaming {} (SHA order identical)", baseline.pids().len(), pids.len());

            let before_drop = state(&pids[0]);
            assert!(!before_drop.trim().is_empty() && !before_drop.starts_with('Z'), "expected live Git blocked on stdout, got {before_drop:?}");
            drop(walk);
            let deadline = std::time::Instant::now() + Duration::from_secs(3);
            while !state(&pids[0]).trim().is_empty() {
                assert!(std::time::Instant::now() < deadline, "Git child {} was not reaped", pids[0]);
                smol::Timer::after(Duration::from_millis(10)).await;
            }
            eprintln!("dropping the partial walk removed live Git PID {}", pids[0]);

            run(&["-c", "user.name=Fixture", "-c", "user.email=graph@example.test", "-c", "commit.gpgsign=false", "commit", "--allow-empty", "-qm", "New tip"]);
            let new_tip = run(&["rev-parse", "HEAD"]);
            let mut walk = GraphWalk::start(&stream, repo, &[], &roots).unwrap();
            assert_eq!(walk.page(1).await.unwrap().commits[0].commit.sha, new_tip.trim());
            assert_eq!(stream.pids().len(), 2, "the new ref generation starts only one new Git process");
            drop(walk);

            let mut filtered = GraphWalk::start(&System, repo, &["graph+even@example.test".into()], &roots).unwrap();
            let page = filtered.page(50).await.unwrap();
            assert_eq!(page.commits.len(), 50);
            assert!(page.commits.iter().all(|entry| entry.email == "graph+even@example.test"));
            assert!(!page.more, "a final full page must not advertise an extra page");
            assert!(filtered.page(50).await.unwrap().commits.is_empty());
        });
    }

    #[test]
    fn parses_remotes_once_each() {
        let remotes = parse_remotes("origin\tgit@bitbucket.org:ws/app.git (fetch)\norigin\tgit@bitbucket.org:ws/app.git (push)\nfork\t/tmp/a b.git (fetch)\n");
        assert_eq!(
            remotes.iter().map(|r| (r.name.as_str(), r.url.as_str())).collect::<Vec<_>>(),
            [("origin", "git@bitbucket.org:ws/app.git"), ("fork", "/tmp/a b.git")]
        );
    }

    #[test]
    fn parses_commit_with_decorations() {
        let commit = parse_commit("aaa\0bbb ccc\0Me\x00170\0merge it\0HEAD -> main, origin/main, tag: v1", false).unwrap();
        assert_eq!(commit.parents, ["bbb", "ccc"]);
        assert_eq!(commit.refs, ["main", "origin/main", "tag: v1"]);

        let graph = parse_commit("aaa\0bbb ccc\0Me\x00170\0merge it\0HEAD -> refs/heads/main, refs/remotes/origin/main, tag: refs/tags/v1", true).unwrap();
        assert_eq!(graph.refs, ["HEAD", "refs/heads/main", "refs/remotes/origin/main", "tag: refs/tags/v1"]);
    }
}
