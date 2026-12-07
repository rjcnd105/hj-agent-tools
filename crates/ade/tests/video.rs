use image::{AnimationDecoder, ImageDecoder, codecs::webp::WebPDecoder, metadata::LoopCount};
use serde_json::{Value, json};
use std::{
    fs::{self, File},
    io::{self, BufReader, Write},
    path::{Path, PathBuf},
    process::{Command, Output},
};

const HEADER: &str = "# Video fixture\n> The clip records the run.\nstatus: done\nask: none\nrisk: none\ngaps: none\n\n";

struct Case {
    temp: tempfile::TempDir,
    report: PathBuf,
    store: PathBuf,
}

impl Case {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        Self {
            report: temp.path().join("report.ade.md"),
            store: temp.path().join("store with spaces"),
            temp,
        }
    }

    fn command(&self, path: &Path) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_ade"));
        cmd.arg("--store")
            .arg(&self.store)
            .env_remove("HC_TERMINAL_ID")
            .env("PATH", path);
        cmd
    }

    fn write(&self, body: &str) {
        fs::write(&self.report, format!("{HEADER}{body}\n")).unwrap();
    }

    fn publish(&self, path: &Path) -> Output {
        self.command(path)
            .arg("publish")
            .arg(&self.report)
            .output()
            .unwrap()
    }

    fn view(&self, id: &str, cache: &Path) -> Value {
        serde_json::from_str(pass(
            &self
                .command(Path::new(""))
                .args(["view", id, "--json", "--cache"])
                .arg(cache)
                .output()
                .unwrap(),
        ))
        .unwrap()
    }
}

fn pass(out: &Output) -> &str {
    assert!(out.status.success(), "{}", stderr(out));
    std::str::from_utf8(&out.stdout).unwrap().trim()
}

fn stderr(out: &Output) -> &str {
    std::str::from_utf8(&out.stderr).unwrap()
}

fn ffmpeg_available() -> bool {
    match Command::new("ffmpeg").arg("-version").output() {
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            // Write directly to stderr so cargo test shows this even with capture on.
            writeln!(
                io::stderr().lock(),
                "skipping video render test: ffmpeg not on PATH"
            )
            .unwrap();
            false
        }
        out => {
            pass(&out.unwrap());
            true
        }
    }
}

fn ffmpeg(args: &[&str], output: &Path) {
    pass(
        &Command::new("ffmpeg")
            .args(["-hide_banner", "-v", "error", "-nostdin", "-y"])
            .args(args)
            .arg(output)
            .output()
            .unwrap(),
    );
}

fn clip(path: &Path, source: &str) {
    ffmpeg(&["-f", "lavfi", "-i", source, "-c:v", "mpeg4"], path);
}

fn item(view: &Value) -> &Value {
    &view["sections"][0]["blocks"][0]
}

fn cached(cache: &Path, value: &Value, suffix: &str) -> PathBuf {
    let name = value.as_str().unwrap();
    let (hash, ext) = name.split_once('.').unwrap();
    assert_eq!(ext, suffix);
    assert_eq!(hash.len(), 64);
    assert!(hash.bytes().all(|b| b.is_ascii_hexdigit()));
    let path = cache.join(name);
    assert!(path.is_file(), "{}", path.display());
    path
}

