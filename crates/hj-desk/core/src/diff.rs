//! Read-only Git views. The worktree is always the new side, including untracked files.

mod conflict;
mod editor;
mod staging;

pub use conflict::{Conflict, Resolution};
pub use editor::EditorDiff;

pub use staging::{Hunk, HunkAnchor, StageSide};

use crate::git::{self, Change};
use crate::run::{BoundedOutput, Cmd, Runner, StdoutLimit};
use anyhow::{Context as _, Result, anyhow, bail, ensure};
use std::collections::{HashMap, HashSet};
use std::fs::{self, File, Metadata};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::Read as _;
use std::os::unix::fs::{DirBuilderExt as _, MetadataExt as _, PermissionsExt as _};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

const MAX_FILES: usize = 1000;
const MAX_ROWS: usize = 5000;
const MAX_FILE_BYTES: usize = 1024 * 1024;
const UNTRACKED_FILES: usize = 256;
const UNTRACKED_BYTES: usize = 2 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Rev {
    Sha(String),
    Worktree(PathBuf),
    Index(PathBuf),
    EmptyTree,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BranchTip {
    /// None denotes a detached HEAD. Local and remote branches can have the same short name.
    pub branch: Option<(String, git::RefKind)>,
    pub sha: String,
}

impl BranchTip {
    pub fn name(&self) -> &str {
        self.branch.as_ref().map_or("HEAD", |(name, _)| name.as_str())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Scope {
    Draft { dir: PathBuf },
    Staging { dir: PathBuf, side: StageSide },
    Commit { sha: String },
    Branch { tip: String, base: String },
    Compare { old: Rev, new: Rev },
    BranchTips { old: BranchTip, new: BranchTip },
    Pr { source: String, target: String },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileChange {
    pub path: String,
    pub change: Change,
    pub added: u32,
    pub deleted: u32,
    pub binary: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Changes {
    pub old: Rev,
    pub new: Rev,
    pub files: Vec<FileChange>,
    pub more: usize,
    // Paths present in both HEAD and on disk but absent from the real index.
    restored: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Patch {
    pub text: String,
    /// Total rows in the unified text before cutting it for display.
    pub rows: usize,
    pub cut: bool,
    pub note: Option<Note>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Note {
    Binary,
    BinaryNew,
    Empty,
    ModeOnly,
    Unmerged,
    Unreadable,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FileText {
    Text(String),
    Binary,
    TooLarge,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
pub struct DraftStat {
    pub files: u32,
    pub added: Option<u32>,
    pub deleted: Option<u32>,
    pub digest: String,
}

fn read(repo: &Path) -> Cmd {
    git::git(repo)
        .args([
            "--no-optional-locks",
            "--literal-pathspecs",
            "-c",
            "core.fsmonitor=false",
            "-c",
            "diff.autoRefreshIndex=false",
            "-c",
            "diff.suppressBlankEmpty=false",
        ])
        .env("GIT_NO_LAZY_FETCH", "1")
}

fn rev_parse(repo: &Path, commit: &str) -> Cmd {
    read(repo).args(["rev-parse", "--verify", "--quiet", "--end-of-options"]).arg(format!("{commit}^{{commit}}"))
}

fn commit_id(runner: &dyn Runner, repo: &Path, commit: &str) -> Result<String> {
    Ok(runner.run(&rev_parse(repo, commit))?.ok().with_context(|| format!("Could not resolve commit {commit}"))?.trim_end().to_owned())
}

fn draft_sides(runner: &dyn Runner, dir: &Path) -> Result<(Rev, Rev)> {
    let out = runner.run(&rev_parse(dir, "HEAD"))?;
    let old = if out.code == 1 { Rev::EmptyTree } else { Rev::Sha(out.ok()?.trim_end().to_owned()) };
    Ok((old, Rev::Worktree(dir.to_owned())))
}

fn sides(runner: &dyn Runner, repo: &Path, scope: &Scope) -> Result<(Rev, Rev)> {
    match scope {
        Scope::Draft { dir } => draft_sides(runner, dir),
        Scope::Staging { dir, side: StageSide::Unstaged } => Ok((Rev::Index(dir.clone()), Rev::Worktree(dir.clone()))),
        Scope::Staging { dir, side: StageSide::Staged } => Ok((draft_sides(runner, dir)?.0, Rev::Index(dir.clone()))),
        Scope::Commit { sha } => {
            let sha = commit_id(runner, repo, sha)?;
            let parents = runner.run(&read(repo).args(["show", "--no-patch", "--format=%P", &sha, "--"]))?.ok()?;
            let old = parents.split_whitespace().next().map_or(Rev::EmptyTree, |parent| Rev::Sha(parent.into()));
            Ok((old, Rev::Sha(sha)))
        }
        Scope::Branch { tip, base } | Scope::Pr { source: tip, target: base } => {
            let tip = commit_id(runner, repo, tip)?;
            let base = commit_id(runner, repo, base)?;
            let old = runner.run(&read(repo).args(["merge-base", "--", &base, &tip]))?.ok()?;
            Ok((Rev::Sha(old.trim_end().to_owned()), Rev::Sha(tip)))
        }
        Scope::BranchTips { old, new } => Ok((Rev::Sha(commit_id(runner, repo, &old.sha)?), Rev::Sha(commit_id(runner, repo, &new.sha)?))),
        Scope::Compare { old, new } => {
            ensure!(!matches!(old, Rev::Worktree(_)), "A Worktree can only be the new side of a diff");
            let resolve = |rev: &Rev| -> Result<Rev> {
                match rev {
                    Rev::Sha(sha) => Ok(Rev::Sha(commit_id(runner, repo, sha)?)),
                    Rev::Index(_) => bail!("Use the staging view to compare the index"),
                    other => Ok(other.clone()),
                }
            };
            Ok((resolve(old)?, resolve(new)?))
        }
    }
}

struct Diff<'a> {
    runner: &'a dyn Runner,
    dir: &'a Path,
    worktree: bool,
    staging: Option<StageSide>,
    revisions: Vec<String>,
}

impl<'a> Diff<'a> {
    fn new(runner: &'a dyn Runner, repo: &'a Path, old: &Rev, new: &'a Rev) -> Result<Self> {
        ensure!(!matches!(old, Rev::Worktree(_)), "A Worktree can only be the new side of a diff");
        let worktree = matches!(new, Rev::Worktree(_));
        let dir = match new {
            Rev::Worktree(dir) | Rev::Index(dir) => dir,
            _ => repo,
        };
        let staging = StageSide::between(old, new);
        // hash-object without -w computes the repository's empty tree ID (SHA-1 or SHA-256) without storing it.
        let empty = if matches!(old, Rev::EmptyTree) || matches!(new, Rev::EmptyTree) {
            runner.run(&read(dir).args(["hash-object", "-t", "tree", "--stdin"]))?.ok()?.trim_end().to_owned()
        } else {
            String::new()
        };
        let revisions = [old, new]
            .into_iter()
            .filter_map(|rev| match rev {
                Rev::Sha(sha) => Some(sha.clone()),
                Rev::EmptyTree => Some(empty.clone()),
                Rev::Worktree(_) | Rev::Index(_) => None,
            })
            .collect();
        Ok(Self { runner, dir, worktree, staging, revisions })
    }

    fn diff_cmd(&self, flags: &[&str], paths: &[&str], index: Option<&TempIndex>) -> Cmd {
        let cmd = read(self.dir);
        let cmd = if let Some(index) = index { index.for_cmd(cmd) } else { cmd };
        let cmd = cmd.args(["diff", "--no-ext-diff", "--no-textconv", "--no-color", "--no-renames", "--ignore-submodules=none"]);
        // An unmerged path can otherwise appear twice (U and M). The worktree listing owns conflicts.
        let cmd = match self.staging {
            Some(StageSide::Staged) => cmd.args(["--cached", "--diff-filter=u", "--full-index"]),
            Some(StageSide::Unstaged) => cmd.args(["--diff-filter=u", "--full-index"]),
            None => cmd,
        };
        cmd.args(flags.iter().copied()).arg("--end-of-options").args(self.revisions.iter().map(String::as_str)).arg("--").args(paths.iter().copied())
    }

    fn diff(&self, flags: &[&str], paths: &[&str], index: Option<&TempIndex>) -> Result<String> {
        self.runner.run(&self.diff_cmd(flags, paths, index))?.ok()
    }

    /// Reinsert just the overlapping HEAD entries into an index outside the Repository.
    /// Always pass the matching pathspecs when diffing against this partial index.
    fn restored_index(&self, paths: &[&str]) -> Result<TempIndex> {
        let index = TempIndex::new()?;
        let mut entries = String::new();
        for chunk in paths.chunks(16) {
            let cmd = read(self.dir).args(["ls-tree", "-z", &self.revisions[0], "--"]).args(chunk.iter().copied());
            entries.push_str(&self.runner.run(&cmd)?.ok()?);
        }
        // --index-info accepts ls-tree's mode/type/OID/path format, including NUL separators.
        let cmd = index.for_cmd(read(self.dir)).args(["update-index", "-z", "--index-info"]).stdin(entries);
        self.runner.run(&cmd)?.ok()?;
        Ok(index)
    }

    fn listing(&self) -> Result<Listing> {
        let names = self.diff(&["--name-status", "-z"], &[], None)?;
        let stats = self.diff(&["--numstat", "-z"], &[], None)?;
        let counts = numstat(&stats)?;
        let (mut untracked, mut unmerged) = self.worktree_files()?;
        let names = name_status(&names)?;
        let deleted: HashSet<_> = names.iter().filter(|(code, _)| *code == "D").map(|(_, path)| *path).collect();
        let mut restored = Vec::new();
        untracked.retain(|path| {
            if deleted.contains(path.as_str()) {
                restored.push(path.clone());
                false
            } else {
                true
            }
        });
        restored.sort_unstable();
        let mut restored_stats = String::new();
        if !restored.is_empty() {
            let paths: Vec<_> = restored.iter().map(String::as_str).collect();
            let index = self.restored_index(&paths)?;
            for chunk in paths.chunks(16) {
                restored_stats.push_str(&self.diff(&["--numstat", "-z"], chunk, Some(&index))?);
            }
        }
        let restored_counts = numstat(&restored_stats)?;

        let mut tracked = Vec::new();
        for (code, path) in names {
            if restored.binary_search_by(|item| item.as_str().cmp(path)).is_ok() {
                if let Some(&(added, deleted, binary)) = restored_counts.get(path) {
                    tracked.push(FileChange { path: path.to_owned(), change: Change::Modified, added, deleted, binary });
                }
                continue;
            }
            let change = if unmerged.remove(path) {
                Change::Conflicted
            } else {
                match code.as_bytes().first() {
                    Some(b'A') => Change::Added,
                    Some(b'D') => Change::Deleted,
                    Some(b'M' | b'T') => Change::Modified,
                    Some(b'U') => Change::Conflicted,
                    _ => bail!("Unexpected Git diff status {code}"),
                }
            };
            let (added, deleted, binary) = if change == Change::Conflicted { (0, 0, false) } else { counts.get(path).copied().unwrap_or_default() };
            tracked.push(FileChange { path: path.to_owned(), change, added, deleted, binary });
        }
        // Even a conflicted file restored to the exact bytes in HEAD is still unmerged in the index.
        let mut unmerged: Vec<_> = unmerged.into_iter().collect();
        unmerged.sort_unstable();
        for path in unmerged {
            tracked.push(FileChange { path, change: Change::Conflicted, added: 0, deleted: 0, binary: false });
        }
        let mut digest = DefaultHasher::new();
        for file in &tracked {
            // Hash the reconciled name-status and numstat, not staging artifacts.
            (&file.path, file.change as u8, file.added, file.deleted, file.binary).hash(&mut digest);
        }
        Ok(Listing { tracked, untracked, restored, digest })
    }

    fn worktree_files(&self) -> Result<(Vec<String>, HashSet<String>)> {
        let mut untracked = Vec::new();
        let mut unmerged = HashSet::new();
        if self.worktree {
            let list = self.runner.run(&read(self.dir).args(["ls-files", "--others", "--exclude-standard", "--unmerged", "-t", "-z"]))?.ok()?;
            for record in records(&list) {
                if let Some(path) = record.strip_prefix("? ") {
                    untracked.push(path.to_owned());
                } else if let Some((_, path)) = record.split_once('\t') {
                    unmerged.insert(path.to_owned());
                }
            }
        }
        Ok((untracked, unmerged))
    }

    fn unified(&self, paths: &[&str], index: Option<&TempIndex>, limit: StdoutLimit) -> Result<BoundedOutput> {
        let cmd = self.diff_cmd(&["--patch", "--unified=3", "--inter-hunk-context=0", "--src-prefix=a/", "--dst-prefix=b/"], paths, index);
        self.runner.run_bounded(&cmd, limit)
    }

    fn tracked_patch(&self, restored: &[String], limit: usize) -> Result<Option<String>> {
        let mut text = String::new();
        let mut append = |paths, index| -> Result<bool> {
            let BoundedOutput { output, cut, .. } = self.unified(paths, index, StdoutLimit::Bytes(limit - text.len()))?;
            let patch = output.ok()?;
            if !cut {
                text.push_str(&patch);
            }
            Ok(!cut)
        };
        if restored.is_empty() {
            return Ok(append(&[], None)?.then_some(text));
        }
        // The real index still owns every other path, including staged additions and sparsity flags.
        let names = self.diff(&["--name-only", "-z"], &[], None)?;
        let original: Vec<_> = records(&names).filter(|path| restored.binary_search_by(|item| item.as_str().cmp(path)).is_err()).collect();
        for chunk in original.chunks(16) {
            if !append(chunk, None)? {
                return Ok(None);
            }
        }
        let paths: Vec<_> = restored.iter().map(String::as_str).collect();
        let index = self.restored_index(&paths)?;
        for chunk in paths.chunks(16) {
            if !append(chunk, Some(&index))? {
                return Ok(None);
            }
        }
        Ok(Some(text))
    }
}

/// A partial Git index for the staged-delete/recreated-file case. Never links
/// to the real index or uses split-index, so Git only writes inside this directory.
struct TempIndex(PathBuf);

impl TempIndex {
    fn new() -> Result<Self> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        loop {
            let dir = std::env::temp_dir().join(format!("hj-desk-diff-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
            match fs::DirBuilder::new().mode(0o700).create(&dir) {
                Ok(()) => return Ok(Self(dir)),
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(err) => return Err(err).context("Could not create local diff index directory"),
            }
        }
    }

    fn for_cmd(&self, cmd: Cmd) -> Cmd {
        // update-index can run post-index-change even when GIT_INDEX_FILE points elsewhere.
        cmd.env("GIT_INDEX_FILE", self.0.join("index").to_string_lossy()).args([
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "core.splitIndex=false",
            "-c",
            "core.sparseCheckout=false",
        ])
    }
}

impl Drop for TempIndex {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct Listing {
    tracked: Vec<FileChange>,
    untracked: Vec<String>,
    restored: Vec<String>,
    digest: DefaultHasher,
}

fn records(text: &str) -> impl Iterator<Item = &str> {
    text.split_terminator('\0')
}

fn name_status(text: &str) -> Result<Vec<(&str, &str)>> {
    let mut entries = records(text);
    let mut parsed = Vec::new();
    while let Some(code) = entries.next() {
        parsed.push((code, entries.next().context("Missing path in Git name-status")?));
    }
    Ok(parsed)
}

fn numstat(text: &str) -> Result<HashMap<&str, (u32, u32, bool)>> {
    records(text)
        .map(|record| {
            let (added, rest) = record.split_once('\t').context("Missing added count in Git numstat")?;
            let (deleted, path) = rest.split_once('\t').context("Missing deleted count in Git numstat")?;
            let counts = if added == "-" && deleted == "-" { (0, 0, true) } else { (added.parse()?, deleted.parse()?, false) };
            Ok((path, counts))
        })
        .collect()
}

pub fn changes(runner: &dyn Runner, repo: &Path, scope: &Scope) -> Result<Changes> {
    let (old, new) = sides(runner, repo, scope)?;
    let diff = Diff::new(runner, repo, &old, &new)?;
    let Listing { tracked, untracked, restored, .. } = diff.listing()?;
    let more = (tracked.len() + untracked.len()).saturating_sub(MAX_FILES);
    let files = tracked
        .into_iter()
        .chain(untracked.into_iter().map(|path| {
            let (added, binary) = match disk_text(diff.dir, &path, MAX_FILE_BYTES) {
                Ok(FileText::Text(text)) => (text.lines().count() as u32, false),
                Ok(FileText::Binary) => (0, true),
                _ => (0, false),
            };
            FileChange { path, change: Change::Untracked, added, deleted: 0, binary }
        }))
        .take(MAX_FILES)
        .collect();
    Ok(Changes { old, new, files, more, restored })
}

/// Read one patch on demand. `rows` counts the whole patch, not just the part returned in `text`.
pub fn patch(runner: &dyn Runner, repo: &Path, changes: &Changes, path: &str) -> Result<Patch> {
    let file = changes.files.iter().find(|file| file.path == path).with_context(|| format!("No change for {path}"))?;
    let note = |note| Ok(Patch { text: String::new(), rows: 0, cut: false, note: Some(note) });
    let text = match file.change {
        Change::Conflicted => return note(Note::Unmerged),
        Change::Untracked => {
            let Rev::Worktree(dir) = &changes.new else { bail!("Untracked files require a Worktree") };
            match disk_entry(dir, path, MAX_FILE_BYTES) {
                Ok((FileText::Text(text), _)) if text.is_empty() => return note(Note::Empty),
                Ok((FileText::Text(text), mode)) => added_patch(path, &text, mode),
                Ok((FileText::Binary, _)) => return note(Note::BinaryNew),
                Ok((FileText::TooLarge, _)) | Err(_) => return note(Note::Unreadable),
            }
        }
        _ if file.binary => return note(binary_note(file.change)),
        Change::Added if file.added == 0 => return note(Note::Empty),
        Change::Modified if file.added == 0 && file.deleted == 0 => return note(Note::ModeOnly),
        _ => {
            let diff = Diff::new(runner, repo, &changes.old, &changes.new)?;
            let paths = [path];
            let index = changes.restored.binary_search_by(|item| item.as_str().cmp(path)).is_ok().then(|| diff.restored_index(&paths)).transpose()?;
            let BoundedOutput { output, rows, cut } = diff.unified(&paths, index.as_ref(), StdoutLimit::Rows(MAX_ROWS))?;
            let text = output.ok()?;
            // Runner's output is lossy. If a patch contains the replacement character,
            // check the source files before treating it as literal UTF-8 text.
            if text.contains('\u{fffd}') {
                for (rev, absent) in [(&changes.old, Change::Added), (&changes.new, Change::Deleted)] {
                    if file.change != absent && matches!(file_at(runner, repo, rev, path), Ok(FileText::Binary)) {
                        return note(binary_note(file.change));
                    }
                }
            }
            return Ok(Patch { text, rows, cut, note: None });
        }
    };
    let mut rows = 0;
    let mut shown = 0;
    for line in text.split_inclusive('\n') {
        rows += 1;
        if rows <= MAX_ROWS {
            shown += line.len();
        }
    }
    let cut = rows > MAX_ROWS;
    let mut text = text;
    text.truncate(shown);
    text.shrink_to_fit();
    Ok(Patch { text, rows, cut, note: None })
}

fn binary_note(change: Change) -> Note {
    if change == Change::Added { Note::BinaryNew } else { Note::Binary }
}

/// Read the whole scope, including files beyond the visible list. When it will
/// not fit, return a bounded file summary instead of a partial unified patch.
pub fn full_patch(runner: &dyn Runner, repo: &Path, changes: &Changes, limit_bytes: usize) -> Result<String> {
    let diff = Diff::new(runner, repo, &changes.old, &changes.new)?;
    if let Some(mut text) = diff.tracked_patch(&changes.restored, limit_bytes)? {
        let (untracked, _) = diff.worktree_files()?;
        let mut complete = true;
        for path in untracked.into_iter().filter(|path| changes.restored.binary_search(path).is_err()) {
            let remaining = limit_bytes - text.len();
            let patch = match disk_entry(diff.dir, &path, remaining) {
                Ok((FileText::Text(text), mode)) => added_patch(&path, &text, mode),
                Ok((FileText::Binary, mode)) => format!("{}Binary files /dev/null and {} differ\n", added_header(&path, mode), quote_path("b/", &path)),
                Ok((FileText::TooLarge, _)) | Err(_) => {
                    complete = false;
                    break;
                }
            };
            if patch.len() > remaining {
                complete = false;
                break;
            }
            text.push_str(&patch);
        }
        if complete {
            return Ok(text);
        }
    }
    ensure!(changes.restored.is_empty(), "Patch is too large to review safely with staged deletions restored on disk");
    Ok(patch_summary(changes, limit_bytes))
}

fn patch_summary(changes: &Changes, limit_bytes: usize) -> String {
    let notice = "Patch too large; run the command above.\n";
    if limit_bytes < notice.len() {
        return notice[..limit_bytes].to_owned();
    }
    let mut text = String::new();
    for file in &changes.files {
        let line = format!("{:?}\t+{}\t-{}\t{}\n", file.change, file.added, file.deleted, quote_path("", &file.path));
        if text.len() + line.len() > limit_bytes - notice.len() {
            break;
        }
        text.push_str(&line);
    }
    text.push_str(notice);
    text
}

pub fn file_at(runner: &dyn Runner, repo: &Path, rev: &Rev, path: &str) -> Result<FileText> {
    if let Rev::Worktree(dir) = rev {
        return disk_text(dir, path, MAX_FILE_BYTES);
    }
    let (repo, object) = match rev {
        Rev::Index(dir) => (dir.as_path(), format!(":0:{path}")),
        Rev::Sha(sha) => (repo, format!("{sha}:{path}")),
        _ => bail!("No file in an empty tree"),
    };
    let size: usize = runner.run(&read(repo).args(["cat-file", "-s", "--", &object]))?.ok()?.trim_end().parse()?;
    if size > MAX_FILE_BYTES {
        return Ok(FileText::TooLarge);
    }
    let text = runner.run(&read(repo).args(["cat-file", "blob", "--", &object]))?.ok()?;
    if text.len() != size || text.contains('\0') {
        return Ok(FileText::Binary);
    }
    if text.contains('\u{fffd}') {
        let original = runner.run(&read(repo).args(["rev-parse", "--verify", "--end-of-options", &object]))?.ok()?;
        let decoded = runner.run(&read(repo).args(["hash-object", "--stdin"]).stdin(&text))?.ok()?;
        if original.trim_end() != decoded.trim_end() {
            return Ok(FileText::Binary);
        }
    }
    Ok(FileText::Text(text))
}

/// Content-sensitive review identity, separate from the inexpensive DraftStat digest.
/// Enumerate the entire scope, including paths beyond the visible Changes limit.
pub fn worktree_review_digest(runner: &dyn Runner, repo: &Path, changes: &Changes) -> Result<Option<String>> {
    let Rev::Worktree(dir) = &changes.new else { return Ok(None) };
    let diff = Diff::new(runner, repo, &changes.old, &changes.new)?;
    let Listing { tracked, untracked, restored, .. } = diff.listing()?;
    ensure!(restored == changes.restored, "Worktree changed while preparing the review");
    let mut hash = DefaultHasher::new();
    match &changes.old {
        Rev::Sha(sha) => ("commit", sha.as_str()).hash(&mut hash),
        Rev::EmptyTree => "empty-tree".hash(&mut hash),
        Rev::Worktree(_) | Rev::Index(_) => bail!("A Worktree or index cannot be the review base"),
    }
    let mut paths: Vec<_> = tracked.into_iter().map(|file| (file.path, file.change)).collect();
    paths.extend(untracked.into_iter().map(|path| (path, Change::Untracked)));
    paths.sort_unstable_by(|a, b| a.0.cmp(&b.0));
    for (path, change) in paths {
        ensure!(change != Change::Conflicted, "Cannot review an unmerged file: {path}");
        path.hash(&mut hash);
        (change as u8).hash(&mut hash);
        if change == Change::Deleted {
            continue;
        }
        let (disk, meta) = disk_path(dir, &path)?;
        (meta.mode(), meta.len()).hash(&mut hash);
        if meta.is_symlink() {
            fs::read_link(&disk)?.as_os_str().as_encoded_bytes().hash(&mut hash);
        } else {
            let mut file = File::open(&disk)?;
            let opened = file.metadata()?;
            ensure!(opened.dev() == meta.dev() && opened.ino() == meta.ino(), "Worktree changed while reading {path}");
            let mut buf = [0_u8; 65536];
            loop {
                let n = file.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                hash.write(&buf[..n]);
            }
            let after = file.metadata()?;
            ensure!(
                (opened.len(), opened.mtime(), opened.mtime_nsec(), opened.ctime(), opened.ctime_nsec())
                    == (after.len(), after.mtime(), after.mtime_nsec(), after.ctime(), after.ctime_nsec()),
                "Worktree changed while reading {path}"
            );
        }
        let after = fs::symlink_metadata(&disk)?;
        ensure!(
            (meta.dev(), meta.ino(), meta.mode(), meta.len(), meta.mtime(), meta.mtime_nsec(), meta.ctime(), meta.ctime_nsec())
                == (after.dev(), after.ino(), after.mode(), after.len(), after.mtime(), after.mtime_nsec(), after.ctime(), after.ctime_nsec()),
            "Worktree changed while reading {path}"
        );
    }
    Ok(Some(format!("review-v2:{:016x}", hash.finish())))
}

pub fn draft_stat(runner: &dyn Runner, dir: &Path) -> Result<DraftStat> {
    let (old, new) = draft_sides(runner, dir)?;
    let diff = Diff::new(runner, dir, &old, &new)?;
    let Listing { tracked, untracked, mut digest, .. } = diff.listing()?;
    let files = (tracked.len() + untracked.len()) as u32;
    let mut added = tracked.iter().map(|file| file.added).fold(0_u32, u32::saturating_add);
    let deleted = tracked.iter().map(|file| file.deleted).fold(0_u32, u32::saturating_add);
    let mut total = 0_u64;
    let mut known = untracked.len() <= UNTRACKED_FILES;
    let paths: Vec<_> = untracked
        .iter()
        .map(|path| {
            let file = disk_path(dir, path).ok();
            let size = file.as_ref().map(|(_, meta)| meta.len());
            path.hash(&mut digest);
            size.hash(&mut digest);
            if let Some(size) = size {
                total = total.saturating_add(size);
            } else {
                known = false;
            }
            file
        })
        .collect();
    known &= total <= UNTRACKED_BYTES as u64;
    if known {
        let mut remaining = UNTRACKED_BYTES;
        for (path, meta) in paths.into_iter().flatten() {
            match read_disk(&path, &meta, remaining) {
                Ok(FileText::Text(text)) => {
                    remaining -= text.len();
                    added = added.saturating_add(text.lines().count() as u32);
                }
                Ok(FileText::Binary) => remaining = remaining.saturating_sub(meta.len() as usize),
                _ => {
                    known = false;
                    break;
                }
            }
        }
    }
    Ok(DraftStat { files, added: known.then_some(added), deleted: known.then_some(deleted), digest: format!("{:016x}", digest.finish()) })
}

pub fn is_ancestor(runner: &dyn Runner, repo: &Path, a: &str, b: &str) -> Result<bool> {
    let out = runner.run(&read(repo).args(["merge-base", "--is-ancestor", "--", a, b]))?;
    if out.code == 1 {
        return Ok(false);
    }
    out.ok().map(|_| true)
}

fn disk_path(dir: &Path, path: &str) -> Result<(PathBuf, Metadata)> {
    // Worktree paths are root-relative. Do not follow a symlink out of it;
    // for a symlink file itself, Git's content is the link target string.
    let mut disk = dir.to_owned();
    let mut parts = Path::new(path).components().peekable();
    while let Some(part) = parts.next() {
        let Component::Normal(name) = part else { bail!("Not a Worktree path: {path}") };
        ensure!(!name.eq_ignore_ascii_case(".git"), "Not a Worktree file: {path}");
        disk.push(name);
        let meta = fs::symlink_metadata(&disk).with_context(|| format!("Could not read {path}"))?;
        if parts.peek().is_none() {
            ensure!(meta.is_file() || meta.is_symlink(), "Not a Worktree file: {path}");
            return Ok((disk, meta));
        }
        ensure!(meta.is_dir(), "Not a Worktree directory: {}", disk.display());
    }
    Err(anyhow!("Missing Worktree file path"))
}

fn disk_text(dir: &Path, path: &str, limit: usize) -> Result<FileText> {
    Ok(disk_entry(dir, path, limit)?.0)
}

fn disk_entry(dir: &Path, path: &str, limit: usize) -> Result<(FileText, &'static str)> {
    let (disk, meta) = disk_path(dir, path)?;
    let mode = if meta.is_symlink() {
        "120000"
    } else if meta.permissions().mode() & 0o100 != 0 {
        "100755"
    } else {
        "100644"
    };
    let text = read_disk(&disk, &meta, limit).with_context(|| format!("Could not read {path}"))?;
    Ok((text, mode))
}

fn read_disk(path: &Path, meta: &Metadata, limit: usize) -> Result<FileText> {
    if meta.len() > limit as u64 {
        return Ok(FileText::TooLarge);
    }
    let bytes = if meta.is_symlink() {
        fs::read_link(path)?.as_os_str().as_encoded_bytes().to_owned()
    } else {
        let mut bytes = Vec::new();
        File::open(path)?.take((limit as u64).saturating_add(1)).read_to_end(&mut bytes)?;
        bytes
    };
    if bytes.len() > limit {
        return Ok(FileText::TooLarge);
    }
    Ok(match String::from_utf8(bytes) {
        Ok(text) if !text.contains('\0') => FileText::Text(text),
        _ => FileText::Binary,
    })
}

fn quote_path(prefix: &str, path: &str) -> String {
    if path.bytes().all(|byte| !byte.is_ascii_control() && byte != b'"' && byte != b'\\') {
        return format!("{prefix}{path}");
    }
    let mut quoted = format!("\"{prefix}");
    for ch in path.chars() {
        match ch {
            '"' => quoted.push_str("\\\""),
            '\\' => quoted.push_str("\\\\"),
            '\n' => quoted.push_str("\\n"),
            '\r' => quoted.push_str("\\r"),
            '\t' => quoted.push_str("\\t"),
            ch if ch.is_ascii_control() => quoted.push_str(&format!("\\{:03o}", ch as u8)),
            ch => quoted.push(ch),
        }
    }
    quoted.push('"');
    quoted
}

fn added_header(path: &str, mode: &str) -> String {
    format!("diff --git {} {}\nnew file mode {mode}\n", quote_path("a/", path), quote_path("b/", path))
}

fn added_patch(path: &str, text: &str, mode: &str) -> String {
    let mut patch = added_header(path, mode);
    let lines = text.lines().count();
    if lines == 0 {
        return patch;
    }
    let range = if lines == 1 { "1".to_owned() } else { format!("1,{lines}") };
    patch.push_str(&format!("--- /dev/null\n+++ {}\n@@ -0,0 +{range} @@\n", quote_path("b/", path)));
    for line in text.split_inclusive('\n') {
        patch.push('+');
        patch.push_str(line);
    }
    if !text.ends_with('\n') {
        patch.push_str("\n\\ No newline at end of file\n");
    }
    patch
}
