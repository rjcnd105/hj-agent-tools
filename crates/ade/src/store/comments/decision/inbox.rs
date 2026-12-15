//! Read-through cache. Never consult it to validate a mutation. Thread records
//! are append-only and form.json is atomically replaced, so two stats suffice.
use super::*;

#[derive(PartialEq, Deserialize, Serialize)]
struct Stamp {
    modified: SystemTime,
    size: u64,
    #[cfg(unix)]
    inode: u64,
}

fn stamp(path: &Path) -> Result<Option<Stamp>> {
    let m = match fs::metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    Ok(Some(Stamp {
        modified: m.modified()?,
        size: m.len(),
        #[cfg(unix)]
        inode: std::os::unix::fs::MetadataExt::ino(&m),
    }))
}

#[derive(PartialEq, Deserialize, Serialize)]
struct Fingerprint {
    projection: u8,
    version: u64,
    comments: Option<Stamp>,
    form: Option<Stamp>,
}

#[derive(Deserialize, Serialize)]
struct Entry {
    fingerprint: Fingerprint,
    cards: Vec<Card>,
}

pub fn list(root: &Path, state: &str, since_ms: Option<u64>) -> Result<Value> {
    let Some(_lock) = lock(root, false)? else {
        return Ok(json!({"v":1, "cards":[]}));
    };
    let rows = index(root)?;
    let path = root.join(".local/inbox.json");
    let mut cache: HashMap<String, Entry> = fs::read(&path)
        .ok()
        .and_then(|data| serde_json::from_slice(&data).ok())
        .unwrap_or_default();
    let mut changed = cache.len() != rows.len();
    let mut current = HashMap::with_capacity(rows.len());
    for entry in &rows {
        let row = &entry.row;
        let dir = artifact(root, &row.id)?;
        let fingerprint = Fingerprint {
            projection: 2,
            version: row.version,
            comments: stamp(&dir.join("comments"))?,
            form: stamp(&dir.join("form.json"))?,
        };
        let entry = match cache.remove(&row.id) {
            Some(entry) if entry.fingerprint == fingerprint => entry,
            _ => {
                changed = true;
                Entry {
                    fingerprint,
                    cards: Report::load(root, &row.id)?.cards()?,
                }
            }
        };
        current.insert(&row.id, entry);
    }
    if changed && fs::create_dir_all(path.parent().unwrap()).is_ok() {
        // A read-only cache must not hide answers from the caller.
        let _ = write_json(&path, &current);
    }
    let mut cards = Vec::new();
    for entry in &rows {
        for mut card in current.remove(&entry.row.id).unwrap().cards {
            // Filter before reading claims: active refreshes never open history receipts.
            let include = match state {
                "active" => matches!(card.state.as_str(), "open" | "answered"),
                "all" => true,
                _ => card.state == state,
            };
            if include && since_ms.is_none_or(|ms| card.updated_ms >= ms) {
                card.refresh_delivery(root)?;
                cards.push(card);
            }
        }
    }
    Ok(json!({"v":1, "cards":cards}))
}