#[test]
fn video_view_schema_1_golden_and_preview_bounds() {
    if !ffmpeg_available() {
        return;
    }
    let c = Case::new();
    let source = c.temp.path().join("clip.mp4");
    clip(&source, "testsrc2=s=1344x96:r=16:d=7");
    c.write("![Recorded run](clip.mp4)");
    let published = c.publish(Path::new(&std::env::var_os("PATH").unwrap()));
    let id = pass(&published);
    assert!(
        !stderr(&published).contains("video-preview"),
        "{}",
        stderr(&published)
    );
    let cache = c.temp.path().join("cache");
    let view = c.view(id, &cache);
    assert_eq!(view["schema"], 1);
    let item = item(&view);
    let video = &item["video"];
    let original = cached(&cache, &video["file"], "mp4");
    let poster = cached(&cache, &video["poster"], "png");
    let preview = cached(&cache, &video["preview"], "webp");
    assert_eq!(item["src"], video["poster"]);
    assert_eq!(fs::read(original).unwrap(), fs::read(&source).unwrap());
    assert_eq!(image::image_dimensions(&poster).unwrap().0, 1280);
    let expected = c.temp.path().join("expected.png");
    ffmpeg(
        &[
            "-ss",
            "1",
            "-i",
            source.to_str().unwrap(),
            "-vf",
            "scale=1280:-1",
            "-frames:v",
            "1",
            "-update",
            "1",
        ],
        &expected,
    );
    assert_eq!(
        image::open(poster).unwrap().into_rgb8(),
        image::open(expected).unwrap().into_rgb8()
    );
    let decoder = WebPDecoder::new(BufReader::new(File::open(preview).unwrap())).unwrap();
    assert_eq!(decoder.dimensions().0, 640);
    assert!(decoder.has_animation());
    assert!(matches!(decoder.loop_count(), LoopCount::Infinite));
    let mut total = 0;
    let mut frames = 0;
    for frame in decoder.into_frames() {
        let (ms, den) = frame.unwrap().delay().numer_denom_ms();
        assert_eq!((ms, den), (125, 1));
        total += ms;
        frames += 1;
    }
    assert_eq!((frames, total), (48, 6000));

    // Normalize generated IDs and filenames. Encoded bytes can differ between ffmpeg builds.
    let mut normalized = item.clone();
    assert!(item["id"].as_str().unwrap().starts_with("b-"));
    normalized["id"] = json!("<block-id>");
    for (key, value) in [
        ("file", "<sha256>.mp4"),
        ("poster", "<sha256>.png"),
        ("preview", "<sha256>.webp"),
    ] {
        normalized["video"][key] = json!(value);
    }
    normalized["src"] = normalized["video"]["poster"].clone();
    assert_eq!(
        normalized,
        serde_json::from_str::<Value>(include_str!("golden/video-item.json")).unwrap()
    );
}

#[test]
fn shorter_video_uses_the_first_frame_for_its_poster() {
    if !ffmpeg_available() {
        return;
    }
    let c = Case::new();
    let source = c.temp.path().join("short.MOV");
    clip(&source, "testsrc2=s=160x90:r=16:d=0.75");
    c.write("![Recorded run](short.MOV)");
    let published = c.publish(Path::new(&std::env::var_os("PATH").unwrap()));
    let cache = c.temp.path().join("cache");
    let view = c.view(pass(&published), &cache);
    let video = &item(&view)["video"];
    assert_eq!(video["duration_ms"], 750);
    cached(&cache, &video["file"], "mov");
    cached(&cache, &video["preview"], "webp");
    let poster = cached(&cache, &video["poster"], "png");
    let expected = c.temp.path().join("expected.png");
    ffmpeg(
        &[
            "-i",
            source.to_str().unwrap(),
            "-frames:v",
            "1",
            "-update",
            "1",
        ],
        &expected,
    );
    assert_eq!(
        image::open(poster).unwrap().into_rgb8(),
        image::open(expected).unwrap().into_rgb8()
    );
}

