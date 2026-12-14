//! Filesystem events for settings and Git metadata, not edits to checked-out files.

use crate::git;
use crate::run::Runner;
use notify::{Event, RecommendedWatcher, RecursiveMode, Watcher};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::io::{ErrorKind, Read as _};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant};

const DEBOUNCE: Duration = Duration::from_millis(150);
const TREES: [&str; 4] = ["refs", "worktrees", "rebase-merge", "rebase-apply"];

#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct RepoChanged(pub String);

enum Input {
    Event(Event),
    Stop,
}

pub struct ConfigWatch {
    _watcher: RecommendedWatcher,
    changed: async_channel::Receiver<()>,
}

impl ConfigWatch {
    /// Watch both the link and its target through their parents so atomic
    /// saves do not strand a watch on an old inode. If a path is missing,
    /// signal when its first missing component appears. Rebind after each
    /// signal; read the file after binding to cover the rebind gap.
    pub fn start(path: &Path) -> notify::Result<Self> {
        let mut path = std::path::absolute(path)?;
        let mut dirs = BTreeSet::new();
        let mut targets = BTreeSet::new();
        // A config may link to another link, including a dangling one. Walk
        // the links rather than canonicalizing the entire file path at once.
        while let Some((dir, target)) = config_watch_parent(&path) {
            dirs.insert(dir);
            if !targets.insert(target.clone()) || targets.len() >= 40 {
                break;
            }
            let Ok(next) = std::fs::read_link(&target) else { break };
            path = target.parent().expect("absolute config file has a parent").join(next);
        }
        if dirs.is_empty() {
            return Err(notify::Error::path_not_found().add_path(path));
        }
        let (output, changed) = async_channel::bounded(1);
        let mut watcher: RecommendedWatcher = Watcher::new(
            move |event: notify::Result<Event>| {
                if let Ok(event) = event
                    && (event.need_rescan()
                        || (!event.kind.is_access() && event.paths.iter().any(|path| targets.iter().any(|target| target.starts_with(path)))))
                {
                    let _ = output.try_send(());
                }
            },
            notify::Config::default().with_fsevent_latency(Duration::from_millis(40)),
        )?;
        for dir in dirs {
            watcher.watch(&dir, RecursiveMode::NonRecursive)?;
        }
        Ok(Self { _watcher: watcher, changed })
    }

    pub async fn changed(&self) -> Option<()> {
        self.changed.recv().await.ok()
    }
}

fn config_watch_parent(path: &Path) -> Option<(PathBuf, PathBuf)> {
    path.ancestors().skip(1).find_map(|dir| {
        dir.canonicalize().ok().filter(|resolved| resolved.is_dir()).map(|resolved| {
            let target = resolved.join(path.strip_prefix(dir).expect("ancestor of config path"));
            (resolved, target)
        })
    })
}

pub struct GitWatch {
    stop: mpsc::Sender<Input>,
    events: async_channel::Receiver<Vec<RepoChanged>>,
}

