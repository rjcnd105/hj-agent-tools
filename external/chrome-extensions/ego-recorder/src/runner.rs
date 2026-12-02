//! `ego-rec test` and `ego-rec run`: pipes a script to `ego-browser nodejs`, scrubs its output,
//! and keeps the ledger that stops a payment from repeating after an unknown outcome.

use crate::classify::spec_for_key;
use crate::compile::script_rec;
use crate::flow::{FieldKind, Meta};
use crate::keychain::{self, Vault};
use crate::scrub::{Scrubber, SecretTable};
use crate::store::{Store, now_ms, write_private};
use crate::view::slug;
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;

const UNKNOWN_EXIT: i32 = 3;
const REFUSED_EXIT: i32 = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ts_rs::TS)]
#[ts(export)]
#[serde(rename_all = "snake_case")]
pub enum RunStatus {
    Started,
    Ok,
    Unknown,
    Failed,
}

#[derive(Serialize, Deserialize)]
struct LedgerLine {
    t: f64,
    status: RunStatus,
}

/// A recording's run history, named by its slug: `<name>.jsonl` statuses, `<name>.lock` held
/// while a run goes, and `<name>.log` with the last run's scrubbed output. Moving or renaming a
/// compiled script keeps them; a script of no recording keeps its own, named by its file stem.
pub struct Ledger {
    path: PathBuf,
    lock: PathBuf,
    pub log: PathBuf,
}

impl Ledger {
    pub fn for_script(store: &Store, script: &Path) -> Result<Self> {
        let stem = script
            .file_stem()
            .and_then(|s| s.to_str())
            .context("script has no name")?;
        let own = Self::named(store, stem);
        let meta = fs::read_to_string(script)
            .ok()
            .and_then(|text| store.meta(script_rec(&text)?).ok());
        let Some(meta) = meta else {
            return Ok(own);
        };
        let ledger = Self::for_recording(store, &meta);
        // A script named apart from its recording once kept its own history.
        if own.path != ledger.path && own.path.exists() && !ledger.path.exists() {
            fs::copy(&own.path, &ledger.path)?;
        }
        Ok(ledger)
    }

    pub fn for_recording(store: &Store, meta: &Meta) -> Self {
        Self::named(store, &slug(meta))
    }

    fn named(store: &Store, name: &str) -> Self {
        let runs = store.root.join("runs");
        Self {
            path: runs.join(format!("{name}.jsonl")),
            lock: runs.join(format!("{name}.lock")),
            log: runs.join(format!("{name}.log")),
        }
    }

    /// When the last run started or ended, and how.
    pub fn last_entry(&self) -> Option<(f64, RunStatus)> {
        let text = fs::read_to_string(&self.path).ok()?;
        let line: LedgerLine = serde_json::from_str(text.lines().last()?).ok()?;
        Some((line.t, line.status))
    }

    pub fn last(&self) -> Option<RunStatus> {
        self.last_entry().map(|(_, status)| status)
    }

    /// Held for the whole run, so a second run of the script, from a terminal or the popup, refuses.
    fn lock(&self) -> Result<Option<File>> {
        let file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .mode(0o600)
            .open(&self.lock)?;
        match file.try_lock() {
            Ok(()) => Ok(Some(file)),
            Err(TryLockError::WouldBlock) => Ok(None),
            Err(TryLockError::Error(error)) => Err(error.into()),
        }
    }

    pub fn running(&self) -> bool {
        File::open(&self.lock).is_ok_and(|file| file.try_lock().is_err())
    }

    /// The line of the last run's log that says why it did not finish.
    pub fn note(&self) -> Option<String> {
        let text = fs::read_to_string(&self.log).ok()?;
        let line = text
            .lines()
            .find(|l| l.starts_with("FAILED ") || l.starts_with("ego-rec: "))?;
        Some(line.chars().take(200).collect())
    }

    pub fn append(&self, status: RunStatus) -> Result<()> {
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .mode(0o600)
            .open(&self.path)?;
        let mut line = serde_json::to_vec(&LedgerLine {
            t: now_ms(),
            status,
        })?;
        line.push(b'\n');
        Ok(file.write_all(&line)?)
    }

