//! A resolution can be saved only against the exact working text and index stages previewed.
use super::{FileText, MAX_FILE_BYTES, disk_path, read_disk};
use crate::{git::operation::unmerged_entries, run::Runner};
use anyhow::{Result, bail, ensure};
use std::{
    io::Write,
    path::{Path, PathBuf},
    sync::Arc,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Conflict {
    dir: PathBuf,
    path: String,
    source: Arc<str>,
    stages: Arc<str>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Resolution {
    file: Conflict,
    replacement: Arc<str>,
}

impl Conflict {
    pub fn read(runner: &dyn Runner, dir: &Path, path: &str) -> Result<Self> {
        let stages = unmerged_entries(runner, dir, Some(path))?;
        ensure!(
            !stages.is_empty() && stages.split_terminator('\0').all(|line| line.split_once('\t').is_some_and(|(_, name)| name == path)),
            "{path} is no longer conflicted"
        );
        let (disk, meta) = disk_path(dir, path)?;
        ensure!(meta.is_file(), "Resolve this link outside the text viewer");
        let FileText::Text(text) = read_disk(&disk, &meta, MAX_FILE_BYTES)? else { bail!("Not a previewable text conflict") };
        Ok(Self { dir: dir.to_owned(), path: path.into(), source: text.into(), stages: stages.into() })
    }

    pub fn source(&self) -> &str {
        &self.source
    }

    pub fn resolve(&self, replacement: String) -> Resolution {
        Resolution { file: self.clone(), replacement: replacement.into() }
    }
}

impl Resolution {
    pub fn dir(&self) -> &Path {
        &self.file.dir
    }
    pub fn path(&self) -> &str {
        &self.file.path
    }

    pub(crate) fn save(&self, runner: &dyn Runner, dir: &Path) -> Result<()> {
        ensure!(self.dir() == dir, "The resolution belongs to a different checkout");
        let path = self.path();
        let (disk, meta) = disk_path(dir, path)?;
        ensure!(meta.is_file(), "Refusing to overwrite a link");
        let mut temp = tempfile::NamedTempFile::new_in(disk.parent().expect("a worktree file has a parent"))?;
        temp.write_all(self.replacement.as_bytes())?;
        temp.as_file().set_permissions(meta.permissions())?;
        ensure!(Conflict::read(runner, dir, path)? == self.file, "{path} changed. Review the latest conflict before saving.");
        temp.persist(disk)?;
        Ok(())
    }
}
