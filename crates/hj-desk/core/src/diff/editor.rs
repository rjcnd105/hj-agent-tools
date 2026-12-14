//! Export immutable Git objects for an editor without checking out either side.
use super::{Changes, Diff, MAX_FILES, Rev, read};
use crate::{
    config::Editor,
    run::{Cmd, GitStream, Runner, StdoutLimit},
};
use anyhow::{Context as _, Result, bail, ensure};
use std::{
    fs,
    io::Write as _,
    os::unix::fs::OpenOptionsExt as _,
    path::{Component, Path, PathBuf},
    sync::Mutex,
};
use tempfile::TempDir;

const EXPORT_BYTES: usize = 64 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EditorDiff {
    pub root: PathBuf,
    pub editor: Editor,
    pub old: String,
    pub new: String,
    pub file: Option<String>,
}

impl Changes {
    pub fn editor_diff(&self, root: &Path, editor: &Editor, file: Option<String>) -> Option<EditorDiff> {
        let (Rev::Sha(old), Rev::Sha(new)) = (&self.old, &self.new) else { return None };
        if self.files.is_empty() {
            return None;
        }
        Some(EditorDiff { root: root.to_owned(), editor: editor.clone(), old: old.clone(), new: new.clone(), file })
    }
}

impl EditorDiff {
    /// Retain the directory for the window lifetime. The CLI can exit before
    /// the editor reads even the first file, or before a user expands a diff.
    pub fn open(&self, runner: &dyn Runner) -> Result<TempDir> {
        for sha in [&self.old, &self.new] {
            ensure!(matches!(sha.len(), 40 | 64) && sha.bytes().all(|b| b.is_ascii_hexdigit()), "The comparison needs two full commit IDs");
        }
        let tmp = tempfile::Builder::new().prefix("HjDesk-diff-").tempdir()?;
        let old = Rev::Sha(self.old.clone());
        let new = Rev::Sha(self.new.clone());
        let diff = Diff::new(runner, &self.root, &old, &new)?;
        let paths = self.file.as_deref().into_iter().collect::<Vec<_>>();
        let app = self.editor.app.strip_suffix(".app").unwrap_or(&self.editor.app);
        let cmd = if matches!(app, "Zed" | "Zed Preview" | "Zed Nightly") {
            // Zed uses the CLI working directory as the project, even with absolute --diff paths.
            let project = tmp.path().join(format!("{} → {}", &self.old[..8], &self.new[..8]));
            fs::create_dir(&project)?;
            let left = project.join(format!("before-{}", &self.old[..8]));
            let right = project.join(format!("after-{}", &self.new[..8]));
            for side in [&left, &right] {
                fs::create_dir(side)?;
            }
            let raw = diff.diff_cmd(&["--raw", "-z", "--no-abbrev"], &paths, None);
            let listing = runner.run_bounded(&raw, StdoutLimit::Bytes(4 * 1024 * 1024))?;
            ensure!(!listing.cut, "Too many changed paths. Open a single file instead.");
            let listing = listing.output.ok()?;
            let entries = blobs(&listing, &left, &right)?;
            ensure!(!entries.is_empty(), "No changed file contents. Check file modes in Changes.");
            export(runner, &self.root, &entries)?;
            let cli = format!("/Applications/{app}.app/Contents/MacOS/cli");
            Cmd::new(if Path::new(&cli).is_file() { &cli } else { "zed" }).cwd(project).arg("--diff").arg(left.to_string_lossy()).arg(right.to_string_lossy())
        } else {
            // Apps registered via open -a do not share a directory comparison protocol.
            let file = tmp.path().join(format!("{}..{}.diff", &self.old[..8], &self.new[..8]));
            let cmd = diff.diff_cmd(&["--patch", "--src-prefix=a/", "--dst-prefix=b/"], &paths, None).private_output();
            let bytes = contents(runner, &cmd)?;
            ensure!(!bytes.is_empty(), "No differences between the commits");
            write_file(&file, &bytes)?;
            Cmd::new("open").args(["-a", &self.editor.app]).arg(file.to_string_lossy())
        };
        runner.run_action(&cmd)?.ok().with_context(|| format!("Could not open the diff in {}. Check its installation and CLI.", self.editor.name))?;
        Ok(tmp)
    }
}