    /// Only `started` and `unknown` can mean money moved without us knowing.
    pub fn refusal(&self, again: bool) -> Option<String> {
        let status = self
            .last()
            .filter(|s| matches!(s, RunStatus::Started | RunStatus::Unknown))?;
        if again {
            return None;
        }
        Some(format!(
            "Refusing to run: the last run ended {status:?}. Verify whether it paid, then rerun with --again."
        ))
    }
}

pub fn parse_params(params: &[String]) -> Result<BTreeMap<String, String>> {
    params
        .iter()
        .map(|param| {
            let (key, value) = param
                .split_once('=')
                .with_context(|| format!("--param {param} is not k=v"))?;
            Ok((key.to_string(), value.to_string()))
        })
        .collect()
}

fn output_scrubber(store: &Store, vault: &dyn Vault, rec: &str) -> Result<Scrubber> {
    let flow = store.flow(rec)?;
    let mut table = SecretTable::default();
    for (key, value) in keychain::scope_values(vault, &flow.scope)? {
        let kind = spec_for_key(&key).map_or(FieldKind::Plain, |s| s.kind);
        table.add_secret(&key, &value, kind);
    }
    Ok(table.scrubber())
}

type Log = Option<Arc<Mutex<File>>>;

fn forward(
    source: impl Read + Send + 'static,
    mut sink: impl Write + Send + 'static,
    scrubber: Arc<Scrubber>,
    log: Log,
) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        let mut reader = BufReader::new(source);
        let mut line = Vec::new();
        while reader.read_until(b'\n', &mut line).is_ok_and(|n| n > 0) {
            let clean = scrubber.bytes(&line);
            let _ = sink.write_all(&clean);
            let _ = sink.flush();
            if let Some(log) = &log
                && let Ok(mut file) = log.lock()
            {
                let _ = file.write_all(&clean);
            }
            line.clear();
        }
    })
}

/// How a run looks to whoever watches it. Neither changes what the steps do.
#[derive(Debug, Clone, Copy)]
pub struct Playback {
    /// Replays the recorded pauses at this rate; without it, each step starts as soon as the page
    /// allows.
    pub speed: Option<f64>,
    /// Runs in a new window in front of the user, since ego lite hides an agent's own space.
    pub show: bool,
}

/// Runs the script and returns its exit code.
pub fn execute(
    store: &Store,
    vault: &dyn Vault,
    script_path: &Path,
    params: &[String],
    stop_before_at_most_once: bool,
    playback: Playback,
    log: Log,
) -> Result<i32> {
    let script = fs::read_to_string(script_path)
        .with_context(|| format!("reading {}", script_path.display()))?;
    let rec = script_rec(&script)
        .context("not a compiled ego-rec script: no REC header")?
        .to_string();
    let scrubber = Arc::new(output_scrubber(store, vault, &rec)?);

    // `ego-browser nodejs` hides the shell environment, so the script receives what it needs here.
    let mut env: BTreeMap<String, String> = BTreeMap::new();
    for name in ["HOME", "EGO_REC_HOME", "EGO_REC_KEYCHAIN_SERVICE"] {
        if let Ok(value) = std::env::var(name) {
            env.insert(name.to_string(), value);
        }
    }
    let injected = json!({
        "args": parse_params(params)?,
        "stopBeforeAtMostOnce": stop_before_at_most_once,
        "speed": playback.speed,
        "show": playback.show,
        "bin": std::env::current_exe()?,
        "env": env,
    });

    let mut child = Command::new("ego-browser")
        .arg("nodejs")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("starting ego-browser; is it installed?")?;
    let mut stdin = child.stdin.take().context("child stdin")?;
    let source = format!("globalThis.__egoRec = {injected};\n{script}");
    let writer = thread::spawn(move || stdin.write_all(source.as_bytes()));
    let out = forward(
        child.stdout.take().context("child stdout")?,
        std::io::stdout(),
        scrubber.clone(),
        log.clone(),
    );
    let err = forward(
        child.stderr.take().context("child stderr")?,
        std::io::stderr(),
        scrubber,
        log,
    );
    let status = child.wait()?;
    let _ = writer.join();
    let _ = out.join();
    let _ = err.join();
    Ok(status.code().unwrap_or(1))
}

