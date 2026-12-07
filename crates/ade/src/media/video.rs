use super::{Picture, StagedAssets, readable_local};
use anyhow::{Context, Result, bail, ensure};
use image::{AnimationDecoder, codecs::webp::WebPDecoder, metadata::LoopCount};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File},
    io::{Cursor, Read, Seek},
    path::Path,
    process::{Command, ExitStatus, Stdio},
    sync::LazyLock,
    time::Duration,
};
use wait_timeout::ChildExt;

const MAX_BYTES: u64 = 200_000_000;
pub const PREVIEW_FIX: &str =
    "install ffmpeg with libwebp_anim or check that ffmpeg can decode the video";

#[derive(Clone, Default, Deserialize, Serialize)]
pub struct Video {
    pub poster: Option<String>,
    pub preview: Option<String>,
    pub duration_ms: Option<u64>,
}

#[derive(Debug)]
pub struct TooLarge(u64);
impl std::fmt::Display for TooLarge {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "video is {} bytes; limit is 200 MB ({MAX_BYTES} bytes)",
            self.0
        )
    }
}
impl std::error::Error for TooLarge {}

pub fn extension(ext: &str) -> Option<&'static str> {
    ["mp4", "mov", "m4v", "webm"]
        .into_iter()
        .find(|name| name.eq_ignore_ascii_case(ext))
}

