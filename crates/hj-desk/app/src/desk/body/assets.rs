//! The selected Ticket's attachment bytes. Disk operations and decoding belong on the worker.

use crate::model::Backend;
use gpui_kit::{Image, ImageFormat, RenderImage};
use hj_desk_core::{
    config::Tracker,
    ticket::{ATTACHMENT_LIMIT, Attachment, TrackerSource},
};
use image::{Frame, ImageReader, Limits};
use std::{
    collections::hash_map::DefaultHasher,
    fs::{self, File},
    hash::{Hash, Hasher},
    io::{Cursor, Read as _, Write as _},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::SystemTime,
};

const CACHE_LIMIT: u64 = 128 * 1024 * 1024;
const DECODE_LIMIT: u64 = 80 * 1024 * 1024;
const MAX_DIMENSION: u32 = 8192;
const RENDER_DIMENSION: u32 = 1800;
pub(super) const MAX_PREVIEW_BYTES: usize = RENDER_DIMENSION as usize * RENDER_DIMENSION as usize * 4;
static DISK: Mutex<()> = Mutex::new(());

#[derive(Clone)]
pub(super) struct Preview {
    pub render: Arc<RenderImage>,
    pub format: ImageFormat,
}

impl Preview {
    pub(super) fn bytes(&self) -> usize {
        self.render.as_bytes(0).map_or(0, <[u8]>::len)
    }
}

#[derive(Clone)]
pub(super) struct Files {
    source: TrackerSource,
    namespace: String,
    root: PathBuf,
}

impl Files {
    pub(super) fn new(state: &Path, source: TrackerSource, tracker: &Tracker) -> Self {
        Self { root: state.join("cache/ticket-attachments"), namespace: serde_json::to_string(tracker).expect("Tracker connection is serializable"), source }
    }

    pub(super) fn preview(&self, backend: &Backend, file: &Attachment) -> Option<Preview> {
        if !file.can_preview() {
            return None;
        }
        let path = self.path(file.id.as_deref()?);
        if let Some(bytes) = Self::read(&path)
            && let Some(preview) = decode(&bytes)
        {
            return Some(preview);
        }
        let bytes = self.fetch(backend, file)?;
        let preview = decode(&bytes)?;
        self.store(&path, &bytes, CACHE_LIMIT);
        Some(preview)
    }

    pub(super) fn image(&self, backend: &Backend, file: &Attachment, format: ImageFormat) -> Option<Image> {
        let path = self.path(file.id.as_deref()?);
        let matches = |bytes: &[u8]| image_format(bytes).is_some_and(|(known, _)| known == format);
        if let Some(bytes) = Self::read(&path).filter(|bytes| matches(bytes)) {
            return Some(Image::from_bytes(format, bytes));
        }
        let bytes = self.fetch(backend, file)?;
        if !matches(&bytes) || decode(&bytes).is_none() {
            return None;
        }
        self.store(&path, &bytes, CACHE_LIMIT);
        Some(Image::from_bytes(format, bytes))
    }

    fn fetch(&self, backend: &Backend, file: &Attachment) -> Option<Vec<u8>> {
        let tracker = backend.trackers.in_tracker(&self.source.desk, &self.source.id).ok()?;
        tracker.attachment(file).ok().filter(|bytes| bytes.len() as u64 <= ATTACHMENT_LIMIT)
    }

    fn path(&self, id: &str) -> PathBuf {
        let mut hash = DefaultHasher::new();
        (&self.source.desk, &self.source.id, &self.namespace, id).hash(&mut hash);
        self.root.join(format!("{:016x}.asset", hash.finish()))
    }

    fn read(path: &Path) -> Option<Vec<u8>> {
        let _guard = DISK.lock().ok()?;
        let file = File::open(path).ok()?;
        if file.metadata().ok()?.len() > ATTACHMENT_LIMIT {
            return None;
        }
        let mut bytes = Vec::new();
        (&file).take(ATTACHMENT_LIMIT + 1).read_to_end(&mut bytes).ok()?;
        if bytes.len() as u64 > ATTACHMENT_LIMIT {
            return None;
        }
        let _ = file.set_modified(SystemTime::now());
        Some(bytes)
    }

