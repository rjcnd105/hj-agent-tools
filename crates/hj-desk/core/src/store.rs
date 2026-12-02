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
    let file = File::open(dir.join(format!("{name}.json"))).ok()?;
    let stored: Stored<T> = serde_json::from_reader(BufReader::new(file)).ok()?;
    (stored.version == version).then_some(stored)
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
