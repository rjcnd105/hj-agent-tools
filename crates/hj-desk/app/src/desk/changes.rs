//! Centre-pane Git changes. IO is driven by scope, viewport and Git events.
mod conflicts;
mod scope;
#[cfg(test)]
mod tests;
mod view;

use self::scope::BranchUpdate;
pub(super) use self::scope::ViewScope;
use super::{HjDesk, menus::LocalAction};
use crate::model::Lane;
use anyhow::{anyhow, bail};
use gpui_kit::component::diff::{DiffFile, DiffLinePosition, DiffLineRange, DiffParseOptions, DiffSide, DiffState};
use gpui_kit::{App, AppContext as _, Context, Entity, FocusHandle, KeyBinding, SharedString, Task, Window, actions};
use hj_desk_core::{
    action::Target,
    diff::{self, Changes, FileText, Hunk, HunkAnchor, Note, Rev, Scope, StageSide},
    git::{self, Change},
    run::Runner as _,
};
use std::{
    collections::{BTreeMap, VecDeque},
    path::Path,
    sync::Arc,
};

pub(super) struct FetchRequest {
    desk: String,
    scope: ViewScope,
}

impl FetchRequest {
    fn is_current(&self, desk: &HjDesk) -> bool {
        desk.desk().is_some_and(|origin| origin.name == self.desk) && desk.changes.scope.as_ref() == Some(&self.scope)
    }
}

const PATCH_CONCURRENCY: usize = 4;
const CODE_LIMIT: usize = 2000;

actions!(desk_changes, [Show, Close, NextFile, PreviousFile, FirstFile, LastFile, NextHunk, PreviousHunk, ToggleViewer, OpenLine, OpenEditor, Swap]);

pub(super) fn init(cx: &mut App) {
    const ACTIVE: Option<&str> = Some("DeskChanges && !Input");
    cx.bind_keys([
        KeyBinding::new("cmd-d", Show, Some("Desk && !Input")),
        KeyBinding::new("escape", Close, ACTIVE),
        KeyBinding::new("]", NextFile, ACTIVE),
        KeyBinding::new("[", PreviousFile, ACTIVE),
        KeyBinding::new("down", NextFile, Some("DeskChangesFiles && !Input")),
        KeyBinding::new("up", PreviousFile, Some("DeskChangesFiles && !Input")),
        KeyBinding::new("home", FirstFile, Some("DeskChangesFiles && !Input")),
        KeyBinding::new("end", LastFile, Some("DeskChangesFiles && !Input")),
        KeyBinding::new("n", NextHunk, ACTIVE),
        KeyBinding::new("p", PreviousHunk, ACTIVE),
        KeyBinding::new("v", ToggleViewer, ACTIVE),
        KeyBinding::new("enter", OpenLine, ACTIVE),
        KeyBinding::new("o", OpenEditor, ACTIVE),
        KeyBinding::new("s", Swap, ACTIVE),
    ]);
}

struct Document {
    file: DiffFile,
    note: Option<SharedString>,
    hunks: Vec<Hunk>,
    conflict: Option<Box<conflicts::Preview>>,
}

impl Document {
    fn note(path: &str, note: impl Into<SharedString>) -> Self {
        Self { file: DiffFile::unchanged(path.to_owned(), ""), note: Some(note.into()), hunks: Vec::new(), conflict: None }
    }
}

struct FileSlot {
    patch: Document,
    requested: bool,
    whole: Option<Document>,
    showing_file: bool,
    patch_line: Option<DiffLinePosition>,
}

impl FileSlot {
    fn displayed(&self) -> &Document {
        self.whole.as_ref().filter(|_| self.showing_file).unwrap_or(&self.patch)
    }
}

struct Current {
    list: Arc<Changes>,
    slots: Vec<FileSlot>,
    selected: usize,
}

impl Current {
    fn index(&self, path: &str) -> Option<usize> {
        self.list.files.iter().position(|file| file.path == path)
    }

    fn selected_path(&self) -> Option<&str> {
        self.list.files.get(self.selected).map(|file| file.path.as_str())
    }
}