pub fn run(
    store: &Store,
    vault: &dyn Vault,
    script: &Path,
    params: &[String],
    again: bool,
    playback: Playback,
) -> Result<i32> {
    let ledger = Ledger::for_script(store, script)?;
    let Some(_lock) = ledger.lock()? else {
        eprintln!("Refusing to run: {} is already running.", script.display());
        return Ok(REFUSED_EXIT);
    };
    if let Some(message) = ledger.refusal(again) {
        eprintln!("{message}");
        return Ok(REFUSED_EXIT);
    }
    let log = Arc::new(Mutex::new(
        OpenOptions::new()
            .create(true)
            .truncate(true)
            .write(true)
            .mode(0o600)
            .open(&ledger.log)?,
    ));
    ledger.append(RunStatus::Started)?;
    let code = match execute(
        store,
        vault,
        script,
        params,
        false,
        playback,
        Some(log.clone()),
    ) {
        Ok(code) => code,
        Err(error) => {
            if let Ok(mut file) = log.lock() {
                let _ = writeln!(file, "ego-rec: {error:#}");
            }
            ledger.append(RunStatus::Failed)?;
            return Err(error);
        }
    };
    ledger.append(match code {
        0 => RunStatus::Ok,
        UNKNOWN_EXIT => RunStatus::Unknown,
        _ => RunStatus::Failed,
    })?;
    Ok(code)
}

pub fn compile_to(store: &Store, rec: &str, output: &Path) -> Result<()> {
    if store.is_recording(rec)? {
        bail!("recording {rec} is still running");
    }
    let script = crate::compile::compile(&store.meta(rec)?, &store.flow(rec)?)?;
    if let Some(parent) = output.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent)?;
    }
    write_private(output, script.as_bytes())
}

fn is_script_of(path: &Path, rec: &str) -> bool {
    fs::read_to_string(path).is_ok_and(|text| script_rec(&text) == Some(rec))
}

/// The linked script, while it is still a compiled script of this recording.
pub fn linked_script(store: &Store, rec: &str) -> Result<Option<PathBuf>> {
    Ok(store.script_link(rec)?.filter(|p| is_script_of(p, rec)))
}

/// The script a link still names after it moved, went, or became another recording's.
pub fn broken_link(store: &Store, rec: &str) -> Result<Option<PathBuf>> {
    Ok(store.script_link(rec)?.filter(|p| !is_script_of(p, rec)))
}

/// The script the popup's run button runs: the linked one, or a fresh compile kept beside a
/// recording never linked. A broken link refuses, since the script it named may hold edits.
pub fn script_for(store: &Store, rec: &str) -> Result<PathBuf> {
    if let Some(script) = linked_script(store, rec)? {
        return Ok(script);
    }
    if let Some(gone) = broken_link(store, rec)? {
        bail!(
            "the linked script {} is gone or no longer this recording's; link one with `ego-rec compile {rec} -o <file>`",
            gone.display()
        );
    }
    let script = store
        .existing_dir(rec)?
        .join(format!("{}.mjs", slug(&store.meta(rec)?)));
    compile_to(store, rec, &script)?;
    Ok(script)
}

