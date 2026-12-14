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

/// What the writer is told, and what an agent reads when it writes by itself.
pub const GUIDE: &str = include_str!("write/guide.md");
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
    let material = read(material)?;
    let mut source = ask(writer, &material)?;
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
    let list: String = found
        .iter()
        .filter(|d| d.code != "no-mark")
        .map(|d| format!("{d}\n"))
        .collect();
    if !list.is_empty() {
        let fixed = ask(
            writer,
            &format!(
                "{material}\n\nPrevious draft:\n{source}\n\n`ade check` diagnostics (fix all errors and warnings, keep natural Korean, output ONLY the complete fixed `.ade.md`):\n{list}"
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

fn read(material: &[PathBuf]) -> Result<String> {
    let mut parts = Vec::new();
    for path in material {
        let (name, text) = if path == Path::new("-") {
            let mut text = String::new();
            io::stdin().read_to_string(&mut text)?;
            ("notes from the agent that did the work".into(), text)
        } else {
            let text =
                fs::read_to_string(path).with_context(|| format!("read {}", path.display()))?;
            (path.display().to_string(), text)
        };
        ensure!(!text.trim().is_empty(), "{name} is empty");
        parts.push(format!("Source file: {name}\n\n{text}"));
    }
    Ok(parts.join("\n\n"))
}

/// `openai-codex/gpt-6.3-astra:medium` is shown on the card as `gpt-6.3-astra`.
pub fn label(writer: &str) -> String {
    let model = writer.rsplit('/').next().unwrap_or(writer);
    model.split(':').next().unwrap_or(model).to_owned()
}

fn ask(writer: &str, prompt: &str) -> Result<String> {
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
        .args(["--append-system-prompt", "", "--system-prompt", GUIDE])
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
