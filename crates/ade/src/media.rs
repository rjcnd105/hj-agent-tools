use crate::{
    model::{BlockData, Document},
    report::{self, Diagnostic, Level},
    store,
};
use anyhow::{Context, Result, bail, ensure};
use image::{ImageFormat, ImageReader};
use serde::{Deserialize, Serialize};
use std::{
    cell::RefCell,
    collections::{BTreeMap, HashMap},
    fs,
    io::{self, Cursor, Read},
    marker::PhantomData,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::LazyLock,
    time::Duration,
};
use wait_timeout::ChildExt;

const MAX_IMAGE_BYTES: u64 = 50 * 1024 * 1024;

thread_local! {
    static EXTRA_ASSETS: RefCell<BTreeMap<String, PathBuf>> = const { RefCell::new(BTreeMap::new()) };
}

/// Thread-pinned RAII guard (`!Send`) for `--asset id=path` overrides.
pub struct AssetScope {
    prev: BTreeMap<String, PathBuf>,
    _not_send: PhantomData<*const ()>,
}
impl Drop for AssetScope {
    fn drop(&mut self) {
        EXTRA_ASSETS.with(|slot| *slot.borrow_mut() = std::mem::take(&mut self.prev));
    }
}

/// Scope `--asset id=path` overrides for the current publish/check invocation.
pub fn bind_named_assets(assets: BTreeMap<String, PathBuf>) -> AssetScope {
    let prev = EXTRA_ASSETS.with(|slot| std::mem::replace(&mut *slot.borrow_mut(), assets));
    AssetScope {
        prev,
        _not_send: PhantomData,
    }
}

fn named_asset_path(id: &str) -> Option<PathBuf> {
    EXTRA_ASSETS.with(|slot| slot.borrow().get(id).cloned())
}

mod video;

#[derive(Clone, Default, Deserialize, Serialize)]
pub struct Media {
    pub items: BTreeMap<String, Picture>,
}
#[derive(Clone, Deserialize, Serialize)]
pub struct Picture {
    pub name: Option<String>,
    pub w: u32,
    pub h: u32,
    pub note: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    image_dir: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub video: Option<video::Video>,
}
impl Picture {
    fn missing(note: impl Into<String>) -> Self {
        Self {
            name: None,
            w: 0,
            h: 0,
            note: Some(note.into()),
            image_dir: None,
            video: None,
        }
    }
}

pub fn asset_name(name: &str) -> bool {
    name.split_once('.').is_some_and(|(hash, ext)| {
        hash.len() == 64
            && hash.bytes().all(|b| b.is_ascii_hexdigit())
            && (matches!(ext, "png" | "jpg" | "gif" | "webp" | "svg")
                || video::extension(ext).is_some())
    })
}

pub fn cache(dir: &Path, name: &str, cache: &Path) -> Result<()> {
    ensure!(asset_name(name), "invalid asset name");
    let src = dir.join("assets").join(name);
    let dst = cache.join(name);
    if store::regular_file(&dst) {
        return Ok(());
    }
    ensure!(
        store::regular_file(&src),
        "not a regular asset: {}",
        src.display()
    );
    fs::create_dir_all(cache)?;
    match fs::hard_link(&src, &dst) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists && store::regular_file(&dst) => Ok(()),
        Err(_) => store::put_asset_from(&dst, fs::File::open(src)?),
    }
}
// Keep new files private until every attachment and the revision have been prepared.
pub struct StagedAssets {
    live: PathBuf,
    pending: tempfile::TempDir,
}

impl StagedAssets {
    fn new(dir: &Path) -> Result<Self> {
        Ok(Self {
            live: dir.join("assets"),
            pending: tempfile::Builder::new()
                .prefix(".assets-")
                .tempdir_in(dir)?,
        })
    }

    fn path(&self, name: &str) -> PathBuf {
        let live = self.live.join(name);
        if store::regular_file(&live) {
            live
        } else {
            self.pending.path().join(name)
        }
    }

    fn put(&self, bytes: &[u8], ext: &str) -> Result<String> {
        let name = format!("{}.{}", store::asset_key(bytes), ext);
        store::put_asset(&self.path(&name), bytes)?;
        Ok(name)
    }

    pub fn commit(self) -> Result<()> {
        let mut entries = fs::read_dir(self.pending.path())?.peekable();
        if entries.peek().is_some() {
            fs::create_dir_all(&self.live)?;
            for entry in entries {
                let entry = entry?;
                fs::rename(entry.path(), self.live.join(entry.file_name()))?;
            }
        }
        Ok(())
    }
}