#[derive(Debug)]
enum Problem {
    MissingWorktree,
    Unfetched,
    Read(String),
}

pub(super) struct ChangesPane {
    pub(super) focus: FocusHandle,
    files_focus: FocusHandle,
    pub(super) active: bool,
    narrow: bool,
    file_overlay: bool,
    follow_viewport: bool,
    scope: Option<ViewScope>,
    branch_update: BranchUpdate,
    pending_path: Option<String>,
    pending_viewer: Option<String>,
    revision: u64,
    problem: Option<Problem>,
    current: Option<Current>,
    diff: Option<Entity<DiffState>>,
    load: Option<Task<()>>,
    queue: VecDeque<usize>,
    patches: BTreeMap<usize, Task<()>>,
    viewers: BTreeMap<usize, Task<()>>,
    // The editor may load more files after the CLI exits or Changes closes.
    editor_diffs: Vec<tempfile::TempDir>,
    #[cfg(test)]
    delay_patch: Option<(usize, tests::ReadGate)>,
    #[cfg(test)]
    delay_viewer: Option<tests::ReadGate>,
}

impl ChangesPane {
    pub(super) fn new(cx: &mut Context<HjDesk>) -> Self {
        Self {
            focus: cx.focus_handle(),
            files_focus: cx.focus_handle(),
            active: false,
            narrow: false,
            file_overlay: false,
            follow_viewport: false,
            scope: None,
            branch_update: BranchUpdate::Current,
            pending_path: None,
            pending_viewer: None,
            revision: 0,
            problem: None,
            current: None,
            diff: None,
            load: None,
            queue: VecDeque::new(),
            patches: BTreeMap::new(),
            viewers: BTreeMap::new(),
            editor_diffs: Vec::new(),
            #[cfg(test)]
            delay_patch: None,
            #[cfg(test)]
            delay_viewer: None,
        }
    }

    pub(super) fn is_narrow(&self) -> bool {
        self.narrow
    }

    fn invalidate_reads(&mut self) {
        self.revision += 1;
        self.load = None;
        self.pending_path = None;
        self.pending_viewer = None;
        self.queue.clear();
        self.patches.clear();
        self.viewers.clear();
    }

    fn clear(&mut self) {
        self.invalidate_reads();
        self.scope = None;
        self.branch_update = BranchUpdate::Current;
        self.current = None;
        self.diff = None;
        self.problem = None;
        self.file_overlay = false;
        self.follow_viewport = false;
    }

    fn sync_document(&mut self, cx: &mut Context<HjDesk>) {
        let Some(current) = &self.current else { return };
        let files = current.slots.iter().map(|slot| slot.displayed().file.clone()).collect::<Vec<_>>();
        if let Some(diff) = &self.diff {
            diff.update(cx, |diff, cx| {
                diff.set_files_anchored(files, cx);
                for slot in &current.slots {
                    slot.displayed().restore_choices(diff, cx);
                }
            });
        } else {
            let diff = cx.new(|cx| DiffState::new(files, cx));
            cx.subscribe(&diff, HjDesk::record_conflict_choice).detach();
            self.diff = Some(diff);
        }
    }

    fn sync_file(&self, index: usize, cx: &mut Context<HjDesk>) {
        if let Some((current, diff)) = self.current.as_ref().zip(self.diff.as_ref()) {
            let doc = current.slots[index].displayed();
            diff.update(cx, |diff, cx| {
                diff.replace_file(index, doc.file.clone(), cx);
                doc.restore_choices(diff, cx);
            });
        }
    }
}