/// Use the IDs in the raw diff, never a working file or a mutable ref. Links
/// are plain text containing their target; no checkout filters or link traversal.
fn blobs<'a>(listing: &'a str, left: &Path, right: &Path) -> Result<Vec<(&'a str, PathBuf)>> {
    let mut entries = vec![];
    let mut records = listing.split_terminator('\0');
    let mut count = 0;
    while let Some(header) = records.next() {
        let path = records.next().context("Missing path in Git diff")?;
        count += 1;
        ensure!(count <= MAX_FILES, "More than {MAX_FILES} changed files. Open a single file instead.");
        ensure!(
            !path.is_empty()
                && !path.contains('\u{fffd}')
                && Path::new(path).components().all(|c| matches!(c,Component::Normal(name) if !name.eq_ignore_ascii_case(".git"))),
            "Cannot export Git path {path:?}"
        );
        let parts = header.trim_start_matches(':').split_ascii_whitespace().collect::<Vec<_>>();
        let [mode_a, mode_b, a, b, _] = parts.as_slice() else { bail!("Invalid Git diff record") };
        if a == b {
            continue;
        }
        for (mode, oid, dir) in [(*mode_a, *a, left), (*mode_b, *b, right)] {
            if mode == "000000" {
                continue;
            }
            ensure!(mode != "160000", "{path} is a submodule. Review the Git link in Changes.");
            entries.push((oid, dir.join(path)));
        }
    }
    Ok(entries)
}

// A single bounded batch avoids two Git processes per file. Keep raw bytes
// (including CRLF and binary data) out of Git Logs and lossy UTF-8 conversion.
fn contents(runner: &dyn Runner, cmd: &Cmd) -> Result<Vec<u8>> {
    let bytes = Mutex::new(vec![]);
    let out = runner.run_bounded_streaming(cmd, StdoutLimit::Bytes(EXPORT_BYTES), &|stream, chunk| {
        if stream == GitStream::Stdout {
            let mut data = bytes.lock().unwrap();
            if data.len() + chunk.len() <= EXPORT_BYTES {
                data.extend_from_slice(chunk)
            }
        }
    })?;
    ensure!(!out.cut, "Comparison exceeds 64 MiB. Open a single file instead.");
    out.output.ok()?;
    Ok(bytes.into_inner().unwrap())
}

fn export(runner: &dyn Runner, root: &Path, entries: &[(&str, PathBuf)]) -> Result<()> {
    let ids = entries.iter().map(|(oid, _)| *oid).collect::<Vec<_>>().join("\n");
    let cmd = read(root).args(["cat-file", "--batch"]).stdin(ids + "\n").private_output();
    let output = contents(runner, &cmd)?;
    let mut rest = output.as_slice();
    for (id, path) in entries {
        let end = rest.iter().position(|b| *b == b'\n').context("Incomplete Git blob header")?;
        let header = std::str::from_utf8(&rest[..end])?;
        let size = header.strip_prefix(&format!("{id} blob ")).context("Could not read a committed file")?.parse::<usize>()?;
        rest = &rest[end + 1..];
        ensure!(rest.get(size) == Some(&b'\n'), "Incomplete Git blob");
        fs::create_dir_all(path.parent().context("Missing snapshot directory")?)?;
        write_file(path, &rest[..size]).with_context(|| format!("Cannot create the comparison file {}", path.display()))?;
        rest = &rest[size + 1..];
    }
    Ok(())
}

fn write_file(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut file = fs::OpenOptions::new().create_new(true).write(true).mode(0o400).open(path)?;
    file.write_all(bytes)?;
    Ok(())
}