    fn store(&self, path: &Path, bytes: &[u8], limit: u64) {
        let Ok(_guard) = DISK.lock() else { return };
        if bytes.len() as u64 > limit || fs::create_dir_all(&self.root).is_err() {
            return;
        }
        let Ok(mut tmp) = tempfile::NamedTempFile::new_in(&self.root) else { return };
        if tmp.write_all(bytes).is_err() || tmp.persist(path).is_err() {
            return;
        }
        let Ok(entries) = fs::read_dir(&self.root) else { return };
        let mut files: Vec<_> = entries
            .flatten()
            .filter_map(|entry| {
                let path = entry.path();
                if path.extension()? != "asset" {
                    return None;
                }
                let metadata = entry.metadata().ok()?;
                metadata.is_file().then(|| (metadata.modified().unwrap_or(SystemTime::UNIX_EPOCH), metadata.len(), path))
            })
            .collect();
        files.sort_unstable_by(|a, b| (a.2 == path, a.0, &a.2).cmp(&(b.2 == path, b.0, &b.2)));
        let mut size = files.iter().map(|(_, len, _)| len).sum::<u64>();
        for (_, len, file) in files {
            if size <= limit {
                break;
            }
            if fs::remove_file(file).is_ok() {
                size -= len;
            }
        }
    }
}

fn image_format(bytes: &[u8]) -> Option<(ImageFormat, image::ImageFormat)> {
    let format = image::guess_format(bytes).ok()?;
    let clipboard = match format {
        image::ImageFormat::Png => ImageFormat::Png,
        image::ImageFormat::Jpeg => ImageFormat::Jpeg,
        image::ImageFormat::Gif => ImageFormat::Gif,
        image::ImageFormat::WebP => ImageFormat::Webp,
        _ => return None,
    };
    Some((clipboard, format))
}

fn decode(bytes: &[u8]) -> Option<Preview> {
    let (format, decoder) = image_format(bytes)?;
    let mut reader = ImageReader::with_format(Cursor::new(bytes), decoder);
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_DIMENSION);
    limits.max_image_height = Some(MAX_DIMENSION);
    limits.max_alloc = Some(DECODE_LIMIT);
    reader.limits(limits);
    let decoded = reader.decode().ok()?;
    let decoded = if decoded.width().max(decoded.height()) > RENDER_DIMENSION { decoded.thumbnail(RENDER_DIMENSION, RENDER_DIMENSION) } else { decoded };
    let mut rgba = decoded.into_rgba8();
    for pixel in rgba.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
    Some(Preview { render: Arc::new(RenderImage::new([Frame::new(rgba)])), format })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disk_cap_evicts_least_recent_use_and_namespaces_trackers() {
        let temp = tempfile::tempdir().unwrap();
        let a = Files::new(temp.path(), TrackerSource::new("A", "jira"), &Tracker::jira("one.example.org", "example@example.org"));
        let b = Files::new(temp.path(), TrackerSource::new("A", "jira"), &Tracker::jira("two.example.org", "example@example.org"));
        let first = a.path("100");
        let second = a.path("200");
        let third = a.path("300");
        assert_ne!(first, b.path("100"));
        assert_eq!(a.path("../../100").parent(), Some(a.root.as_path()));
        a.store(&first, b"1234", 8);
        a.store(&second, b"abcd", 8);
        let old = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(10);
        for path in [&first, &second] {
            File::open(path).unwrap().set_modified(old).unwrap();
        }
        assert_eq!(Files::read(&first).unwrap(), b"1234");
        a.store(&third, b"5678", 8);
        assert!(first.is_file() && third.is_file());
        assert!(!second.exists());
    }
}