pub(super) fn load(
    assets: Option<&StagedAssets>,
    base: &Path,
    target: &str,
    ext: &str,
) -> Result<Picture> {
    let src = readable_local(base, target, "video")?;
    let mut input = File::open(&src)
        .with_context(|| format!("video is not a readable local file: {target}"))?;
    let size = input.metadata()?.len();
    if size > MAX_BYTES {
        return Err(TooLarge(size).into());
    }
    let mut picture = Picture {
        name: None,
        w: 0,
        h: 0,
        note: None,
        image_dir: Some(base.to_owned()),
        video: Some(Video::default()),
    };
    let Some(assets) = assets else {
        return Ok(picture);
    };
    let name = {
        let mut bytes = Vec::with_capacity(size as usize);
        input.by_ref().take(MAX_BYTES + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 > MAX_BYTES {
            return Err(TooLarge(input.metadata()?.len().max(bytes.len() as u64)).into());
        }
        assets.put(&bytes, ext)?
    };
    let stored = fs::canonicalize(assets.path(&name))?;
    picture.name = Some(name);
    let video = picture.video.as_mut().unwrap();
    // A failed preview does not roll back the source or any metadata ffmpeg was able to read.
    let render = (|| -> Result<(Vec<u8>, Vec<u8>)> {
        let temp = tempfile::tempdir()?;
        let preview = temp.path().join("preview.webp");
        let mut log = tempfile::tempfile()?;
        let status = run(ffmpeg(&stored)
            .args([
                "-vf",
                "fps=8:eof_action=pass,scale=min(640\\,iw):-1",
                "-t",
                "6",
                "-c:v",
                "libwebp_anim",
                "-loop",
                "0",
            ])
            .arg(&preview)
            .stderr(log.try_clone()?))?;
        log.rewind()?;
        let mut header = Vec::new();
        log.take(64 * 1024).read_to_end(&mut header)?;
        let (duration_ms, w, h) = metadata(&String::from_utf8_lossy(&header));
        video.duration_ms = duration_ms;
        picture.w = w;
        picture.h = h;
        ensure!(
            status.success(),
            "ffmpeg could not encode the WebP preview ({status})"
        );
        let preview = fs::read(preview).context("ffmpeg did not write a WebP preview")?;
        ensure!(!preview.is_empty(), "ffmpeg did not write a WebP preview");

        let poster = temp.path().join("poster.png");
        let first = duration_ms.is_some_and(|ms| ms <= 1000);
        let present = render_poster(&stored, &poster, if first { "0" } else { "1" })?;
        if !present && !first {
            // Some containers do not declare a duration, or the video track ends before the audio.
            render_poster(&stored, &poster, "0")?;
        }
        let png = fs::read(&poster).context("ffmpeg did not write a poster frame")?;
        ensure!(!png.is_empty(), "ffmpeg did not write a poster frame");
        Ok((png, preview))
    })();
    match render {
        Ok((png, preview)) => {
            video.poster = Some(assets.put(&png, "png")?);
            match looping_webp(&preview) {
                Ok(()) => video.preview = Some(assets.put(&preview, "webp")?),
                Err(err) => picture.note = Some(format!("{target}: {err:#}; showing the poster")),
            }
        }
        Err(err) => picture.note = Some(format!("{target}: {err:#}")),
    }
    Ok(picture)
}

fn looping_webp(bytes: &[u8]) -> Result<()> {
    // libwebp_anim can emit a still image if the input frames are identical.
    let decoder =
        WebPDecoder::new(Cursor::new(bytes)).context("ffmpeg did not produce a valid WebP")?;
    ensure!(
        decoder.has_animation() && matches!(decoder.loop_count(), LoopCount::Infinite),
        "ffmpeg did not produce a looping WebP animation"
    );
    Ok(())
}

fn ffmpeg(input: &Path) -> Command {
    let mut cmd = Command::new("ffmpeg");
    cmd.args([
        "-hide_banner",
        "-nostdin",
        "-nostats",
        "-y",
        "-protocol_whitelist",
        "file",
        "-format_whitelist",
        "mov,matroska,webm,m4v",
        "-i",
    ])
    .arg(input)
    .args(["-map", "0:V:0", "-an", "-sn", "-dn"])
    .stdin(Stdio::null())
    .stdout(Stdio::null())
    .stderr(Stdio::null());
    cmd
}

fn run(cmd: &mut Command) -> Result<ExitStatus> {
    let mut child = cmd.spawn().context("could not start ffmpeg")?;
    match child.wait_timeout(Duration::from_secs(30)) {
        Ok(Some(status)) => Ok(status),
        result => {
            let _ = child.kill();
            let _ = child.wait();
            result?;
            bail!("ffmpeg timed out");
        }
    }
}

fn render_poster(src: &Path, dest: &Path, at: &str) -> Result<bool> {
    let status = run(ffmpeg(src)
        .args([
            "-ss",
            at,
            "-vf",
            "scale=min(1280\\,iw):-1",
            "-frames:v",
            "1",
            "-update",
            "1",
        ])
        .arg(dest))?;
    ensure!(
        status.success(),
        "ffmpeg could not encode a poster ({status})"
    );
    Ok(fs::metadata(dest).is_ok_and(|m| m.len() > 0))
}

fn metadata(log: &str) -> (Option<u64>, u32, u32) {
    // Derive this from ffmpeg's input header so ffprobe isn't another required executable.
    static DIMS: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r"(?:^|[\s,])([1-9][0-9]*)x([1-9][0-9]*)(?:[\s,]|$)").unwrap()
    });
    let input = log
        .lines()
        .take_while(|line| !line.starts_with("Stream mapping:"));
    let duration = input.clone().find_map(|line| {
        let t = line
            .trim_start()
            .strip_prefix("Duration: ")?
            .split(',')
            .next()?;
        let (h, rest) = t.split_once(':')?;
        let (m, s) = rest.split_once(':')?;
        let secs = h.parse::<u32>().ok()? as f64 * 3600.
            + m.parse::<u32>().ok()? as f64 * 60.
            + s.parse::<f64>().ok()?;
        (secs.is_finite() && secs >= 0.).then(|| (secs * 1000.).round() as u64)
    });
    let (w, h) = input
        .filter(|line| {
            line.trim_start().starts_with("Stream #0:")
                && line.contains(": Video: ")
                && !line.ends_with(" (attached pic)")
        })
        .find_map(|line| {
            let dims = DIMS.captures(line)?;
            Some((dims[1].parse().ok()?, dims[2].parse().ok()?))
        })
        .unwrap_or_default();
    (duration, w, h)
}