fn svg_dimensions(src: &str) -> Result<(u32, u32)> {
    let doc = roxmltree::Document::parse(src).context("invalid SVG")?;
    let root = doc.root_element();
    ensure!(root.tag_name().name() == "svg", "not an SVG document");
    let number = |s: &str| {
        s.strip_suffix("px")
            .unwrap_or(s)
            .trim()
            .parse::<f64>()
            .ok()
            .filter(|n| n.is_finite() && *n > 0. && *n <= u32::MAX as f64)
            .map(|n| n.round().max(1.) as u32)
    };
    let box_dims = root
        .attribute("viewBox")
        .and_then(|v| {
            let nums: Vec<_> = v
                .split(|c: char| c.is_whitespace() || c == ',')
                .filter(|c| !c.is_empty())
                .collect();
            (nums.len() == 4).then(|| (number(nums[2]), number(nums[3])))
        })
        .unwrap_or_default();
    Ok((
        root.attribute("width")
            .and_then(number)
            .or(box_dims.0)
            .unwrap_or(640),
        root.attribute("height")
            .and_then(number)
            .or(box_dims.1)
            .unwrap_or(400),
    ))
}
fn svg_asset(assets: Option<&StagedAssets>, src: &str) -> Result<Picture> {
    let (w, h) = svg_dimensions(src)?;
    Ok(Picture {
        name: assets.map(|a| a.put(src.as_bytes(), "svg")).transpose()?,
        w,
        h,
        note: None,
        image_dir: None,
        video: None,
    })
}
fn raster_ext(format: ImageFormat) -> Option<&'static str> {
    Some(match format {
        ImageFormat::Png => "png",
        ImageFormat::Jpeg => "jpg",
        ImageFormat::Gif => "gif",
        ImageFormat::WebP => "webp",
        _ => return None,
    })
}
fn readable_local(base: &Path, target: &str, kind: &str) -> Result<PathBuf> {
    let src = fs::canonicalize(base.join(target))
        .with_context(|| format!("{kind} is not a readable local file: {target}"))?;
    ensure!(
        src.starts_with(base),
        "{kind} must be inside the report's directory: {target}"
    );
    ensure!(
        src.is_file(),
        "{kind} is not a readable local file: {target}"
    );
    Ok(src)
}
fn image(assets: Option<&StagedAssets>, base: &Path, target: &str) -> Result<Picture> {
    let src = readable_local(base, target, "image")?;
    image_file(assets, Some(base), &src)
}

fn image_file(assets: Option<&StagedAssets>, origin: Option<&Path>, src: &Path) -> Result<Picture> {
    let file = fs::File::open(src)
        .with_context(|| format!("image is not a readable local file: {}", src.display()))?;
    ensure!(
        file.metadata()?.is_file(),
        "image is not a readable local file: {}",
        src.display()
    );
    let mut bytes = Vec::new();
    file.take(MAX_IMAGE_BYTES + 1).read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() as u64 <= MAX_IMAGE_BYTES,
        "image exceeds 50 MiB"
    );
    if src
        .extension()
        .and_then(|v| v.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("svg"))
    {
        let mut picture = svg_asset(assets, std::str::from_utf8(&bytes)?)?;
        picture.image_dir = origin.map(Path::to_owned);
        return Ok(picture);
    }
    let fmt = image::guess_format(&bytes).context("unrecognized image format")?;
    let ext = raster_ext(fmt).context("unsupported image format")?;
    let (w, h) = ImageReader::with_format(Cursor::new(&bytes), fmt).into_dimensions()?;
    Ok(Picture {
        name: assets.map(|a| a.put(&bytes, ext)).transpose()?,
        w,
        h,
        note: None,
        image_dir: origin.map(Path::to_owned),
        video: None,
    })
}

fn resolve_named_asset(
    assets: Option<&StagedAssets>,
    doc: &Document,
    id: &str,
) -> Result<Picture> {
    if let Some(path) = named_asset_path(id) {
        let canonical = fs::canonicalize(&path)
            .with_context(|| format!("asset:{id} is not readable: {}", path.display()))?;
        return image_file(assets, None, &canonical);
    }
    if let Some(inline) = doc.assets.get(id) {
        return svg_asset(assets, &inline.content);
    }
    bail!("unknown asset: asset:{id}")
}