#[test]
fn a_static_capture_keeps_its_poster_without_claiming_an_animated_preview() {
    if !ffmpeg_available() {
        return;
    }
    let c = Case::new();
    let source = c.temp.path().join("capture.mp4");
    clip(&source, "color=blue:s=320x180:r=24:d=3");
    c.write("![clip](capture.mp4)");
    let published = c.publish(Path::new(&std::env::var_os("PATH").unwrap()));
    let id = pass(&published);
    let cache = c.temp.path().join("cache");
    let view = c.view(id, &cache);
    let item = item(&view);
    let video = &item["video"];
    assert_eq!(video["duration_ms"], 3000);
    assert_eq!(video["preview"], Value::Null);
    assert_eq!(item["src"], video["poster"]);
    assert_eq!(
        image::image_dimensions(cached(&cache, &video["poster"], "png")).unwrap(),
        (320, 180)
    );
    assert_eq!(
        fs::read(cached(&cache, &video["file"], "mp4")).unwrap(),
        fs::read(source).unwrap()
    );
    assert!(stderr(&published).contains("warn: video-preview:"));
    assert!(stderr(&published).contains("| fix: install ffmpeg"));
    assert!(
        view["warnings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|w| w["code"] == "video-preview")
    );
}

#[test]
fn no_ffmpeg_preserves_the_source_and_warns() {
    let c = Case::new();
    fs::write(
        c.temp.path().join("clip.webm"),
        b"stored even without a decoder",
    )
    .unwrap();
    c.write("![Recorded run](clip.webm)");
    let published = c.publish(Path::new(""));
    let id = pass(&published);
    assert!(stderr(&published).contains("warn: video-preview:"));
    assert!(stderr(&published).contains("| fix: install ffmpeg"));
    let cache = c.temp.path().join("cache");
    let view = c.view(id, &cache);
    let item = item(&view);
    let video = &item["video"];
    assert_eq!(
        fs::read(cached(&cache, &video["file"], "webm")).unwrap(),
        b"stored even without a decoder"
    );
    for key in ["poster", "preview", "duration_ms"] {
        assert_eq!(video.get(key), Some(&Value::Null));
    }
    assert_eq!(item["src"], Value::Null);
    assert!(
        view["warnings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|w| w["code"] == "video-preview")
    );
}

#[test]
fn ffmpeg_failure_keeps_the_original_and_clears_both_derivatives() {
    if !ffmpeg_available() {
        return;
    }
    let c = Case::new();
    fs::write(c.temp.path().join("bad.m4v"), b"not a video").unwrap();
    c.write("![Recorded run](bad.m4v)");
    let published = c.publish(Path::new(&std::env::var_os("PATH").unwrap()));
    let id = pass(&published);
    assert!(stderr(&published).contains("warn: video-preview:"));
    assert!(stderr(&published).contains("| fix: install ffmpeg"));
    let cache = c.temp.path().join("cache");
    let view = c.view(id, &cache);
    let video = &item(&view)["video"];
    cached(&cache, &video["file"], "m4v");
    assert_eq!(video["poster"], Value::Null);
    assert_eq!(video["preview"], Value::Null);
}

#[test]
fn check_warns_for_missing_and_non_file_targets() {
    let c = Case::new();
    fs::create_dir(c.temp.path().join("dir.mov")).unwrap();
    c.write("![Missing](missing.mp4)\n\n![Directory](dir.mov)");
    let checked = c
        .command(Path::new(""))
        .arg("check")
        .arg(&c.report)
        .output()
        .unwrap();
    pass(&checked);
    let err = stderr(&checked);
    assert_eq!(err.matches("warn: image:").count(), 2, "{err}");
    assert!(
        err.contains("warn: image: video is not a readable local file: missing.mp4"),
        "{err}"
    );
    assert!(
        err.contains("warn: image: video is not a readable local file: dir.mov"),
        "{err}"
    );
    assert!(!c.store.exists());
}

#[test]
fn publish_refuses_oversized_video_without_replacing_current_version() {
    let c = Case::new();
    c.write("Original body.");
    let first = c.publish(Path::new(""));
    let id = pass(&first);
    File::create(c.temp.path().join("large.mp4"))
        .unwrap()
        .set_len(200_000_001)
        .unwrap();
    c.write("![Too large](large.mp4)");
    let out = c.publish(Path::new(""));
    assert!(!out.status.success());
    assert!(
        stderr(&out).contains("200000001 bytes; limit is 200 MB"),
        "{}",
        stderr(&out)
    );
    let view = c.view(id, &c.temp.path().join("cache"));
    assert_eq!(view["version"], 1);
    assert_eq!(item(&view)["kind"], "prose");
    assert!(!c.store.join("a").join(id).join("assets").exists());
}

#[test]
fn oversized_second_video_leaves_no_assets_from_the_rejected_revision() {
    if !ffmpeg_available() {
        return;
    }
    let c = Case::new();
    c.write("Original body.");
    let first = c.publish(Path::new(""));
    let id = pass(&first);
    clip(&c.temp.path().join("ok.mp4"), "testsrc2=s=320x180:r=24:d=3");
    File::create(c.temp.path().join("big.mp4"))
        .unwrap()
        .set_len(200_000_001)
        .unwrap();
    c.write("![Fits](ok.mp4)\n\n![Too large](big.mp4)");
    let out = c.publish(Path::new(&std::env::var_os("PATH").unwrap()));
    assert!(!out.status.success());
    assert!(
        stderr(&out).contains("big.mp4: video is 200000001 bytes"),
        "{}",
        stderr(&out)
    );
    let artifact = c.store.join("a").join(id);
    assert_eq!(c.view(id, &c.temp.path().join("cache"))["version"], 1);
    assert!(
        !artifact.join("assets").exists(),
        "the rejected revision exposed earlier attachments"
    );
    assert!(!artifact.join("v/2").exists());
}

#[cfg(unix)]
#[test]
fn open_passes_only_an_owned_regular_asset_to_the_opener() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let c = Case::new();
    fs::write(c.temp.path().join("clip.mp4"), b"source video").unwrap();
    c.write("![Recorded run](clip.mp4)");
    let published = c.publish(Path::new(""));
    let id = pass(&published);
    let view = c.view(id, &c.temp.path().join("cache"));
    let name = item(&view)["video"]["file"].as_str().unwrap();
    let assets = fs::canonicalize(&c.store)
        .unwrap()
        .join("a")
        .join(id)
        .join("assets");

    let bin = c.temp.path().join("bin");
    fs::create_dir(&bin).unwrap();
    let opener = bin.join(if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    });
    fs::write(&opener, "#!/bin/sh\nprintf '%s\\n' \"$#\" \"$1\"\n").unwrap();
    fs::set_permissions(&opener, fs::Permissions::from_mode(0o755)).unwrap();
    let open = |id: &str, name: &str| {
        c.command(&bin)
            .args(["open", id, "--asset", name])
            .output()
            .unwrap()
    };
    let response = open(id, name);
    assert_eq!(
        pass(&response),
        format!("1\n{}", assets.join(name).display())
    );

    // A valid asset name does not grant access across artifacts, even within this same store.
    let other = c.temp.path().join("other.ade.md");
    fs::write(&other, format!("{HEADER}No assets.\n")).unwrap();
    let other = c
        .command(Path::new(""))
        .arg("publish")
        .arg(other)
        .output()
        .unwrap();
    let other = pass(&other);
    let out = open(other, name);
    assert!(!out.status.success() && out.stdout.is_empty());
    assert!(stderr(&out).contains("not an asset of artifact"));
    for path in [
        format!("../{name}"),
        assets.join(name).display().to_string(),
    ] {
        let out = open(id, &path);
        assert!(!out.status.success() && out.stdout.is_empty());
        assert!(stderr(&out).contains("invalid asset name"));
    }
    let spoof = format!("{}.mp4", "a".repeat(64));
    symlink(c.temp.path().join("clip.mp4"), assets.join(&spoof)).unwrap();
    assert!(!open(id, &spoof).status.success());
    let outside = c.temp.path().join("outside-assets");
    fs::rename(&assets, &outside).unwrap();
    symlink(&outside, &assets).unwrap();
    assert!(!open(id, name).status.success());
}
