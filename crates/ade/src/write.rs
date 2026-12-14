//! `ade write`: one isolated model call turns material into a checked draft.
//!
//! The writer sees only the guide and the material: no tools, no agent harness,
//! no session. That isolation is what makes a report cheap, so keep it.
//! The caller compares the draft with the material and then publishes it, so a
//! wrong number never becomes a version.

use crate::{media, report, store};
use anyhow::{Context, Result, anyhow, bail, ensure};
use std::{
    fs,
    io::{self, Read, Seek, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::Duration,
};
use wait_timeout::ChildExt;

/// What the writer is told about long material, and what an agent reads when it
/// writes by itself. Short material gets `BASE` alone, so it stays as cheap.
pub const GUIDE: &str = concat!(
    include_str!("write/guide.md"),
    "\n",
    include_str!("write/long.md")
);
const BASE: &str = include_str!("write/guide.md");
/// Sources of this many bytes in total are long. Reports on four materials up
/// to 2 KB lost 1 fact in 12 runs; on one of 16 KB they lost 12 in 3 runs.
const LONG_BYTES: usize = 8 * 1024;
/// Pi model as `provider/model:thinking`.
pub const WRITER: &str = "openai-codex/gpt-6.3-astra:medium";
/// Two calls fit in the five minutes the skill gives the command. The slowest
/// measured report (16 KB of material, both calls) took 69 seconds.
const TIMEOUT: Duration = Duration::from_secs(140);
const BY_HAND: &str = "fix: retry, or write the report yourself with `ade write --guide`";

pub struct Draft {
    pub source: String,
    pub found: Vec<report::Diagnostic>,
}

pub fn write(root: &Path, material: &[PathBuf], to: &Path, writer: &str) -> Result<Draft> {
    // Refuse before paying for a call: a file can hold edits nobody published,
    // and a path that published another report would add a version to that one.
    ensure!(
        fs::symlink_metadata(to).is_err(),
        "{} already exists; fix: pass a new file name to --to",
        to.display()
    );
    if let Some(id) = store::draft_owner(root, to)? {
        bail!(
            "{} already belongs to artifact {id}; fix: pass a new file name to --to",
            to.display()
        );
    }
    let (material, bytes) = read(material)?;
    // Chosen once: the fix prompt also carries a draft, which is not material.
    let guide = if bytes >= LONG_BYTES { GUIDE } else { BASE };
    let mut source = ask(writer, guide, &material)?;
    let folder = match to.parent() {
        Some(folder) if !folder.as_os_str().is_empty() => folder,
        _ => Path::new("."),
    };
    fs::create_dir_all(folder)?;
    // Both answers are checked in a private file, so `--to` is written once and
    // an edit made there meanwhile is never overwritten. Same folder: relative
    // image paths resolve as they will in the draft.
    let mut staged = tempfile::Builder::new()
        .prefix(".ade-write-")
        .suffix(".ade.md")
        .tempfile_in(folder)?;
    let mut found = check_as(&mut staged, &source)?;
    // Sent back, "no anomaly is marked" would only ask the writer to invent one.
    let found_for_writer = || found.iter().filter(|d| d.code != "no-mark");
    // The whole report is paid for again, up to 144 seconds and $0.46 on long
    // material. A number that appears twice does not stop the reader.
    if found_for_writer().any(|d| d.code != "dup-number") {
        let list: String = found_for_writer().map(|d| format!("{d}\n")).collect();
        let fixed = ask(
            writer,
            guide,
            &format!(
                "{material}\n\nPrevious draft:\n{source}\n\n`ade check` diagnostics (fix all errors and warnings, preserve unaffected facts, times and decisions, keep natural Korean, output ONLY the complete fixed `.ade.md`):\n{list}"
            ),
        );
        match fixed {
            Ok(fixed) => {
                let left = check_as(&mut staged, &fixed)?;
                if errors(&left) <= errors(&found) {
                    (source, found) = (fixed, left);
                } else {
                    fill(&mut staged, &source)?;
                }
            }
            // The first draft is whole; its diagnostics go to the caller.
            Err(e) => eprintln!("ade: warn: write-fix: {e:#}"),
        }
    }
    if let Err(e) = staged.persist_noclobber(to) {
        // The report is paid for. Leave it beside the file that took its name.
        let (_, kept) = e.file.keep()?;
        return Err(anyhow!(e.error).context(format!(
            "cannot create {}; the report is in {}",
            to.display(),
            kept.display()
        )));
    }
    Ok(Draft { source, found })
}

fn check_as(file: &mut tempfile::NamedTempFile, source: &str) -> Result<Vec<report::Diagnostic>> {
    fill(file, source)?;
    check(file.path())
}

fn fill(file: &mut tempfile::NamedTempFile, source: &str) -> Result<()> {
    file.as_file().set_len(0)?;
    file.rewind()?;
    Ok(file.write_all(source.as_bytes())?)
}

/// The publish gate, without the store.
pub fn check(file: &Path) -> Result<Vec<report::Diagnostic>> {
    let src = fs::read_to_string(file).with_context(|| format!("read {}", file.display()))?;
    let (doc, mut found) = report::parse(&src);
    if errors(&found) == 0 {
        found.extend(media::check(file, &doc)?);
        found.sort_by_key(|d| d.line);
    }
    Ok(found)
}

pub fn errors(found: &[report::Diagnostic]) -> usize {
    found
        .iter()
        .filter(|d| d.level == report::Level::Error)
        .count()
}

/// The material as one prompt, and how many bytes of it are source text.
fn read(material: &[PathBuf]) -> Result<(String, usize)> {
    let mut parts = Vec::new();
    let mut links = Vec::new();
    let mut bytes = 0;
    for path in material {
        let (name, text) = if path == Path::new("-") {
            let mut text = String::new();
            io::stdin().read_to_string(&mut text)?;
            ("notes from the agent that did the work".into(), text)
        } else {
            let text =
                fs::read_to_string(path).with_context(|| format!("read {}", path.display()))?;
            let display = path.display().to_string();
            if let Some(url) = file_url(path) {
                links.push(format!("- {display} -> {url}"));
            }
            (display, text)
        };
        ensure!(!text.trim().is_empty(), "{name} is empty");
        bytes += text.len();
        parts.push(format!("Source file: {name}\n\n{text}"));
    }
    if !links.is_empty() {
        parts.push(format!(
            "Source links (use these as clickable Markdown links in `## 출처`):\n{}",
            links.join("\n")
        ));
    }
    Ok((parts.join("\n\n"), bytes))
}

fn file_url(path: &Path) -> Option<String> {
    let abs = fs::canonicalize(path).ok().or_else(|| {
        if path.is_absolute() {
            Some(path.to_path_buf())
        } else {
            std::env::current_dir().ok().map(|cwd| cwd.join(path))
        }
    })?;
    let raw = abs.to_str()?;
    if !raw.starts_with('/') {
        return None;
    }
    let mut out = String::from("file://");
    for b in raw.bytes() {
        let safe = b.is_ascii_alphanumeric()
            || matches!(b, b'/' | b'.' | b'-' | b'_' | b'~' | b':');
        if safe {
            out.push(b as char);
        } else {
            use std::fmt::Write as _;
            let _ = write!(out, "%{b:02X}");
        }
    }
    Some(out)
}

/// `openai-codex/gpt-6.3-astra:medium` is shown on the card as `gpt-6.3-astra`.
pub fn label(writer: &str) -> String {
    let model = writer.rsplit('/').next().unwrap_or(writer);
    model.split(':').next().unwrap_or(model).to_owned()
}

fn ask(writer: &str, guide: &str, prompt: &str) -> Result<String> {
    // Files, not pipes: neither side can block on a full buffer, and the
    // material stays out of the process list.
    let mut input = tempfile::tempfile()?;
    input.write_all(prompt.as_bytes())?;
    input.rewind()?;
    let mut answer = tempfile::tempfile()?;
    let mut trouble = tempfile::tempfile()?;
    let folder = tempfile::tempdir()?;
    let mut child = Command::new("pi")
        .args(["--model", writer, "--print", "--mode", "text"])
        .args(["--no-session", "--no-approve", "--no-tools", "--no-mcp"])
        .args(["--no-extensions", "--no-skills", "--no-prompt-templates"])
        .args(["--no-themes", "--no-context-files"])
        // An empty addition keeps the user's APPEND_SYSTEM.md out of the call.
        .args(["--append-system-prompt", "", "--system-prompt", guide])
        .current_dir(folder.path())
        // The writer is not the agent of this terminal.
        .env_remove("HC_TERMINAL_ID")
        .stdin(input)
        .stdout(answer.try_clone()?)
        .stderr(Stdio::from(trouble.try_clone()?))
        .spawn()
        .with_context(|| format!("cannot start the writer `pi`; {BY_HAND}"))?;
    let status = child.wait_timeout(TIMEOUT)?;
    let Some(status) = status else {
        let _ = child.kill();
        let _ = child.wait();
        bail!(
            "the writer {writer} gave no report in {} seconds; {BY_HAND}",
            TIMEOUT.as_secs()
        );
    };
    let text = |file: &mut fs::File| -> Result<String> {
        let mut bytes = Vec::new();
        file.rewind()?;
        file.read_to_end(&mut bytes)?;
        Ok(String::from_utf8_lossy(&bytes).trim().to_owned())
    };
    let report = text(&mut answer)?;
    if !status.success() || report.is_empty() {
        let trouble = text(&mut trouble)?;
        let last = trouble.lines().last().unwrap_or("no message");
        bail!("the writer {writer} failed ({status}): {last}; {BY_HAND}");
    }
    Ok(unfenced(&report))
}

/// Models sometimes wrap a whole file in one code fence.
fn unfenced(report: &str) -> String {
    let inner = report
        .strip_prefix("```")
        .and_then(|rest| rest.split_once('\n'))
        .and_then(|(_, rest)| rest.strip_suffix("\n```"));
    format!("{}\n", inner.unwrap_or(report).trim())
}