fn inline_pelers(src: &str) -> String {
    static VARS: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r"(--_[a-z]+):\s*var\(--pelers-[a-z-]+,\s*([^)]+)\)").unwrap()
    });
    static REF: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r"var\((--_[a-z]+)\)").unwrap());
    static FALLBACK: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r"var\(--pelers-[a-z-]+,\s*([^)]+)\)").unwrap());
    let vars: BTreeMap<_, _> = VARS
        .captures_iter(src)
        .map(|m| (m.get(1).unwrap().as_str(), m.get(2).unwrap().as_str()))
        .collect();
    let src = REF.replace_all(src, |m: &regex::Captures<'_>| {
        vars.get(&m[1])
            .copied()
            .unwrap_or_else(|| m.get(0).unwrap().as_str())
            .to_owned()
    });
    FALLBACK.replace_all(&src, "$1").into_owned()
}
fn mermaid(assets: Option<&StagedAssets>, code: &str) -> Result<Picture> {
    let temp = tempfile::tempdir()?;
    let src = temp.path().join("in.mmd");
    fs::write(&src, code)?;
    for bin in ["pelers", "pele"] {
        let mut cmd = Command::new(bin);
        let out = if bin == "pelers" {
            cmd.arg("--out").arg(temp.path()).arg(&src);
            temp.path().join("in.svg")
        } else {
            let out = temp.path().join("out.svg");
            cmd.arg(&src).arg("-o").arg(&out);
            out
        };
        let process = cmd
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
        let mut child = match process {
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e.into()),
            Ok(c) => c,
        };
        match child.wait_timeout(Duration::from_secs(20)) {
            Ok(Some(status)) if status.success() => {
                return svg_asset(
                    assets,
                    &inline_pelers(&fs::read_to_string(&out).context("pelers did not write SVG")?),
                );
            }
            Ok(Some(_)) => bail!("pelers could not compile Mermaid"),
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                bail!("pelers timed out");
            }
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(e.into());
            }
        }
    }
    bail!("pelers not found")
}
fn warning(line: usize, code: &'static str, note: &str, fix: &str) -> Diagnostic {
    Diagnostic {
        line,
        level: Level::Warn,
        code,
        message: note.into(),
        fix: fix.into(),
    }
}

#[derive(Clone, Copy)]
pub enum MergeImage {
    Imported,
    Unchanged,
}

// By output byte offset. A changed image can retain its ID without retaining
// its asset, so only the merge's unchanged-content matches belong here.
pub type MergeImages = HashMap<usize, MergeImage>;

pub fn publish(
    dir: &Path,
    source: &Path,
    doc: &Document,
    prev: Option<(&Media, &Path)>,
    patched_block: Option<&str>,
    inherited_images: Option<&MergeImages>,
) -> Result<(Media, Vec<Diagnostic>, StagedAssets)> {
    let assets = StagedAssets::new(dir)?;
    let (media, diagnostics) = inspect(
        Some(&assets),
        source,
        doc,
        prev,
        patched_block,
        inherited_images,
    )?;
    Ok((media, diagnostics, assets))
}

pub fn check(source: &Path, doc: &Document) -> Result<Vec<Diagnostic>> {
    let source = fs::canonicalize(source)?;
    let (_, diagnostics) = inspect(None, &source, doc, None, None, None)?;
    Ok(diagnostics)
}