/// The ledger of the script `script_for` would run, without compiling one.
pub fn recording_ledger(store: &Store, meta: &Meta, linked: Option<&Path>) -> Result<Ledger> {
    match linked {
        Some(script) => Ledger::for_script(store, script),
        None => Ok(Ledger::for_recording(store, meta)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ledger() -> (tempfile::TempDir, Ledger) {
        let tmp = tempfile::tempdir().unwrap();
        let store = Store::at(tmp.path().join("home")).unwrap();
        let ledger = Ledger::for_script(&store, Path::new("automations/shop.mjs")).unwrap();
        (tmp, ledger)
    }

    #[test]
    fn past_success_and_plain_failure_do_not_block() {
        let (_tmp, ledger) = ledger();
        assert!(ledger.refusal(false).is_none());
        ledger.append(RunStatus::Ok).unwrap();
        assert!(ledger.refusal(false).is_none());
        ledger.append(RunStatus::Failed).unwrap();
        assert!(ledger.refusal(false).is_none());
    }

    #[test]
    fn unknown_or_interrupted_runs_block_until_again() {
        let (_tmp, ledger) = ledger();
        ledger.append(RunStatus::Unknown).unwrap();
        assert!(ledger.refusal(false).is_some());
        assert!(ledger.refusal(true).is_none());
        ledger.append(RunStatus::Started).unwrap();
        assert!(
            ledger.refusal(false).is_some(),
            "a run that never recorded its end may have paid"
        );
    }

    #[test]
    fn a_running_script_holds_its_lock() {
        let (_tmp, ledger) = ledger();
        assert!(!ledger.running());
        let held = ledger.lock().unwrap().expect("free lock");
        assert!(ledger.running());
        assert!(ledger.lock().unwrap().is_none(), "a second run must refuse");
        drop(held);
        assert!(!ledger.running());
    }

    fn recorded(tmp: &tempfile::TempDir) -> (Store, Meta) {
        let store = Store::at(tmp.path().join("home")).unwrap();
        let meta = Meta {
            id: "6a1b2c3d".into(),
            title: "t".into(),
            goal: None,
            start_url: "https://a.test".into(),
            scope: "a.test".into(),
            created_at: 0.0,
            schema: crate::flow::SCHEMA,
        };
        let dir = store.rec_dir(&meta.id).unwrap();
        crate::store::mkdir_private(&dir).unwrap();
        fs::write(dir.join("meta.json"), serde_json::to_vec(&meta).unwrap()).unwrap();
        (store, meta)
    }

    #[test]
    fn a_moved_script_keeps_its_recordings_unknown_outcome() {
        let tmp = tempfile::tempdir().unwrap();
        let (store, meta) = recorded(&tmp);
        let script = tmp.path().join("checkout.mjs");
        fs::write(&script, "const REC = \"6a1b2c3d\";\n").unwrap();
        // History kept under the script's own name before ledgers followed the recording.
        Ledger::named(&store, "checkout")
            .append(RunStatus::Unknown)
            .unwrap();
        assert!(
            Ledger::for_script(&store, &script)
                .unwrap()
                .refusal(false)
                .is_some()
        );

        let moved = tmp.path().join("elsewhere.mjs");
        fs::rename(&script, &moved).unwrap();
        assert!(
            Ledger::for_script(&store, &moved)
                .unwrap()
                .refusal(false)
                .is_some()
        );
        assert!(
            Ledger::for_recording(&store, &meta)
                .refusal(false)
                .is_some()
        );
    }

    #[test]
    fn a_broken_link_refuses_instead_of_compiling_a_stand_in() {
        let tmp = tempfile::tempdir().unwrap();
        let (store, _meta) = recorded(&tmp);
        let script = tmp.path().join("checkout.mjs");
        fs::write(&script, "const REC = \"6a1b2c3d\";\n").unwrap();
        store.link_script("6a1b2c3d", &script).unwrap();
        assert_eq!(script_for(&store, "6a1b2c3d").unwrap(), script);

        fs::remove_file(&script).unwrap();
        let error = script_for(&store, "6a1b2c3d").unwrap_err().to_string();
        assert!(error.contains("checkout.mjs"), "{error}");
        assert_eq!(broken_link(&store, "6a1b2c3d").unwrap(), Some(script));
    }

    #[test]
    fn note_is_the_failure_line_of_the_log() {
        let (_tmp, ledger) = ledger();
        assert_eq!(ledger.note(), None);
        fs::write(
            &ledger.log,
            "already logged in\nFAILED at step 3: timeout\n- button \"Pay\"\n",
        )
        .unwrap();
        assert_eq!(ledger.note().as_deref(), Some("FAILED at step 3: timeout"));
    }

    #[test]
    fn params_parse_as_key_value() {
        let parsed = parse_params(&["qty=2".to_string(), "a=b=c".to_string()]).unwrap();
        assert_eq!(parsed["qty"], "2");
        assert_eq!(parsed["a"], "b=c");
        assert!(parse_params(&["nope".to_string()]).is_err());
    }
}
