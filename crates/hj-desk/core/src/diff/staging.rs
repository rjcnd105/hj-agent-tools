use super::{Change, Changes, Diff, MAX_FILE_BYTES, Patch, Rev, Runner, Scope, StdoutLimit, git, sides};
use anyhow::{Result, ensure};
use std::{ops::Range, path::Path, path::PathBuf, sync::Arc};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StageSide {
    Unstaged,
    Staged,
}

impl StageSide {
    pub(super) fn between(old: &Rev, new: &Rev) -> Option<Self> {
        match (old, new) {
            (Rev::Index(_), Rev::Worktree(_)) => Some(Self::Unstaged),
            (_, Rev::Index(_)) => Some(Self::Staged),
            _ => None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Unstaged => "Unstaged",
            Self::Staged => "Staged",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HunkAnchor {
    Removed(usize),
    Added(usize),
}

#[derive(Debug, PartialEq, Eq)]
struct Preview {
    dir: PathBuf,
    side: StageSide,
    path: String,
    text: String,
    header_end: usize,
}

/// An edit the user actually saw. Neither a line number nor a path alone identifies it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hunk {
    preview: Arc<Preview>,
    range: Range<usize>,
    anchor: HunkAnchor,
}

impl Hunk {
    pub fn dir(&self) -> &Path {
        &self.preview.dir
    }

    pub fn path(&self) -> &str {
        &self.preview.path
    }

    pub fn anchor(&self) -> HunkAnchor {
        self.anchor
    }

    pub fn action(&self) -> (&'static str, &'static str) {
        match self.preview.side {
            StageSide::Unstaged => ("file.stage-hunk", "Stage hunk"),
            StageSide::Staged => ("file.unstage-hunk", "Unstage hunk"),
        }
    }

    pub(crate) fn apply(&self, runner: &dyn Runner) -> Result<()> {
        let p = &self.preview;
        let scope = Scope::Staging { dir: p.dir.clone(), side: p.side };
        let (old, new) = sides(runner, &p.dir, &scope)?;
        let diff = Diff::new(runner, &p.dir, &old, &new)?;
        let current = diff.unified(&[&p.path], None, StdoutLimit::Bytes(MAX_FILE_BYTES))?;
        ensure!(!current.cut && current.output.ok()? == p.text, "{} changed since the preview. Review the refreshed diff.", p.path);
        // Keep the original headers, context, CRLFs and missing-final-newline markers.
        let patch = format!("{}{}", &p.text[..p.header_end], &p.text[self.range.clone()]);
        let mut cmd = git::git(&p.dir).args(["apply", "--cached", "--whitespace=nowarn"]);
        if p.side == StageSide::Staged {
            cmd = cmd.arg("--reverse");
        }
        runner.run_action(&cmd.arg("-").stdin(patch))?.ok()?;
        Ok(())
    }
}

impl Changes {
    pub fn hunks(&self, path: &str, patch: Patch) -> Vec<Hunk> {
        let Some(side) = StageSide::between(&self.old, &self.new) else { return Vec::new() };
        let (Rev::Index(dir) | Rev::Worktree(dir)) = &self.new else { return Vec::new() };
        let text = patch.text;
        if patch.cut
            || patch.note.is_some()
            || text.len() > MAX_FILE_BYTES
            || text.contains('\u{fffd}')
            || !self.files.iter().any(|file| file.path == path && file.change == Change::Modified)
        {
            return Vec::new();
        }
        let starts: Vec<_> = text.match_indices("\n@@ ").map(|(pos, _)| pos + 1).collect();
        let Some(&header_end) = starts.first() else { return Vec::new() };
        // An ordinary text modification only. A mode or type change belongs to the whole file.
        if !text[..header_end].lines().any(|s| s.starts_with("index ") && (s.ends_with(" 100644") || s.ends_with(" 100755"))) {
            return Vec::new();
        }
        let preview = Arc::new(Preview { dir: dir.clone(), side, path: path.to_owned(), text, header_end });
        starts
            .iter()
            .enumerate()
            .filter_map(|(i, start)| {
                let range = *start..starts.get(i + 1).copied().unwrap_or(preview.text.len());
                let anchor = last_edit(&preview.text[range.clone()])?;
                Some(Hunk { preview: preview.clone(), range, anchor })
            })
            .collect()
    }
}

fn last_edit(text: &str) -> Option<HunkAnchor> {
    let mut lines = text.lines();
    let mut coordinates = lines.next()?.strip_prefix("@@ -")?.split_ascii_whitespace();
    let mut old = coordinates.next()?.split(',').next()?.parse::<usize>().ok()?;
    let mut new = coordinates.next()?.strip_prefix('+')?.split(',').next()?.parse::<usize>().ok()?;
    let mut last = None;
    for line in lines {
        match line.as_bytes().first()? {
            b'+' => {
                last = Some(HunkAnchor::Added(new));
                new += 1;
            }
            b'-' => {
                last = Some(HunkAnchor::Removed(old));
                old += 1;
            }
            b' ' => {
                old += 1;
                new += 1;
            }
            b'\\' => {}
            _ => return None,
        }
    }
    last
}