fn inspect(
    assets: Option<&StagedAssets>,
    source: &Path,
    doc: &Document,
    prev: Option<(&Media, &Path)>,
    patched_block: Option<&str>,
    inherited_images: Option<&MergeImages>,
) -> Result<(Media, Vec<Diagnostic>)> {
    let (prev, previous_source) = prev.unzip();
    let base = source.parent().context("report has no parent directory")?;
    let mut result = Media::default();
    let mut diagnostics = vec![];
    for block in doc.blocks() {
        if patched_block.is_some_and(|id| id != block.id) {
            if let Some(picture) = prev.and_then(|m| m.items.get(&block.id)) {
                result.items.insert(block.id.clone(), picture.clone());
            }
            continue;
        }
        let (picture, code, fix) = match &block.data {
            BlockData::Image { .. } => {
                let target = report::image_target(&block.source);
                let video_ext = target
                    .and_then(|p| Path::new(p).extension()?.to_str())
                    .and_then(video::extension);
                let missing = |note: String| {
                    let mut picture = Picture::missing(note);
                    picture.video = video_ext.map(|_| video::Video::default());
                    picture
                };
                let previous = |id: &str| -> Option<Picture> {
                    // A patched image can refer to a different file under the same ID.
                    if patched_block.is_some() {
                        return None;
                    }
                    let mut picture = prev?.items.get(id)?.clone();
                    picture.name.as_ref()?;
                    // Legacy media records predate the directory field. Keep
                    // that origin across subsequent publishes of a new draft.
                    if picture.image_dir.is_none() {
                        picture.image_dir =
                            previous_source.and_then(Path::parent).map(Path::to_owned);
                    }
                    Some(picture)
                };
                let available = |p: &Picture| {
                    assets
                        .zip(p.name.as_deref())
                        .is_some_and(|(a, name)| store::regular_file(&a.live.join(name)))
                };
                let inherited = inherited_images.and_then(|images| images.get(&block.bytes.start));
                let prior = if inherited_images.is_none() || inherited.is_some() {
                    previous(&block.id)
                } else {
                    None
                };
                let retain = prior.as_ref().is_some_and(|p| {
                    matches!(inherited, Some(MergeImage::Imported))
                        || p.image_dir.as_deref().is_some_and(|origin| origin != base)
                });
                let p = if retain {
                    prior.filter(available).unwrap_or_else(|| {
                        missing("previously published media asset is not available".into())
                    })
                } else {
                    // A changed reference must resolve on its own, even if
                    // the block kept its ID. Changed bytes in the original
                    // directory are still a deliberate asset update.
                    let loaded = target.context("image needs a path").and_then(|path| {
                        if let Some(asset_id) = path.strip_prefix("asset:") {
                            resolve_named_asset(assets, doc, asset_id)
                        } else {
                            match video_ext {
                                Some(ext) => video::load(assets, base, path, ext),
                                None => image(assets, base, path),
                            }
                        }
                    });
                    match loaded {
                        Ok(p) => p,
                        Err(e) if assets.is_some() && e.is::<video::TooLarge>() => {
                            return Err(e.context(format!(
                                "line {}: {}",
                                block.line,
                                target.unwrap()
                            )));
                        }
                        Err(e) => {
                            let retained = inherited_images.and_then(|_| prior.filter(available));
                            retained.unwrap_or_else(|| missing(e.to_string()))
                        }
                    }
                };
                let is_unknown_asset = p
                    .note
                    .as_deref()
                    .is_some_and(|n| n.starts_with("unknown asset:"));
                if is_unknown_asset {
                    (
                        p,
                        "unknown-asset",
                        "define ::asset id=<name> type=svg or pass --asset <name>=<path>",
                    )
                } else if target.is_some_and(|t| t.starts_with("asset:")) && p.note.is_some() {
                    (
                        p,
                        "asset-invalid",
                        "fix the SVG or image file bound to this asset:<id>",
                    )
                } else if p.video.is_some() && p.name.is_some() {
                    (p, "video-preview", video::PREVIEW_FIX)
                } else if video_ext.is_some() {
                    (
                        p,
                        "image",
                        "use a readable video path relative to the report, at most 200 MB",
                    )
                } else {
                    (
                        p,
                        "image",
                        "use a readable image path relative to the report",
                    )
                }
            }
            BlockData::Figure { lang, code, .. } => {
                let rendered = match lang.as_str() {
                    "mermaid" => mermaid(assets, code),
                    "svg" => svg_asset(assets, code),
                    _ => Err(anyhow::anyhow!(
                        "{lang} renderer unavailable; showing source"
                    )),
                };
                (
                    rendered.unwrap_or_else(|e| Picture::missing(e.to_string())),
                    "figure-fallback",
                    "install pelers for Mermaid, or supply a readable SVG",
                )
            }
            _ => continue,
        };
        if let Some(note) = &picture.note {
            diagnostics.push(warning(block.line, code, note, fix));
        }
        if assets.is_some() {
            result.items.insert(block.id.clone(), picture);
        }
    }
    Ok((result, diagnostics))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn pelers_fallbacks_are_inlined_and_unicode_preserved() {
        let s = r##"<svg style="--_red:var(--pelers-red,#c22)"><text fill="var(--_red)" style="font-family:var(--pelers-font,sans-serif)">검증</text></svg>"##;
        let output = inline_pelers(s);
        assert!(output.contains("검증"));
        assert!(output.contains("fill=\"#c22\""));
        assert!(!output.contains("var("));
        assert_eq!(svg_dimensions(&output).unwrap(), (640, 400));
    }
}