impl GitWatch {
    /// Resolve both Git dirs: a linked checkout's HEAD/index live separately
    /// from the refs it shares with the main checkout. Call off the UI thread.
    pub fn start(runner: &dyn Runner, repos: impl IntoIterator<Item = (String, PathBuf)>) -> notify::Result<Self> {
        let mut by_dir: BTreeMap<PathBuf, BTreeSet<String>> = BTreeMap::new();
        for (id, path) in repos {
            let cmd = git::git(&path).args(["rev-parse", "--path-format=absolute", "--git-dir", "--git-common-dir"]);
            if let Ok(dirs) = runner.run(&cmd).and_then(|out| out.ok()) {
                for dir in dirs.lines().filter_map(|line| Path::new(line).canonicalize().ok()) {
                    by_dir.entry(dir).or_default().insert(id.clone());
                }
            }
        }
        let (stop, input) = mpsc::channel();
        let callback = stop.clone();
        let mut watcher: RecommendedWatcher = Watcher::new(
            move |event: notify::Result<Event>| {
                if let Ok(event) = event {
                    let _ = callback.send(Input::Event(event));
                }
            },
            notify::Config::default().with_fsevent_latency(Duration::from_millis(40)),
        )?;
        let mut trees = BTreeSet::new();
        for dir in by_dir.keys() {
            // Watch the parent of atomically replaced files, not their old inodes.
            let _ = watcher.watch(dir, RecursiveMode::NonRecursive);
            sync_trees(dir, &mut watcher, &mut trees);
        }
        let (output, events) = async_channel::unbounded();
        std::thread::Builder::new().name("hj-desk-git-watch".into()).spawn(move || {
            let mut pending = BTreeMap::<String, Instant>::new();
            let mut loose_refs = LooseRefs::new(256);
            loop {
                // Flush quiet repositories before reading another event, even if the queue is busy.
                let ready = take_ready(&mut pending, Instant::now());
                if !ready.is_empty() && output.try_send(ready).is_err() {
                    break;
                }
                let next = if let Some(deadline) = pending.values().min() {
                    match input.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                        Err(RecvTimeoutError::Timeout) => continue,
                        result => result.ok(),
                    }
                } else {
                    input.recv().ok()
                };
                let Some(Input::Event(event)) = next else { break };
                let rescan = event.need_rescan();
                if rescan {
                    loose_refs.clear();
                }
                for (dir, ids) in &by_dir {
                    let paths = || event.paths.iter().filter_map(|path| path.strip_prefix(dir).ok());
                    if rescan || paths().any(|path| TREES.iter().any(|tree| path == Path::new(tree))) {
                        sync_trees(dir, &mut watcher, &mut trees);
                    }
                    let delay = if rescan {
                        Some(DEBOUNCE)
                    } else if event.kind.is_access() {
                        None
                    } else {
                        paths()
                            .filter(|path| relevant(path))
                            .filter(|path| !path.starts_with("refs") || loose_refs.changed(dir.join(path)))
                            .map(quiet_period)
                            .max()
                    };
                    if let Some(delay) = delay {
                        let deadline = Instant::now() + delay;
                        for id in ids {
                            // An index notification must not cut a pending ref or operation burst short.
                            let at = pending.entry(id.clone()).or_insert(deadline);
                            *at = (*at).max(deadline);
                        }
                    }
                }
            }
        })?;
        Ok(Self { stop, events })
    }

    /// One wake-up per burst, with each changed repository listed once.
    pub async fn changed(&self) -> Option<Vec<RepoChanged>> {
        Some(self.coalesce(self.events.recv().await.ok()?))
    }

    pub fn try_changed(&self) -> Option<Vec<RepoChanged>> {
        Some(self.coalesce(self.events.try_recv().ok()?))
    }

    fn coalesce(&self, ready: Vec<RepoChanged>) -> Vec<RepoChanged> {
        let waiting = self.events.len();
        if waiting == 0 {
            return ready;
        }
        let mut changed: BTreeSet<_> = ready.into_iter().collect();
        for _ in 0..waiting {
            let Ok(batch) = self.events.try_recv() else { break };
            changed.extend(batch);
        }
        changed.into_iter().collect()
    }
}

impl Drop for GitWatch {
    fn drop(&mut self) {
        let _ = self.stop.send(Input::Stop);
    }
}

fn take_ready(pending: &mut BTreeMap<String, Instant>, now: Instant) -> Vec<RepoChanged> {
    let mut ready = Vec::new();
    pending.retain(|id, deadline| {
        if *deadline <= now {
            ready.push(RepoChanged(id.clone()));
            false
        } else {
            true
        }
    });
    ready
}

fn sync_trees(dir: &Path, watcher: &mut RecommendedWatcher, trees: &mut BTreeSet<PathBuf>) {
    for name in TREES {
        let path = dir.join(name);
        if path.is_dir() {
            if !trees.contains(&path) && watcher.watch(&path, RecursiveMode::Recursive).is_ok() {
                trees.insert(path);
            }
        } else if trees.remove(&path) {
            let _ = watcher.unwatch(&path);
        }
    }
}