impl HjDesk {
    pub(super) fn open_editor_diff(&mut self, repo: &str, diff: diff::EditorDiff, window: &mut Window, cx: &mut Context<Self>) {
        let repo = repo.to_owned();
        let target = Target::Repo { repo: repo.clone() };
        if self.menus.is_running(&target, "commit.diff-editor") {
            return;
        }
        self.enqueue_local_task(
            LocalAction::new(target, Lane::Free, "commit.diff-editor", "Opening comparison in editor"),
            move |desk, _| {
                let session = desk.session.as_ref().ok_or_else(|| anyhow!("No repository open"))?;
                if !session.config.repo(&repo).is_some_and(|r| r.path == diff.root) || !session.config.editors.contains(&diff.editor) {
                    bail!("The repository or editor changed. Reopen the comparison first.");
                }
                let runner = session.backend.runner.clone();
                Ok(move || diff.open(runner.as_ref()))
            },
            |desk, result, window, cx| match result {
                Ok(folder) => desk.changes.editor_diffs.push(folder),
                Err(err) => desk.action_error(format!("{err:#}"), window, cx),
            },
            window,
            cx,
        );
    }

    pub(super) fn changes_action_target(&self, window: &Window, cx: &App) -> Option<Target> {
        if !self.changes.active || !self.changes.focus.contains_focused(window, cx) {
            return None;
        }
        let scope = self.changes.scope.as_ref()?;
        let path = self.changes.current.as_ref().and_then(Current::selected_path).or(self.changes.pending_path.as_deref())?;
        match &scope.source {
            Scope::Draft { dir } | Scope::Staging { dir, .. } => self.detail.draft_file_target(dir, path),
            Scope::Commit { sha } => Some(Target::CommitFile { repo: scope.repo.clone(), sha: sha.clone(), path: path.to_owned() }),
            _ => None,
        }
    }

