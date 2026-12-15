use super::*;

// Viewing clears the dot. Only an explicit confirmation changes priority.
// Read once per list, not one extra filesystem probe per indexed report.
#[derive(Default, Serialize, Deserialize)]
#[serde(transparent)]
pub(super) struct Confirmations(HashMap<String, u64>);

impl Confirmations {
    pub(super) fn load(root: &Path) -> Result<Self> {
        let path = root.join(".local/confirmed.json");
        if !path.try_exists()? {
            return Ok(Self::default());
        }
        read_json(&path)
    }

    pub(super) fn contains(&self, row: &Row) -> bool {
        self.0.get(&row.id) == Some(&row.version)
    }

    fn save(&self, root: &Path) -> Result<()> {
        let local = root.join(".local");
        fs::create_dir_all(&local)?;
        write_json(&local.join("confirmed.json"), self)
    }
}

fn check_version(dir: &Path, id: &str, version: u64) -> Result<()> {
    let meta = read_meta(dir, id)?;
    ensure!(
        meta.row.version == version,
        "report version changed; refresh before retrying"
    );
    Ok(())
}

pub fn confirm(root: &Path, id: &str, version: u64, undo: bool) -> Result<()> {
    let dir = artifact(root, id)?;
    let _lock = lock(root, true)?;
    check_version(&dir, id, version)?;
    let mut confirmed = Confirmations::load(root)?;
    if undo {
        confirmed.0.remove(id);
    } else {
        confirmed.0.insert(id.to_owned(), version);
    }
    confirmed.save(root)
}

pub fn seen(root: &Path, id: &str, observed: u64) -> Result<()> {
    let dir = artifact(root, id)?;
    let _lock = lock(root, true)?;
    let m = read_meta(&dir, id)?;
    let local = root.join(".local/seen");
    fs::create_dir_all(&local)?;
    write_json(&local.join(id), &observed.min(m.row.version))
}

pub(super) fn is_unseen(root: &Path, row: &Row) -> Result<bool> {
    let path = root.join(".local/seen").join(&row.id);
    match read_json::<u64>(&path) {
        Ok(version) => Ok(version != row.version),
        Err(e)
            if e.downcast_ref::<io::Error>()
                .is_some_and(|e| e.kind() == io::ErrorKind::NotFound) =>
        {
            Ok(true)
        }
        Err(e) => Err(e),
    }
}

pub fn count_unseen(root: &Path) -> Result<usize> {
    let Some(_lock) = lock(root, false)? else {
        return Ok(0);
    };
    let confirmed = Confirmations::load(root)?;
    let mut count = 0;
    for e in index(root)? {
        if !confirmed.contains(&e.row) && is_unseen(root, &e.row)? {
            count += 1;
        }
    }
    Ok(count)
}

pub fn delete(root: &Path, id: &str, version: u64) -> Result<()> {
    let dir = artifact(root, id)?;
    let _lock = lock(root, true)?;
    let parent = root.join("a");
    // Never follow a redirected artifact tree or delete source_path / draft_paths.
    ensure!(
        fs::symlink_metadata(&parent)?.is_dir()
            && fs::symlink_metadata(&dir)?.is_dir()
            && regular_file(&dir.join("meta.json")),
        "not a stored report directory"
    );
    check_version(&dir, id, version)?;
    let mut rows = index(root)?;
    rows.retain(|entry| entry.row.id != id);
    let mut confirmed = Confirmations::load(root)?;
    let local = root.join(".local");
    let claims = local.join("claims");
    let deleted = local.join("deleted");
    for path in [&local, &local.join("seen"), &claims, &deleted] {
        if path.try_exists()? {
            ensure!(
                fs::symlink_metadata(path)?.is_dir(),
                "invalid local state directory"
            );
        }
    }
    let mut cleanup = vec![local.join("seen").join(id), local.join("inbox.json")];
    if claims.try_exists()? {
        for entry in fs::read_dir(claims)? {
            let entry = entry?;
            if entry
                .file_name()
                .to_str()
                .and_then(split_id)
                .is_some_and(|(owner, _)| owner == id)
            {
                cleanup.push(entry.path());
            }
        }
    }
    for path in &cleanup {
        ensure!(
            !path.try_exists()? || regular_file(path),
            "invalid local state file: {}",
            path.display()
        );
    }

    // Detach the complete tree in one rename. Index rebuild ignores the staging directory.
    let removed = tempfile::Builder::new()
        .prefix(".delete-")
        .tempdir_in(parent)?;
    mark_index_dirty(root)?;
    // A late delivery poll must distinguish permanent deletion from a transient read failure.
    // This empty marker is consulted only when the report directory is absent.
    if dir.join("comments").try_exists()? {
        fs::create_dir_all(&deleted)?;
        atomic(&deleted.join(id), |_| Ok(()))?;
    }
    fs::rename(&dir, removed.path().join(id))?;
    finish_index(root, &rows);

    // Never report a committed deletion as a failed request. Attempt all remaining cleanup.
    if let Err(e) = removed.close() {
        eprintln!("ade: warning: report file cleanup failed: {e}");
    }
    if confirmed.0.remove(id).is_some()
        && let Err(e) = confirmed.save(root)
    {
        eprintln!("ade: warning: confirmation cleanup failed: {e:#}");
    }
    for path in cleanup {
        if let Err(e) = fs::remove_file(&path)
            && e.kind() != io::ErrorKind::NotFound
        {
            eprintln!("ade: warning: cleanup failed for {}: {e}", path.display());
        }
    }
    Ok(())
}