/// Remember loose-ref contents (or deletion) to suppress backend replays.
/// Bound both live and deleted paths; an evicted path is always reported again.
struct LooseRefs {
    seen: BTreeMap<PathBuf, Option<Vec<u8>>>,
    admitted: VecDeque<PathBuf>,
    capacity: usize,
}

impl LooseRefs {
    fn new(capacity: usize) -> Self {
        assert!(capacity > 0);
        Self { seen: BTreeMap::new(), admitted: VecDeque::new(), capacity }
    }

    fn clear(&mut self) {
        self.seen.clear();
        self.admitted.clear();
    }

    fn changed(&mut self, path: PathBuf) -> bool {
        const MAX_REF_BYTES: u64 = 4096;
        let mut contents = Vec::new();
        let current = match std::fs::File::open(&path).and_then(|file| file.take(MAX_REF_BYTES + 1).read_to_end(&mut contents)) {
            Ok(size) if size as u64 <= MAX_REF_BYTES => Some(contents),
            Err(err) if err.kind() == ErrorKind::NotFound => None,
            _ => {
                if self.seen.remove(&path).is_some() {
                    self.admitted.retain(|key| key != &path);
                }
                return true;
            }
        };
        if let Some(previous) = self.seen.get_mut(&path) {
            if *previous == current {
                return false;
            }
            *previous = current;
        } else {
            if self.seen.len() == self.capacity {
                let oldest = self.admitted.pop_front().expect("nonempty ref cache has an oldest path");
                self.seen.remove(&oldest);
            }
            self.admitted.push_back(path.clone());
            self.seen.insert(path, current);
        }
        true
    }
}

fn quiet_period(path: &Path) -> Duration {
    // The index is replaced atomically. Only that file needs a short wait for sibling events.
    if path == Path::new("index") || (path.ends_with("index") && path.parent().and_then(Path::parent) == Some(Path::new("worktrees"))) {
        Duration::from_millis(30)
    } else {
        DEBOUNCE
    }
}

