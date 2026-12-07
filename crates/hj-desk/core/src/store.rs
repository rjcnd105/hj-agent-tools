//! Versioned JSON read models. Readers only open the final name.

use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::fs::{self, File};
use std::io::{self, BufReader, BufWriter, Write};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, Serialize, Deserialize)]
pub struct Stored<T> {
    pub version: u32,
    pub written_at: i64,
    pub data: T,
}

/// Write a complete file before publishing it. Calls for one name must be serialized.
pub fn save<T: Serialize>(dir: &Path, name: &str, version: u32, data: &T) -> io::Result<()> {
    fs::create_dir_all(dir)?;
    let tmp = dir.join(format!("{name}.json.tmp"));
    // A previous crash could have left the temporary name behind.
    match fs::remove_file(&tmp) {
        Ok(()) => {}
        Err(err) if err.kind() == io::ErrorKind::NotFound => {}
        Err(err) => return Err(err),
    }
    let mut options = File::options();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    let mut file = BufWriter::new(options.open(&tmp)?);
    let written_at = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |time| time.as_secs() as i64);
    serde_json::to_writer(&mut file, &Stored { version, written_at, data })?;
    file.flush()?;
    file.get_ref().sync_all()?;
    fs::rename(tmp, dir.join(format!("{name}.json")))
}

pub fn load<T: DeserializeOwned>(dir: &Path, name: &str, version: u32) -> Option<Stored<T>> {
    load_versions(dir, name, &[version])
}

/// Read the final file once and accept it only if its version is in `versions`.
pub fn load_versions<T: DeserializeOwned>(dir: &Path, name: &str, versions: &[u32]) -> Option<Stored<T>> {
    let file = File::open(dir.join(format!("{name}.json"))).ok()?;
    let stored: Stored<T> = serde_json::from_reader(BufReader::new(file)).ok()?;
    versions.contains(&stored.version).then_some(stored)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip() {
        let dir = tempfile::tempdir().unwrap();
        assert!(load::<Vec<u8>>(dir.path(), "desk", 1).is_none());
        save(dir.path(), "desk", 1, &vec![1, 2, 3]).unwrap();
        let stored = load::<Vec<u8>>(dir.path(), "desk", 1).unwrap();
        assert_eq!(stored.data, vec![1, 2, 3]);
        assert!(stored.written_at > 0);
    }

    #[test]
    fn different_version_is_a_miss() {
        let dir = tempfile::tempdir().unwrap();
        save(dir.path(), "desk", 1, &23).unwrap();
        assert!(load::<u32>(dir.path(), "desk", 2).is_none());
        assert!(dir.path().join("desk.json").is_file());
    }

    #[test]
    fn version_allowlist_deserializes_the_payload_once() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        static PARSES: AtomicUsize = AtomicUsize::new(0);
        struct Counted(u32);
        impl<'de> Deserialize<'de> for Counted {
            fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                PARSES.fetch_add(1, Ordering::Relaxed);
                u32::deserialize(deserializer).map(Self)
            }
        }

        let dir = tempfile::tempdir().unwrap();
        for (version, accepted) in [(7, true), (6, true), (5, true), (4, false), (8, false)] {
            save(dir.path(), "desk", version, &23).unwrap();
            PARSES.store(0, Ordering::Relaxed);
            let stored = load_versions::<Counted>(dir.path(), "desk", &[7, 6, 5]);
            assert_eq!(stored.map(|stored| (stored.version, stored.data.0)), accepted.then_some((version, 23)));
            let parses = PARSES.load(Ordering::Relaxed);
            if accepted {
                assert_eq!(parses, 1, "when loading version {version}");
            } else {
                assert!(parses <= 1, "when rejecting version {version}, parsed {parses} times");
            }
        }
    }

    #[test]
    fn truncated_file_is_a_miss() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("desk.json");
        fs::write(&path, b"{\"version\":1,").unwrap();
        assert!(load::<u32>(dir.path(), "desk", 1).is_none());
        assert!(path.is_file());
    }

    #[test]
    fn unpublished_temporary_file_does_not_hide_the_previous_snapshot() {
        let dir = tempfile::tempdir().unwrap();
        save(dir.path(), "desk", 1, &23).unwrap();
        fs::write(dir.path().join("desk.json.tmp"), b"{\"version\":1,").unwrap();
        assert_eq!(load::<u32>(dir.path(), "desk", 1).unwrap().data, 23);
        save(dir.path(), "desk", 1, &42).unwrap();
        assert_eq!(load::<u32>(dir.path(), "desk", 1).unwrap().data, 42);
    }
}