    pub(super) fn show_changes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.changes.active {
            self.changes.focus.focus(window, cx);
        } else if let Some(Target::Commits { repo, shas }) = self.graph_commit_target()
            && let [new, old] = shas.as_ref()
        {
            self.compare_revisions(&repo, (new, old), None, window, cx);
        } else if let Some(scope) = self.changes_selection() {
            self.open_changes(scope, None, window, cx);
        } else {
            self.changes.active = true;
            self.changes.focus.focus(window, cx);
            cx.notify();
        }
    }

    pub(super) fn visible_review_scope(&self) -> Option<&ViewScope> {
        self.changes.scope.as_ref().filter(|_| self.changes.active)
    }

    pub(super) fn visible_draft_has_changes(&self) -> bool {
        self.changes.current.as_ref().is_some_and(|current| !current.list.files.is_empty())
    }

    pub(super) fn open_diff_view(&mut self, repo: &str, source: Scope, file: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(scope) = self.diff_scope(repo, source) {
            self.open_changes(scope, file.clone(), window, cx);
            if let Some(path) = file {
                if self.changes.load.is_some() {
                    self.changes.pending_viewer = Some(path);
                } else {
                    self.show_changes_file(&path, window, cx);
                }
            }
        }
    }

    fn show_changes_file(&mut self, path: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(current) = &self.changes.current
            && let Some(index) = current.index(path)
            && !current.slots[index].showing_file
        {
            self.toggle_viewer(index, None, window, cx);
        }
    }

    pub(super) fn compare_revisions(
        &mut self,
        repo: &str,
        (from, onto): (&str, &str),
        from_is_ancestor: Option<bool>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if from == onto {
            return;
        }
        let (old, new) = if from_is_ancestor == Some(true) { (from, onto) } else { (onto, from) };
        let source = Scope::Compare { old: Rev::Sha(old.to_owned()), new: Rev::Sha(new.to_owned()) };
        if let Some(mut scope) = self.diff_scope(repo, source) {
            scope.order_ancestors = from_is_ancestor.is_none();
            if scope.order_ancestors {
                scope.label = "Comparing commits…".into();
            }
            self.open_changes(scope, None, window, cx);
        }
    }

    pub(super) fn compare_with_draft(&mut self, repo: &str, sha: &str, dir: &Path, window: &mut Window, cx: &mut Context<Self>) {
        let source = Scope::Compare { old: Rev::Sha(sha.to_owned()), new: Rev::Worktree(dir.to_owned()) };
        self.open_diff_view(repo, source, None, window, cx);
    }

    pub(super) fn open_changes(&mut self, scope: ViewScope, path: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        self.changes.active = true;
        self.changes.focus.focus(window, cx);
        if self.changes.scope.as_ref() != Some(&scope) {
            let subject = scope.review_subject();
            self.review_panel_scope_changed(subject.as_ref());
            self.changes.clear();
            self.changes.scope = Some(scope);
            self.changes.sync_branch_tips(&self.snapshot);
            self.load_changes(path, window, cx);
            if let Some(subject) = subject {
                self.refresh_review_worktrees(window, cx, |candidate, _| candidate == &subject);
            }
        } else if let Some(path) = path {
            if let Some(index) = self.changes.current.as_ref().and_then(|current| current.index(&path)) {
                self.pick_change(index, window, cx);
            } else if self.changes.load.is_some() {
                self.load_changes(Some(path), window, cx);
            }
        }
        cx.notify();
    }

    pub(super) fn open_draft_changes(&mut self, repo: &str, dir: &Path, path: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(scope) = self.changes_draft_scope(repo, dir) {
            let path = path.or_else(|| {
                let Scope::Staging { dir: previous, .. } = &self.changes.scope.as_ref()?.source else { return None };
                if previous != dir {
                    return None;
                }
                self.changes.current.as_ref()?.selected_path().map(str::to_owned)
            });
            self.open_changes(scope, path, window, cx);
        }
    }

    pub(super) fn open_staging(&mut self, repo: &str, dir: &Path, side: StageSide, path: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(scope) = self.diff_scope(repo, Scope::Staging { dir: dir.to_owned(), side }) {
            self.open_changes(scope, path, window, cx);
        }
    }

    pub(super) fn open_commit_changes(&mut self, repo: &str, sha: &str, subject: Option<&str>, path: String, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(scope) = self.changes_commit_scope(repo, sha, subject) {
            self.open_changes(scope, Some(path), window, cx);
        }
    }

    pub(super) fn close_changes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.changes.active {
            self.changes.active = false;
            self.review_panel_scope_changed(None);
            self.changes.clear();
            self.graph.focus.focus(window, cx);
            cx.notify();
        }
    }

    // Do not wait for a filesystem event to remove stale hunk / conflict actions.
    pub(super) fn refresh_edited_checkout(&mut self, target: &Target, window: &mut Window, cx: &mut Context<Self>) {
        let dir = match target {
            Target::Hunk(hunk) => hunk.dir(),
            Target::Resolution(file) => file.dir(),
            Target::File { dir, .. } | Target::Changes { dir } => dir.as_path(),
            _ => return,
        };
        if matches!(self.visible_review_scope().map(|s|&s.source), Some(Scope::Draft{dir:visible}|Scope::Staging{dir:visible,..}) if visible == dir) {
            self.reload_visible_changes(window, cx);
        }
    }

    pub(super) fn reload_visible_changes_in(&mut self, changed: &std::collections::BTreeSet<String>, window: &mut Window, cx: &mut Context<Self>) {
        if self.changes.scope.as_ref().is_some_and(|scope| changed.contains(&scope.repo)) {
            self.reload_visible_changes(window, cx);
        }
    }

    pub(super) fn reload_visible_changes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(scope) = &self.changes.scope else { return };
        if matches!(scope.source, Scope::Commit { .. }) || (matches!(scope.source, Scope::BranchTips { .. }) && self.changes.problem.is_none()) {
            return;
        }
        let path = self.changes.current.as_ref().and_then(Current::selected_path).map(str::to_owned);
        self.load_changes(path, window, cx);
    }

    fn load_changes(&mut self, path: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let Some((mut scope, session)) = self.changes.scope.clone().zip(self.session.as_ref()) else { return };
        let runner = session.backend.runner.clone();
        self.changes.invalidate_reads();
        self.changes.pending_path = path;
        self.changes.problem = None;
        let revision = self.changes.revision;
        self.changes.load = Some(cx.spawn_in(window, async move |desk, cx| {
            let result = cx
                .background_spawn(async move {
                    if std::mem::take(&mut scope.order_ancestors)
                        && let Scope::Compare { old, new } = &mut scope.source
                        && let (Rev::Sha(onto), Rev::Sha(from)) = (&*old, &*new)
                    {
                        if diff::is_ancestor(runner.as_ref(), &scope.root, from, onto).unwrap_or(false) {
                            std::mem::swap(old, new);
                        }
                        scope.label = format!("{} → {}", scope::describe_rev(old), scope::describe_rev(new));
                    }
                    if matches!(&scope.source, Scope::Draft { dir } | Scope::Staging { dir, .. } if !dir.is_dir()) {
                        return (scope, Err(Problem::MissingWorktree));
                    }
                    let result = diff::changes(runner.as_ref(), &scope.root, &scope.source).map_err(|error| {
                        if matches!(scope.source, Scope::Pr { .. }) && error.to_string().starts_with("Could not resolve commit") {
                            Problem::Unfetched
                        } else {
                            let last = error.chain().last().unwrap_or(error.as_ref()).to_string();
                            Problem::Read(last.lines().next().unwrap_or_default().to_owned())
                        }
                    });
                    (scope, result)
                })
                .await;
            let _ = desk.update_in(cx, |desk, window, cx| {
                if desk.changes.revision != revision {
                    return;
                }
                desk.changes.load = None;
                let path = desk.changes.pending_path.take();
                let viewer = desk.changes.pending_viewer.take();
                let (scope, result) = result;
                desk.changes.scope = Some(scope.clone());
                match result {
                    Ok(list)
                        if list.files.is_empty()
                            && scope.fall_back_if_clean
                            && let Some(mut branch) = scope.swapped() =>
                    {
                        branch.other = None;
                        desk.open_changes(branch, None, window, cx);
                    }
                    Ok(list) => {
                        desk.install_changes(list, path, window, cx);
                        if let Some(path) = viewer {
                            desk.show_changes_file(&path, window, cx);
                        }
                    }
                    Err(problem) => desk.changes.problem = Some(problem),
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn install_changes(&mut self, list: Changes, path: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let prior = self.changes.current.take();
        let resolving = prior.as_ref().and_then(|prior| prior.list.files.get(prior.selected)).is_some_and(|file| file.change == Change::Conflicted);
        let selected = path
            .as_deref()
            .and_then(|path| list.files.iter().position(|file| file.path == path))
            .or_else(|| list.files.iter().position(|file| resolving && file.change == Change::Conflicted))
            .unwrap_or(0);
        if let Some(prior) = prior {
            let mut carried: BTreeMap<_, _> = prior.list.files.iter().zip(prior.slots).map(|(file, slot)| (file.path.as_str(), slot.patch)).collect();
            let slots = list.files.iter().map(|file| new_slot(&file.path, carried.remove(file.path.as_str()))).collect();
            self.changes.current = Some(Current { list: Arc::new(list), slots, selected });
            self.changes.sync_document(cx);
        } else {
            let slots = list.files.iter().map(|file| new_slot(&file.path, None)).collect();
            self.changes.current = Some(Current { list: Arc::new(list), slots, selected });
            self.changes.sync_document(cx);
            if let Some(path) = path.as_deref()
                && let Some(diff) = &self.changes.diff
            {
                diff.update(cx, |diff, cx| diff.scroll_to_file(path, cx));
            }
        }
        self.request_patch(selected, true, window, cx);
    }

    fn pick_change(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(current), Some(diff)) = (&mut self.changes.current, &self.changes.diff) else { return };
        let Some(file) = current.list.files.get(index) else { return };
        current.selected = index;
        self.changes.follow_viewport = false;
        diff.update(cx, |diff, cx| diff.scroll_to_file(&file.path, cx));
        if self.changes.file_overlay {
            self.changes.file_overlay = false;
            self.changes.focus.focus(window, cx);
        }
        self.request_patch(index, true, window, cx);
        cx.notify();
    }

    fn move_change_file(&mut self, delta: isize, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(current) = &self.changes.current {
            let ix = current.selected.saturating_add_signed(delta).min(current.slots.len().saturating_sub(1));
            self.pick_change(ix, window, cx);
        }
    }

    fn request_patch(&mut self, index: usize, priority: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(slot) = self.changes.current.as_mut().and_then(|current| current.slots.get_mut(index)) else { return };
        if slot.requested {
            if priority && let Some(position) = self.changes.queue.iter().position(|&other| other == index) {
                self.changes.queue.remove(position);
                self.changes.queue.push_front(index);
            }
        } else {
            slot.requested = true;
            if priority { self.changes.queue.push_front(index) } else { self.changes.queue.push_back(index) }
        }
        self.pump_patches(window, cx);
    }

    fn pump_patches(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.changes.load.is_some() {
            return;
        }
        while self.changes.patches.len() < PATCH_CONCURRENCY {
            let Some(index) = self.changes.queue.pop_front() else { break };
            let Some((scope, current, session)) =
                self.changes.scope.as_ref().zip(self.changes.current.as_ref()).zip(self.session.as_ref()).map(|((s, c), b)| (s, c, b))
            else {
                break;
            };
            let list = current.list.clone();
            let root = scope.root.clone();
            let editable = matches!(scope.source, Scope::Draft { .. } | Scope::Staging { .. });
            let runner = session.backend.runner.clone();
            let revision = self.changes.revision;
            #[cfg(test)]
            let delay = self.changes.delay_patch.take_if(|(file, _)| *file == index).map(|(_, gate)| gate);
            let task = cx.spawn_in(window, async move |desk, cx| {
                let patch = cx.background_spawn(async move { read_patch(runner.as_ref(), &root, &list, index, editable) }).await;
                #[cfg(test)]
                if let Some(delay) = delay {
                    delay.wait().await;
                }
                let _ = desk.update_in(cx, |desk, window, cx| {
                    if desk.changes.revision != revision {
                        return;
                    }
                    desk.changes.patches.remove(&index);
                    if let Some(slot) = desk.changes.current.as_mut().and_then(|current| current.slots.get_mut(index)) {
                        slot.patch = patch.carry_choices(&mut slot.patch);
                        if !slot.showing_file || slot.whole.is_none() {
                            desk.changes.sync_file(index, cx);
                        }
                    }
                    desk.pump_patches(window, cx);
                    cx.notify();
                });
            });
            self.changes.patches.insert(index, task);
        }
    }

    fn toggle_current_viewer(&mut self, line: Option<DiffLinePosition>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(current) = &self.changes.current else { return };
        let index = line.as_ref().and_then(|line| current.index(line.path())).unwrap_or(current.selected);
        self.toggle_viewer(index, line, window, cx);
    }

    fn toggle_viewer(&mut self, index: usize, line: Option<DiffLinePosition>, window: &mut Window, cx: &mut Context<Self>) {
        let Some((current, scope, session)) =
            self.changes.current.as_mut().zip(self.changes.scope.as_ref()).zip(self.session.as_ref()).map(|((a, b), c)| (a, b, c))
        else {
            return;
        };
        let Some(slot) = current.slots.get_mut(index) else { return };
        current.selected = index;
        if slot.showing_file {
            slot.showing_file = false;
            self.changes.viewers.remove(&index);
            let anchor = slot.patch_line.take();
            self.changes.sync_file(index, cx);
            self.reveal_change_line(index, anchor, cx);
            cx.notify();
            return;
        }
        slot.showing_file = true;
        slot.patch_line = line.clone();
        let path = current.list.files[index].path.clone();
        let deleted = current.list.files[index].change == Change::Deleted;
        let target_line = line.as_ref().and_then(|line| viewer_line(&slot.patch.file, line, deleted));
        if slot.whole.is_some() {
            self.changes.sync_file(index, cx);
            let anchor = target_line.map(|n| DiffLinePosition::new(path.clone(), DiffSide::Modified, n));
            self.reveal_change_line(index, anchor, cx);
            cx.notify();
            return;
        }
        let root = scope.root.clone();
        let revision = self.changes.revision;
        let source = if deleted { &current.list.old } else { &current.list.new }.clone();
        let runner = session.backend.runner.clone();
        #[cfg(test)]
        let delay = self.changes.delay_viewer.take();
        let task = cx.spawn_in(window, async move |desk, cx| {
            let (doc, path) = cx
                .background_spawn(async move {
                    let doc = read_file(runner.as_ref(), &root, &source, &path, deleted);
                    (doc, path)
                })
                .await;
            #[cfg(test)]
            if let Some(delay) = delay {
                delay.wait().await;
            }
            let _ = desk.update_in(cx, |desk, _, cx| {
                if desk.changes.revision != revision {
                    return;
                }
                desk.changes.viewers.remove(&index);
                if let Some(current) = desk.changes.current.as_mut()
                    && let Some(slot) = current.slots.get_mut(index)
                {
                    slot.whole = Some(doc);
                    if slot.showing_file {
                        let still_selected = current.selected == index;
                        desk.changes.sync_file(index, cx);
                        if still_selected {
                            let anchor = target_line.map(|n| DiffLinePosition::new(path.clone(), DiffSide::Modified, n));
                            desk.reveal_change_line(index, anchor, cx);
                        }
                    }
                }
                cx.notify();
            });
        });
        self.changes.viewers.insert(index, task);
        cx.notify();
    }

    fn reveal_change_line(&self, index: usize, anchor: Option<DiffLinePosition>, cx: &mut Context<Self>) {
        if let Some((current, diff)) = self.changes.current.as_ref().zip(self.changes.diff.as_ref()) {
            let path = &current.list.files[index].path;
            let fraction = if current.slots[index].showing_file { 1. / 3. } else { 0. };
            diff.update(cx, |diff, cx| {
                if let Some(anchor) = anchor.filter(|line| diff.has_line(line)) {
                    let range = DiffLineRange::new(anchor.path().clone(), anchor.side(), anchor.line(), anchor.line());
                    diff.scroll_to_line_at(anchor, fraction, cx);
                    diff.set_selected_lines(Some(range), cx);
                } else {
                    diff.scroll_to_file(path, cx);
                }
            });
        }
    }

    fn fetching_changes(&self) -> bool {
        self.menus.pr_fetches().any(|fetch| fetch.is_current(self))
    }

    fn fetch_changes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.fetching_changes() {
            return;
        }
        let Some((scope, desk)) = self.changes.scope.as_ref().zip(self.desk()) else { return };
        let Some((fetch, id)) = scope.fetch.as_ref().zip(scope.pr_id) else { return };
        let Some(pr) = self.snapshot.pull_request(&scope.repo, id) else {
            return self.action_error("This pull request is no longer available", window, cx);
        };
        let cmd = git::git(&scope.root).args(["fetch", "--", &fetch.remote, &fetch.source, &fetch.target]);
        let request = Arc::new(FetchRequest { desk: desk.name.clone(), scope: scope.clone() });
        let target = Target::PullRequest { repo: scope.repo.clone(), pr: pr.clone() };
        let mut job = LocalAction::new(target, Lane::Repo(scope.repo.clone()), "pr.fetch-changes", format!("Fetch PR #{id}"));
        job.fetch = Some(request.clone());
        let queued = request.clone();
        self.enqueue_local_task(
            job,
            move |desk, seq| {
                let session = desk.session.as_ref().ok_or_else(|| anyhow!("No repository open"))?;
                if !session.config.repo(&queued.scope.repo).is_some_and(|current| current.path == queued.scope.root) {
                    bail!("The Repository changed. Reopen the pull request.");
                }
                let git = session.backend.git.for_action(queued.desk.clone(), seq);
                Ok(move || git.run_action(&cmd)?.ok())
            },
            move |desk, result, window, cx| {
                if !request.is_current(desk) {
                    return;
                }
                let Some(scope) = &mut desk.changes.scope else { return };
                match result {
                    Ok(_) => {
                        if let Some(fetch) = &scope.fetch {
                            scope.source =
                                Scope::Pr { source: format!("{}/{}", fetch.remote, fetch.source), target: format!("{}/{}", fetch.remote, fetch.target) };
                        }
                        desk.load_changes(None, window, cx);
                    }
                    Err(error) => desk.action_error(&error, window, cx),
                }
            },
            window,
            cx,
        );
    }
}

fn new_slot(path: &str, retained: Option<Document>) -> FileSlot {
    FileSlot { patch: retained.unwrap_or_else(|| Document::note(path, "Loading…")), requested: false, whole: None, showing_file: false, patch_line: None }
}

fn viewer_line(patch: &DiffFile, line: &DiffLinePosition, deleted_file: bool) -> Option<usize> {
    if line.side() == DiffSide::Modified || deleted_file {
        return Some(line.line());
    }
    // Unified patch order already accounts for insertions or deletions in
    // earlier hunks. Old and new line numbers are not directly comparable.
    let mut saw_deleted_line = false;
    let mut previous = None;
    for (position, _) in patch.source_lines() {
        if &position == line {
            saw_deleted_line = true;
        } else if position.side() == DiffSide::Modified {
            if saw_deleted_line {
                return Some(position.line());
            }
            previous = Some(position.line());
        }
    }
    // If the deletion reached EOF, use the last available line on the new side.
    previous.filter(|_| saw_deleted_line)
}

fn display_text(text: &str, patch: bool) -> String {
    let mut result = String::with_capacity(text.len());
    let mut in_hunk = !patch;
    for line in text.split_inclusive('\n') {
        if patch && line.starts_with("diff --git ") {
            in_hunk = false
        }
        if patch && line.starts_with("@@ ") {
            in_hunk = true
        }
        let code = in_hunk && (!patch || matches!(line.as_bytes().first(), Some(b' ' | b'+' | b'-')));
        if code
            && let Some((end, ch)) = line.char_indices().nth(CODE_LIMIT + usize::from(patch))
            && ch != '\n'
        {
            result.push_str(&line[..end]);
            result.push('…');
            if line.ends_with('\n') {
                result.push('\n')
            }
        } else {
            result.push_str(line);
        }
    }
    result
}

fn read_patch(runner: &dyn hj_desk_core::run::Runner, root: &Path, list: &Changes, index: usize, editable: bool) -> Document {
    let path = &list.files[index].path;
    let patch = match diff::patch(runner, root, list, path) {
        Ok(patch) => patch,
        Err(_) => return Document::note(path, "Could not read this patch"),
    };
    if let Some(note) = patch.note {
        return Document::note(
            path,
            match note {
                Note::Binary => "Binary file changed",
                Note::BinaryNew => "Binary file · no text diff",
                Note::Empty => "Empty file",
                Note::ModeOnly => "No text diff (mode change only)",
                Note::Unmerged if editable => return conflicts::preview(runner, &list.new, path),
                Note::Unmerged => "Open Unstaged to resolve this conflict",
                Note::Unreadable => "Cannot preview this file (binary, too large, or unreadable)",
            },
        );
    }
    let text = display_text(&patch.text, true);
    let options = DiffParseOptions::new().truncated_hunks(patch.cut);
    let Ok(mut files) = DiffFile::parse_with(&text, options) else { return Document::note(path, "Could not read this patch") };
    if files.len() != 1 {
        return Document::note(path, "No text diff (mode change only)");
    }
    let file = files.remove(0);
    if file.path().as_str() != path {
        return Document::note(path, "Could not read this patch");
    }
    let note = patch.cut.then(|| format!("Showing the first 5000 of {} diff lines", patch.rows).into());
    Document { file, note, hunks: list.hunks(path, patch), conflict: None }
}

fn read_file(runner: &dyn hj_desk_core::run::Runner, root: &Path, source: &Rev, path: &str, deleted: bool) -> Document {
    match diff::file_at(runner, root, source, path) {
        Ok(FileText::Text(text)) => Document {
            file: DiffFile::unchanged(path.to_owned(), &display_text(&text, false)),
            conflict: None,
            hunks: Vec::new(),
            note: if deleted { Some("Deleted in this change · showing the last version".into()) } else { text.is_empty().then(|| "Empty file".into()) },
        },
        Ok(FileText::Binary) => Document::note(path, "Binary file · no preview"),
        Ok(FileText::TooLarge) => Document::note(path, "File is larger than 1 MB · open it in an editor"),
        Err(_) => Document::note(path, "Could not read this file"),
    }
}