fn relevant(path: &Path) -> bool {
    let mut parts = path.iter().map(|part| part.to_string_lossy());
    let Some(root) = parts.next() else { return false };
    match root.as_ref() {
        "HEAD" | "packed-refs" | "index" | "FETCH_HEAD" | "MERGE_HEAD" | "REBASE_HEAD" => parts.next().is_none(),
        "rebase-merge" | "rebase-apply" => {
            parts.next().is_none_or(|file| matches!(file.as_ref(), "msgnum" | "end" | "next" | "last" | "stopped-sha" | "original-commit" | "head-name"))
        }
        "refs" => !parts.any(|part| part.ends_with(".lock")),
        "worktrees" => {
            parts.next().is_none_or(|name| !name.ends_with(".lock"))
                && parts.next().is_none_or(|part| part != "logs" && !part.ends_with(".lock"))
                && !parts.any(|part| part.ends_with(".lock"))
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::run::System;
    use std::fs;
    use std::process::Command;

    fn git(path: &Path, args: &[&str]) {
        let output = Command::new("git").arg("-C").arg(path).args(["-c", "core.hooksPath=/dev/null"]).args(args).output().unwrap();
        assert!(output.status.success(), "{args:?}: {}", String::from_utf8_lossy(&output.stderr));
    }

    fn changes(watch: &GitWatch) -> Vec<RepoChanged> {
        let start = Instant::now();
        loop {
            if let Some(events) = watch.try_changed() {
                return events;
            }
            assert!(start.elapsed() < Duration::from_secs(3), "no commit event");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn a_waiting_consumer_reads_all_ready_repositories_once() {
        let (stop, _) = mpsc::channel();
        let (send, events) = async_channel::unbounded();
        let watch = GitWatch { stop, events };
        let batch = |ids: &[&str]| ids.iter().map(|id| RepoChanged((*id).to_owned())).collect::<Vec<_>>();
        send.try_send(batch(&["r1", "r2"])).unwrap();
        send.try_send(batch(&["r2", "r3"])).unwrap();
        assert_eq!(watch.try_changed(), Some(batch(&["r1", "r2", "r3"])));
        assert_eq!(watch.try_changed(), None);
    }

    #[test]
    fn config_watch_follows_creation_and_atomic_replacement() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings/config.json");
        let wait = |watch: &ConfigWatch| {
            let start = Instant::now();
            while watch.changed.try_recv().is_err() {
                assert!(start.elapsed() < Duration::from_secs(5), "no event for {}", path.display());
                std::thread::sleep(Duration::from_millis(10));
            }
        };
        let watch = ConfigWatch::start(&path).unwrap();
        fs::create_dir(path.parent().unwrap()).unwrap();
        wait(&watch);
        let watch = ConfigWatch::start(&path).unwrap();
        let pending = path.with_extension("tmp");
        for contents in ["old", "new"] {
            fs::write(&pending, contents).unwrap();
            fs::rename(&pending, &path).unwrap();
            wait(&watch);
            assert_eq!(fs::read_to_string(&path).unwrap(), contents);
        }
    }

    #[cfg(unix)]
    #[test]
    fn config_watch_follows_symlink_targets_and_rebinds_after_retargeting() {
        use std::os::unix::fs::symlink;

        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        for folder in ["settings", "first", "second"] {
            fs::create_dir(root.join(folder)).unwrap();
        }
        let path = root.join("settings/config.json");
        let first = root.join("first/config.json");
        let second = root.join("second/config.json");
        fs::write(&first, "before").unwrap();
        symlink("../first/config.json", &path).unwrap();

        let wait = |watch: &ConfigWatch, what: &str| {
            let start = Instant::now();
            while watch.changed.try_recv().is_err() {
                assert!(start.elapsed() < Duration::from_secs(3), "no {what} event");
                std::thread::sleep(Duration::from_millis(10));
            }
        };
        let watch = ConfigWatch::start(&path).unwrap();
        // Drain the backend's replay of operations immediately before binding.
        std::thread::sleep(Duration::from_millis(150));
        while watch.changed.try_recv().is_ok() {}
        fs::write(&first, "edited").unwrap();
        wait(&watch, "target write");

        let watch = ConfigWatch::start(&path).unwrap();
        let link = path.with_extension("new");
        symlink("../second/config.json", &link).unwrap();
        fs::rename(link, &path).unwrap();
        wait(&watch, "retarget");

        // The app rebinds on the retarget event, before reading the settings.
        // A dangling link must still receive the creation of its new target.
        let watch = ConfigWatch::start(&path).unwrap();
        std::thread::sleep(Duration::from_millis(150));
        while watch.changed.try_recv().is_ok() {}
        let pending = second.with_extension("tmp");
        fs::write(&pending, "replacement").unwrap();
        fs::rename(pending, &second).unwrap();
        wait(&watch, "target creation by rename");
        assert_eq!(fs::read_to_string(path).unwrap(), "replacement");
    }

    #[test]
    fn linked_worktree_commit_reaches_the_main_repository_watch() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().canonicalize().unwrap();
        git(&repo, &["init", "-b", "main"]);
        git(&repo, &["-c", "user.name=Watcher", "-c", "user.email=test@example.test", "commit", "--allow-empty", "-m", "first"]);
        git(&repo, &["worktree", "add", "-b", "feature/watch", "linked"]);
        let watch = GitWatch::start(&System, [("demo".into(), repo.clone())]).unwrap();
        git(&repo.join("linked"), &["-c", "user.name=Watcher", "-c", "user.email=test@example.test", "commit", "--allow-empty", "-m", "second"]);
        assert_eq!(changes(&watch), [RepoChanged("demo".into())]);
    }

    #[test]
    fn only_checkout_indexes_use_the_short_quiet_period() {
        for path in ["index", "worktrees/topic/index"] {
            assert!(quiet_period(Path::new(path)) < DEBOUNCE);
        }
        for path in ["HEAD", "refs/heads/index", "worktrees/index", "worktrees/topic/HEAD", "rebase-merge/next"] {
            assert_eq!(quiet_period(Path::new(path)), DEBOUNCE);
        }
    }

    #[test]
    fn quiet_repository_flushes_while_another_repository_stays_busy() {
        let start = Instant::now();
        let mut pending = BTreeMap::from([("a".into(), start + DEBOUNCE)]);
        for elapsed_ms in [0, 50, 100] {
            let now = start + Duration::from_millis(elapsed_ms);
            pending.insert("b".into(), now + DEBOUNCE);
            assert!(take_ready(&mut pending, now).is_empty());
        }
        assert_eq!(take_ready(&mut pending, start + DEBOUNCE), [RepoChanged("a".into())]);
        assert!(take_ready(&mut pending, start + DEBOUNCE + Duration::from_millis(99)).is_empty());
        assert_eq!(take_ready(&mut pending, start + DEBOUNCE + Duration::from_millis(100)), [RepoChanged("b".into())]);
        assert!(pending.is_empty());
    }

    #[test]
    fn replayed_loose_ref_events_do_not_count_as_new_changes() {
        let dir = tempfile::tempdir().unwrap();
        let reference = dir.path().join("abc-1");
        let mut seen = LooseRefs::new(3);
        for object in ["a".repeat(40), "b".repeat(40)] {
            fs::write(&reference, object).unwrap();
            assert!(seen.changed(reference.clone()));
            assert!(!seen.changed(reference.clone()));
        }
        fs::remove_file(&reference).unwrap();
        assert!(seen.changed(reference.clone()));
        assert!(!seen.changed(reference.clone()));
        fs::write(&reference, "b".repeat(40)).unwrap();
        assert!(seen.changed(reference));
    }

    #[test]
    fn loose_ref_cache_bounds_deleted_paths_and_treats_eviction_as_a_change() {
        const CAPACITY: usize = 3;
        let dir = tempfile::tempdir().unwrap();
        let paths: Vec<_> = (0..CAPACITY * 4).map(|i| dir.path().join(format!("branch-{i}"))).collect();
        let mut seen = LooseRefs::new(CAPACITY);
        let oid = "a".repeat(40);
        for path in &paths {
            fs::write(path, &oid).unwrap();
            assert!(seen.changed(path.clone()));
            assert!(!seen.changed(path.clone()));
            fs::remove_file(path).unwrap();
            assert!(seen.changed(path.clone()));
            assert!(!seen.changed(path.clone()));
            assert!(seen.seen.len() <= CAPACITY);
        }
        let oldest = &paths[0];
        assert!(seen.changed(oldest.clone()), "an evicted path must be reported conservatively");
        assert!(!seen.changed(oldest.clone()));
        fs::write(oldest, oid).unwrap();
        assert!(seen.changed(oldest.clone()), "recreating the same ref is a real change");
    }

    #[test]
    fn commit_coalesces_and_objects_alone_do_not_emit() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().canonicalize().unwrap();
        git(&repo, &["init", "-b", "main"]);
        git(&repo, &["-c", "user.name=Watcher", "-c", "user.email=test@example.test", "commit", "--allow-empty", "-m", "first"]);
        let watcher = GitWatch::start(&System, [("demo".into(), repo.clone())]).unwrap();
        let start = Instant::now();
        git(&repo, &["-c", "user.name=Watcher", "-c", "user.email=test@example.test", "commit", "--allow-empty", "-m", "second"]);
        assert_eq!(changes(&watcher), [RepoChanged("demo".into())]);
        assert!(start.elapsed() >= DEBOUNCE);
        fs::write(repo.join(".git/objects/ignored"), "object").unwrap();
        fs::write(repo.join(".git/logs/ignored"), "log").unwrap();
        fs::write(repo.join(".git/refs/heads/ignored.lock"), "lock").unwrap();
        std::thread::sleep(Duration::from_millis(400));
        assert!(watcher.events.try_recv().is_err(), "a duplicate or ignored change was emitted");
    }
}
