//! Owner-local Agent review records. Only Git, Herdr and user events drive them.

#[path = "reviews_batch.rs"]
mod batch;
#[cfg(test)]
mod tests;
mod worktree;

use super::{DeskButtonLabel, HjDesk, ROW_META_FONT, SECTION_HEADER_H, UI_FONT, compact_tag};
use crate::model;
use gpui_kit::{
    AnyElement, AppContext as _, ClipboardItem, Context, ElementId, InteractiveElement as _, IntoElement, ParentElement as _, Role, SharedString,
    StatefulInteractiveElement as _, Styled as _, Task, TestSupportExt as _, Window,
    component::{
        ActiveTheme as _, Disableable as _, IconName, Sizable as _,
        button::{Button, ButtonVariants as _},
        h_flex,
        tag::Tag,
        text::TextView,
        v_flex,
    },
    div,
    prelude::FluentBuilder as _,
    px, uniform_list,
};
#[cfg(test)]
use hj_desk_core::review::Revision;
use hj_desk_core::{
    action::{self, Answers, ReviewView, Target},
    herdr::{self, AgentSpec, Terminal},
    review::{self, Event, Review, ScopeKey, State, Subject, Verdict},
    time,
};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fs,
    io::Read as _,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::{Instant, SystemTime},
};

const RESULT_LIMIT: u64 = 1_000_000;
static NEXT_REVIEW: AtomicU64 = AtomicU64::new(0);

#[derive(Default)]
pub(super) struct Reviews {
    dir: Option<PathBuf>,
    load: Option<Task<()>>,
    persist: Option<Task<()>>,
    entries: BTreeMap<String, Entry>,
    order: Vec<String>,
    address: HashMap<String, String>,
    // Each outstanding launch records explicit Remove edges until its address is known.
    launching: HashMap<String, Launch>,
    removing: HashMap<String, ReviewActivity>,
    worktrees: worktree::WorktreeChecks,
    panel: Option<ReviewPanel>,
    have_terminal_initial: bool,
    pub(super) commit: Option<CommitFlow>,
    #[cfg(test)]
    body_reads: Arc<std::sync::atomic::AtomicUsize>,
    #[cfg(test)]
    pause_body_read: Option<smol::channel::Receiver<()>>,
    #[cfg(test)]
    pause_launch_reply: Option<(ScopeKey, smol::channel::Receiver<()>)>,
}

struct Launch {
    activity: ReviewActivity,
    removed: HashSet<String>,
}

pub(super) struct ReviewActivity {
    pub seq: u64,
    pub started: Instant,
    pub label: SharedString,
}

impl Reviews {
    pub(super) fn activities(&self) -> impl Iterator<Item = &ReviewActivity> {
        self.launching.values().map(|launch| &launch.activity).chain(self.removing.values())
    }

    fn busy(&self, id: &str) -> bool {
        self.launching.contains_key(id) || self.removing.contains_key(id)
    }
}

struct ReviewPanel {
    id: String,
    body: PanelBody,
}

enum PanelBody {
    Unread,
    Loading { request: Arc<()>, _task: Task<()> },
    Loaded(Option<SharedString>),
}

struct Entry {
    record: Review,
    status: Option<String>,
    task: Option<Task<()>>,
    pending: Option<batch::PendingReview>,
}

pub(super) struct CommitFlow {
    pub id: String,
    pub repo: String,
    pub dir: PathBuf,
    pub branch: String,
    pub committed: bool,
}

impl Entry {
    fn new(record: Review) -> Self {
        Self { record, status: None, task: None, pending: None }
    }
}

fn review_id() -> String {
    let stamp = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(0, |time| time.as_nanos());
    format!("r{stamp:x}-{:x}-{:x}", std::process::id(), NEXT_REVIEW.fetch_add(1, Ordering::Relaxed))
}

fn read_result_prefix(dir: &Path, id: &str, limit: u64) -> Option<String> {
    let file = fs::File::open(review::record_dir(dir, id).ok()?.join(review::RESULT_FILE)).ok()?;
    let mut bytes = Vec::new();
    file.take(limit).read_to_end(&mut bytes).ok()?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

impl HjDesk {
    pub(super) fn load_reviews(&mut self, dir: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        if self.reviews.dir.as_ref() == Some(&dir) {
            return;
        }
        self.reviews = Reviews { dir: Some(dir.clone()), have_terminal_initial: self.reviews.have_terminal_initial, ..Reviews::default() };
        self.reviews.load = Some(cx.spawn_in(window, async move |desk, cx| {
            let read_dir = dir.clone();
            let records = cx
                .background_spawn(async move {
                    review::load(&read_dir).map(|records| {
                        records
                            .into_iter()
                            .rev()
                            .map(|mut record| {
                                // Never start an Agent as a side effect of opening hj-desk.
                                if record.state == State::Queued {
                                    review::apply_event(&mut record, Event::Cancel, time::now());
                                    if let Err(error) = record.save(&read_dir) {
                                        eprintln!("Could not save cancelled review: {error:#}");
                                    }
                                }
                                Entry::new(record)
                            })
                            .collect::<Vec<_>>()
                    })
                })
                .await;
            let _ = desk.update_in(cx, |desk, window, cx| {
                if desk.reviews.dir.as_ref() != Some(&dir) {
                    return;
                }
                desk.reviews.load = None;
                match records {
                    Ok(records) => {
                        for entry in records {
                            let id = entry.record.id.clone();
                            if let Some(address) = &entry.record.terminal {
                                desk.reviews.address.insert(address.clone(), id.clone());
                            }
                            desk.reviews.order.push(id.clone());
                            desk.reviews.entries.insert(id, entry);
                        }
                    }
                    Err(error) => desk.action_error(format!("Could not load reviews: {error}"), window, cx),
                }
                desk.refresh_review_worktrees(window, cx, |_, _| true);
                if desk.reviews.have_terminal_initial && desk.snapshot.herdr_error.is_none() {
                    desk.sync_review_terminals(window, cx);
                }
                cx.notify();
            });
        }));
    }

    pub(super) fn apply_review_action(&mut self, action: ReviewView, window: &mut Window, cx: &mut Context<Self>) {
        match action {
            ReviewView::Start { subject, agent, commit } => self.start_review(subject, agent, commit, window, cx),
            ReviewView::StartBatch { subjects, agent } => self.start_pr_reviews(subjects, agent, window, cx),
            ReviewView::Open(id) => self.open_review(&id, window, cx),
            ReviewView::Dismiss(id) => self.dismiss_review(&id, window, cx),
            ReviewView::Focus(id) => {
                let terminal = self
                    .reviews
                    .entries
                    .get(&id)
                    .and_then(|entry| entry.record.terminal.as_deref())
                    .and_then(|address| self.snapshot.terminals.iter().find(|terminal| terminal.address == address))
                    .cloned();
                if let Some(terminal) = terminal {
                    self.invoke(Target::Agent { terminal: terminal.clone() }, &format!("agent.focus:{}", terminal.address), window, cx);
                }
            }
        }
    }

    fn start_review(&mut self, subject: Subject, agent: AgentSpec, commit: bool, window: &mut Window, cx: &mut Context<Self>) {
        if let Err(error) = self.launch_agent_review(subject, agent, Some(commit), window, cx) {
            self.action_error(error, window, cx);
        }
    }

    pub(super) fn review_stream_disconnected(&mut self) {
        self.reviews.have_terminal_initial = false;
    }

    pub(super) fn sync_review_terminals(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.reviews.have_terminal_initial = self.snapshot.herdr_error.is_none();
        if self.reviews.entries.is_empty() || !self.reviews.have_terminal_initial {
            return;
        }
        let active: Vec<_> = self
            .snapshot
            .terminals
            .iter()
            .filter(|terminal| terminal.labels.contains_key(herdr::REVIEW_LABEL) || self.reviews.address.contains_key(&terminal.address))
            .cloned()
            .collect();
        let missing: Vec<_> = self.reviews.address.keys().filter(|address| !active.iter().any(|terminal| &terminal.address == *address)).cloned().collect();
        for terminal in active {
            self.review_terminal(&terminal.address.clone(), Some(terminal), window, cx);
        }
        for address in missing {
            self.review_terminal(&address, None, window, cx);
        }
        // Launch metadata is durable before Herdr starts, but the address is only
        // saved after launch. Match live labels first, then settle the records
        // that were interrupted between those writes. Never relaunch on Initial.
        let interrupted: Vec<_> = self
            .reviews
            .entries
            .values()
            .filter(|entry| {
                !self.reviews.busy(&entry.record.id)
                    && entry.task.is_none()
                    && entry.record.terminal.is_none()
                    && matches!(entry.record.state, State::Running { .. })
            })
            .map(|entry| entry.record.id.clone())
            .collect();
        for id in interrupted {
            self.read_review_result(&id, true, window, cx);
        }
    }

    pub(super) fn refresh_review_terminal(&mut self, address: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.reviews.entries.is_empty() {
            return;
        }
        let terminal = self
            .snapshot
            .terminals
            .iter()
            .find(|terminal| terminal.address == address)
            .filter(|terminal| self.reviews.address.contains_key(address) || terminal.labels.contains_key(herdr::REVIEW_LABEL))
            .cloned();
        self.review_terminal(address, terminal, window, cx);
    }

    pub(super) fn review_terminal_removed(&mut self, address: &str, window: &mut Window, cx: &mut Context<Self>) {
        // Herdr can deliver Removed before launch returns, even before it labels the terminal.
        // Only an explicit Remove is evidence; an address absent from the snapshot may still arrive.
        if !self.reviews.address.contains_key(address) {
            for launch in self.reviews.launching.values_mut() {
                launch.removed.insert(address.to_owned());
            }
        }
        self.review_terminal(address, None, window, cx);
    }

    fn review_terminal(&mut self, address: &str, terminal: Option<Terminal>, window: &mut Window, cx: &mut Context<Self>) {
        let terminal = terminal.filter(|terminal| terminal.state == "live");
        let id = terminal.as_ref().and_then(|terminal| terminal.labels.get(herdr::REVIEW_LABEL)).or_else(|| self.reviews.address.get(address)).cloned();
        let Some(id) = id else { return };
        if self.reviews.busy(&id) {
            return;
        }
        let Some(entry) = self.reviews.entries.get_mut(&id) else { return };
        if let Some(terminal) = terminal {
            let address_changed = entry.record.terminal.as_deref() != Some(address) && matches!(entry.record.state, State::Running { .. });
            if address_changed {
                if let Some(old) = &entry.record.terminal {
                    self.reviews.address.remove(old);
                }
                entry.task = None;
                review::apply_event(&mut entry.record, Event::TerminalAppeared(address), time::now());
                self.reviews.address.insert(address.to_owned(), id.clone());
            }
            let from = entry.status.as_deref();
            let to = terminal.status.as_deref();
            // After restart, an already-idle review may have finished while Desk was away.
            let read = matches!(entry.record.state, State::Running { .. })
                && (review::result_edge(from, to) || (from.is_none() && review::result_edge(Some("working"), to)));
            let resumed = to == Some("working") && from != to;
            entry.status = terminal.status;
            if resumed {
                entry.task = None;
                review::apply_event(&mut entry.record, Event::Status { from: None, to: Some("working"), result: None }, time::now());
            }
            if resumed || address_changed {
                self.save_review(&id, cx);
                cx.notify();
            }
            if read {
                self.read_review_result(&id, false, window, cx);
            }
        } else if entry.record.terminal.is_some() {
            self.reviews.address.remove(address);
            if matches!(entry.record.state, State::Running { .. }) {
                self.read_review_result(&id, true, window, cx);
            } else {
                review::apply_event(&mut entry.record, Event::TerminalGone { result: None }, time::now());
                self.save_review(&id, cx);
                cx.notify();
            }
        }
    }

    fn read_review_result(&mut self, id: &str, gone: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(dir) = self.reviews.dir.clone() else { return };
        let owned = id.to_owned();
        let task = cx.spawn_in(window, async move |desk, cx| {
            let read_id = owned.clone();
            // The longest valid verdict header is "Verdict: ok" with CRLF.
            // An existing empty/other result is still Findings per core.
            let result = cx.background_spawn(async move { read_result_prefix(&dir, &read_id, b"Verdict: ok\r\n".len() as u64) }).await;
            let _ = desk.update_in(cx, |desk, window, cx| {
                let Some(entry) = desk.reviews.entries.get_mut(&owned) else { return };
                let text = result.as_deref();
                let event = if gone { Event::TerminalGone { result: text } } else { Event::Status { from: Some("working"), to: Some("idle"), result: text } };
                review::apply_event(&mut entry.record, event, time::now());
                entry.task = None;
                let done = matches!(entry.record.state, State::Done { .. });
                let generate = done && desk.reviews.commit.as_ref().is_some_and(|flow| flow.id == owned && !flow.committed);
                desk.save_review(&owned, cx);
                if done && desk.reviews.panel.as_ref().is_some_and(|panel| panel.id == owned) {
                    desk.load_review_panel_body(window, cx);
                }
                if generate {
                    desk.generate_review_commit_message(window, cx);
                }
                desk.drain_review_queue(window, cx);
                cx.notify();
            });
        });
        if let Some(entry) = self.reviews.entries.get_mut(id) {
            entry.task = Some(task);
        }
    }

    fn save_review(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some((dir, entry)) = self.reviews.dir.clone().zip(self.reviews.entries.get(id)) else { return };
        let record = entry.record.clone();
        let previous = self.reviews.persist.take();
        self.reviews.persist = Some(cx.spawn(async move |_, cx| {
            if let Some(previous) = previous {
                previous.await;
            }
            cx.background_spawn(async move {
                if let Err(error) = record.save(&dir) {
                    eprintln!("Could not save review: {error:#}");
                }
            })
            .await;
        }));
    }

    fn dismiss_review(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(entry) = self.reviews.entries.get(id).filter(|_| !self.reviews.removing.contains_key(id)) else { return };
        let record = entry.record.clone();
        if matches!(record.state, State::Running { .. }) || (record.owns_worktree && record.terminal.is_some()) {
            return self.action_error("The review agent has not left its Worktree", window, cx);
        }
        if self.reviews.entries.values().any(|entry| entry.record.subject.repo == record.subject.repo && self.reviews.busy(&entry.record.id)) {
            return self.action_error("Wait for the current review operation to finish", window, cx);
        }
        let Some(session) = self.session.clone() else { return };
        let dir = session.backend.state_dir.clone();
        let root = session.config.repo(&record.subject.repo).map(|repo| repo.path.clone());
        let others: Vec<_> =
            self.reviews.entries.values().filter(|entry| entry.record.subject.repo == record.subject.repo).map(|entry| entry.record.clone()).collect();
        let (desk, seq) = self.reserve_git_action();
        let git = desk.map(|desk| session.backend.git.for_action(desk, seq));
        let label = format!("Removing review · {}", record.subject.repo).into();
        let previous = self.reviews.persist.take();
        let owned = id.to_string();
        let task = cx.spawn_in(window, async move |desk, cx| {
            if let Some(previous) = previous {
                previous.await;
            }
            let (result, record) = cx
                .background_spawn(async move {
                    let mut record = record;
                    let runner = git.as_ref().map_or(session.backend.runner.as_ref(), |git| git as &dyn hj_desk_core::run::Runner);
                    let result = hj_desk_core::exec::dismiss_review(runner, root.as_deref(), &dir, &mut record, &others);
                    (result, record)
                })
                .await;
            let _ = desk.update_in(cx, |desk, window, cx| {
                let activity = desk.reviews.removing.remove(&owned);
                match result {
                    Ok(()) => {
                        if let Some(entry) = desk.reviews.entries.remove(&owned) {
                            if let Some(address) = entry.record.terminal {
                                desk.reviews.address.remove(&address);
                            }
                            let subject = entry.record.subject;
                            if !desk.reviews.entries.values().any(|other| other.record.subject == subject) {
                                desk.reviews.worktrees.discard(&subject);
                            }
                        }
                        desk.reviews.order.retain(|id| id != &owned);
                        if desk.reviews.panel.as_ref().is_some_and(|panel| panel.id == owned) {
                            desk.reviews.panel = None;
                        }
                        if desk.reviews.commit.as_ref().is_some_and(|flow| flow.id == owned) {
                            desk.reviews.commit = None;
                        }
                    }
                    Err(error) => {
                        if let Some(entry) = desk.reviews.entries.get_mut(&owned) {
                            entry.record.owns_worktree = record.owns_worktree;
                            entry.record.folder = record.folder;
                            entry.task = None;
                        }
                        if error.is::<hj_desk_core::run::Cancelled>() {
                            if let Some(activity) = activity {
                                desk.record_cancelled(activity.label);
                            }
                        } else {
                            desk.action_error(error, window, cx);
                        }
                    }
                }
                desk.drain_review_queue(window, cx);
                cx.notify();
            });
        });
        if let Some(entry) = self.reviews.entries.get_mut(id) {
            entry.task = Some(task);
            self.reviews.removing.insert(id.to_owned(), ReviewActivity { seq, started: cx.background_executor().now(), label });
        }
        cx.notify();
    }

    fn open_review(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(record) = self.reviews.entries.get(id).map(|entry| &entry.record) else { return };
        let Some(scope) = self.changes_scope_for_review(&record.subject) else {
            return self.action_error("This review’s original scope is no longer available", window, cx);
        };
        self.open_changes(scope, None, window, cx);
        self.select_review_panel(id, window, cx);
    }

    pub(super) fn review_panel_scope_changed(&mut self, subject: Option<&Subject>) {
        if let Some(panel) = &self.reviews.panel
            && self.reviews.entries.get(&panel.id).map(|entry| &entry.record.subject) != subject
        {
            self.reviews.panel = None;
        }
    }

    fn select_review_panel(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.reviews.panel.as_ref().is_none_or(|panel| panel.id != id) {
            self.reviews.panel = Some(ReviewPanel { id: id.into(), body: PanelBody::Unread });
        }
        self.load_review_panel_body(window, cx);
        cx.notify();
    }

    fn load_review_panel_body(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((panel, dir)) = self.reviews.panel.as_mut().zip(self.reviews.dir.clone()) else { return };
        if !matches!(panel.body, PanelBody::Unread)
            || !self.reviews.entries.get(&panel.id).is_some_and(|entry| matches!(entry.record.state, State::Done { .. }))
        {
            return;
        }
        let id = panel.id.clone();
        let request = Arc::new(());
        let pending = request.clone();
        #[cfg(test)]
        let (read_count, pause) = (self.reviews.body_reads.clone(), self.reviews.pause_body_read.take());
        let task = cx.spawn_in(window, async move |desk, cx| {
            let body = cx
                .background_spawn(async move {
                    #[cfg(test)]
                    read_count.fetch_add(1, Ordering::Relaxed);
                    read_result_prefix(&dir, &id, RESULT_LIMIT).map(SharedString::from)
                })
                .await;
            #[cfg(test)]
            if let Some(pause) = pause {
                let _ = pause.recv().await;
            }
            let _ = desk.update(cx, |desk, cx| {
                let Some(panel) = desk.reviews.panel.as_mut() else { return };
                if matches!(&panel.body, PanelBody::Loading { request, .. } if Arc::ptr_eq(request, &pending)) {
                    panel.body = PanelBody::Loaded(body);
                    cx.notify();
                }
            });
        });
        panel.body = PanelBody::Loading { request, _task: task };
    }

    fn latest_review(&self, subject: &Subject) -> Option<&Entry> {
        self.reviews
            .order
            .iter()
            .filter_map(|id| self.reviews.entries.get(id))
            .find(|entry| &entry.record.subject == subject && !self.reviews.removing.contains_key(&entry.record.id))
    }

    pub(super) fn work_review_chip(&self, item: &hj_desk_core::workitem::WorkItem) -> Option<AnyElement> {
        let entry = self.reviews.order.iter().filter_map(|id| self.reviews.entries.get(id)).find(|entry| {
            let subject = &entry.record.subject;
            !self.reviews.removing.contains_key(&entry.record.id)
                && subject.repo == item.repo
                && match &subject.scope {
                    ScopeKey::Draft(dir) => item.worktree_path() == Some(dir),
                    ScopeKey::Branch { tip_ref, .. } => item.local.iter().chain(&item.remote).any(|branch| &branch.name == tip_ref),
                    _ => false,
                }
        })?;
        Some(self.review_chip(&entry.record, SharedString::from(format!("work-review-{}-{}", item.repo, item.branch))))
    }

    pub(super) fn pr_review_chip(&self, repo: &str, pr: u64) -> Option<AnyElement> {
        let entry = self.latest_review(&Subject { repo: repo.into(), scope: ScopeKey::Pr(pr) })?;
        Some(self.review_chip(&entry.record, SharedString::from(format!("work-review-{repo}-pr-{pr}"))))
    }

    pub(super) fn review_running_count(&self) -> usize {
        self.reviews.entries.values().filter(|entry| matches!(entry.record.state, State::Running { .. })).count()
    }

    fn review_outdated(&self, record: &Review) -> bool {
        if record.started_at.is_none() || (record.revision.base_sha.is_none() && record.revision.head_sha.is_none() && record.revision.draft_digest.is_none()) {
            return false;
        }
        let ref_sha = |name: &str| {
            self.snapshot
                .repos
                .iter()
                .find(|repo| repo.id == record.subject.repo)
                .and_then(|repo| repo.branches.iter().find(|branch| branch.name == name))
                .map(|branch| branch.sha.as_str())
        };
        match &record.subject.scope {
            ScopeKey::Draft(_) | ScopeKey::Compare { new: review::CompareHead::Worktree(_), .. } => {
                !self.reviews.worktrees.matches(&record.subject, record.revision.draft_digest.as_deref())
            }
            ScopeKey::Branch { tip_ref, .. } => ref_sha(tip_ref).is_some_and(|sha| record.revision.head_sha.as_deref() != Some(sha)),
            ScopeKey::Pr(_) => {
                let scope = self.changes_scope_for_review(&record.subject);
                let Some(hj_desk_core::diff::Scope::Pr { source, .. }) = scope.map(|scope| scope.source) else { return true };
                ref_sha(&source).is_some_and(|sha| record.revision.head_sha.as_deref() != Some(sha))
            }
            ScopeKey::Commit(_) | ScopeKey::Compare { .. } => false,
        }
    }

    pub(super) fn render_review_controls(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let subject = self.visible_review_scope()?.review_subject()?;
        let dirty = self.visible_draft_has_changes();
        let target = Target::ReviewScope { subject: subject.clone(), dirty };
        let actions = self.render_review_buttons(target, "diff-review", Some("diff-commit-review"), cx);
        let chip = self.latest_review(&subject).map(|entry| {
            let id = entry.record.id.clone();
            Button::new("diff-review-chip")
                .accessibility_id("diff-review-chip")
                .accessibility_label(format!("Review: {}", entry.record.label))
                .small()
                .ghost()
                .child(self.review_chip(&entry.record, "diff-review-chip-state"))
                .on_click(cx.listener(move |desk, _, window, cx| desk.open_review(&id, window, cx)))
        });
        Some(h_flex().max_w_full().min_w_0().flex_wrap().gap_1().children(actions).children(chip).into_any_element())
    }

    pub(super) fn render_review_buttons(&self, target: Target, start_id: &'static str, commit_id: Option<&'static str>, cx: &Context<Self>) -> Vec<AnyElement> {
        let Some(session) = &self.session else { return vec![] };
        let items = action::menu(&target, &self.snapshot.env(&session.config));
        [(Some(start_id), "review.start", "Review with agent"), (commit_id, "review.commit", "Commit with review")]
            .into_iter()
            .filter_map(|(element, key, caption)| {
                let element = element?;
                let mut group = items.iter().filter(|item| item.id.split(':').next() == Some(key));
                let first = group.next()?;
                let single = group.next().is_none();
                let full_label = if single { first.label.clone() } else { caption.to_owned() };
                let compact = element.starts_with("diff-") && self.changes.is_narrow();
                let button = Button::new(element)
                    .accessibility_id(element)
                    .when(compact, |button| button.xsmall())
                    .when(!compact, |button| button.small())
                    .outline()
                    .desk_label(if compact { if key == "review.commit" { "Commit…" } else { "Review" }.to_owned() } else { full_label.clone() })
                    .accessibility_label(full_label.clone())
                    .disabled(first.disabled.is_some())
                    .when_some(first.disabled.clone().or_else(|| compact.then_some(full_label)), |button, tip| button.tooltip(tip));
                let target = target.clone();
                let chosen = first.id.clone();
                Some(
                    button
                        .on_click(cx.listener(move |desk, _, window, cx| {
                            if single {
                                desk.invoke(target.clone(), &chosen, window, cx);
                            } else {
                                desk.open_menu(target.clone(), window.mouse_position(), window, cx);
                            }
                        }))
                        .into_any_element(),
                )
            })
            .collect()
    }

    pub(super) fn review_chip(&self, record: &Review, id: impl Into<ElementId>) -> AnyElement {
        let (tag, label) = match &record.state {
            State::Queued => (Tag::secondary(), "Queued"),
            State::Running { waiting: false } => (Tag::info(), "Reviewing"),
            State::Running { waiting: true } => (Tag::warning(), "Waiting for the agent"),
            State::Done { verdict: Verdict::Ok } => (Tag::success(), "Review ok"),
            State::Done { verdict: Verdict::Findings } => (Tag::warning(), "Findings"),
            State::Failed { .. } => (Tag::danger(), "Review failed"),
            State::Cancelled => (Tag::secondary(), "Cancelled"),
        };
        let (tag, label) = if self.review_outdated(record) { (Tag::secondary(), format!("{label} · outdated")) } else { (tag, label.to_owned()) };
        div().id(id).test_support().role(Role::Label).aria_label(label.clone()).child(compact_tag(tag.outline()).child(label)).into_any_element()
    }

    pub(super) fn render_review_panel(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let panel = self.reviews.panel.as_ref()?;
        let entry = self.reviews.entries.get(&panel.id)?;
        let record = &entry.record;
        if self.visible_review_scope()?.review_subject().as_ref() != Some(&record.subject) {
            return None;
        }
        let theme = cx.theme();
        let body: SharedString = match (&record.state, &panel.body) {
            (State::Done { .. }, PanelBody::Loaded(Some(result))) => result.clone(),
            (State::Done { .. }, PanelBody::Loaded(None)) => "Review result is unavailable".into(),
            (State::Done { .. }, _) => "Loading review…".into(),
            (State::Failed { reason }, _) => reason.clone().into(),
            (State::Cancelled, _) => "Review cancelled".into(),
            _ => format!("The agent is reviewing {}…", record.label).into(),
        };
        let target = Target::Review { record: Box::new(record.clone()) };
        let action = |button, label, id: &'static str, disabled| {
            let target = target.clone();
            Button::new(button)
                .xsmall()
                .ghost()
                .desk_label(label)
                .disabled(disabled)
                .on_click(cx.listener(move |desk, _, window, cx| desk.invoke(target.clone(), id, window, cx)))
        };
        let dismiss_disabled = self.reviews.removing.contains_key(&record.id)
            || matches!(record.state, State::Running { .. })
            || (record.owns_worktree && record.terminal.is_some());
        Some(
            v_flex()
                .id("diff-review-panel")
                .accessibility_id("diff-review-panel")
                .test_support()
                .role(Role::Group)
                .aria_label("Review result")
                .size_full()
                .min_h_0()
                .min_w_0()
                .overflow_hidden()
                .child(
                    h_flex()
                        .id("diff-review-header")
                        .test_support()
                        .min_h(SECTION_HEADER_H)
                        .min_w_0()
                        .px_3()
                        .flex_wrap()
                        .gap(px(4.))
                        .flex_none()
                        .border_b_1()
                        .border_color(theme.border)
                        .child(self.review_chip(record, "diff-panel-review-state"))
                        .child(div().truncate().text_size(UI_FONT).child(record.agent.clone()))
                        .child(div().flex_none().text_size(ROW_META_FONT).text_color(theme.muted_foreground).child(model::ago(time::now(), record.queued_at)))
                        .child(div().flex_1())
                        .child(action("diff-review-goto", "Go to agent", "review.focus", record.terminal.is_none()))
                        .child(
                            Button::new("diff-review-send")
                                .xsmall()
                                .ghost()
                                .desk_label("Follow-up…")
                                .accessibility_label("Send follow-up…")
                                .tooltip("Send follow-up…")
                                .disabled(record.terminal.is_none())
                                .on_click(cx.listener({
                                    let id = record.id.clone();
                                    move |desk, _, window, cx| {
                                        let address = desk.reviews.entries.get(&id).and_then(|entry| entry.record.terminal.as_deref());
                                        if let Some(terminal) =
                                            address.and_then(|address| desk.snapshot.terminals.iter().find(|terminal| terminal.address == address)).cloned()
                                        {
                                            desk.invoke(Target::Agent { terminal }, "agent.send", window, cx);
                                        }
                                    }
                                })),
                        )
                        .child(
                            Button::new("diff-review-copy")
                                .xsmall()
                                .w_6()
                                .h_6()
                                .ghost()
                                .icon(IconName::Copy)
                                .accessibility_label("Copy review")
                                .tooltip("Copy review")
                                .disabled(!matches!(panel.body, PanelBody::Loaded(Some(_))))
                                .on_click(cx.listener({
                                    let body = body.clone();
                                    move |_, _, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(body.to_string()))
                                })),
                        )
                        .child(action("diff-review-dismiss", "Dismiss", "review.dismiss", dismiss_disabled))
                        .child(
                            Button::new("diff-review-close")
                                .xsmall()
                                .w_6()
                                .h_6()
                                .ghost()
                                .desk_label("×")
                                .accessibility_label("Close review")
                                .tooltip("Close review")
                                .on_click(cx.listener(|desk, _, _, cx| {
                                    desk.reviews.panel = None;
                                    cx.notify();
                                })),
                        ),
                )
                .child(
                    div()
                        .id("diff-review-result")
                        .test_support()
                        .role(Role::Label)
                        .aria_label(body.clone())
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .p_3()
                        .text_size(UI_FONT)
                        .child(TextView::markdown("review-markdown", body).text_size(UI_FONT).selectable(true)),
                )
                .into_any_element(),
        )
    }

    pub(super) fn render_reviews(&self, cx: &Context<Self>) -> AnyElement {
        let owner = cx.weak_entity();
        let list = uniform_list("reviews-rows", self.reviews.order.len(), move |range, _, cx| {
            let Some(entity) = owner.upgrade() else { return Vec::new() };
            let desk = entity.read(cx);
            let theme = cx.theme();
            range
                .filter_map(|ix| {
                    let id = desk.reviews.order.get(ix)?.clone();
                    let entry = desk.reviews.entries.get(&id)?;
                    let record = &entry.record;
                    let target = Target::Review { record: Box::new(record.clone()) };
                    let action_owner = owner.clone();
                    let row_owner = owner.clone();
                    let label = record.label.clone();
                    let age = model::ago(time::now(), record.queued_at);
                    Some(
                        h_flex()
                            .id(SharedString::from(format!("review-row-{id}")))
                            .accessibility_id(format!("review-row-{id}"))
                            .test_support()
                            .role(Role::Button)
                            .aria_label(label.clone())
                            .h_6()
                            .gap_2()
                            .px_3()
                            .cursor_pointer()
                            .hover(|row| row.bg(theme.list_hover))
                            .child(desk.review_chip(record, SharedString::from(format!("review-state-{id}"))))
                            .child(
                                div()
                                    .id(SharedString::from(format!("review-label-{id}")))
                                    .test_support()
                                    .min_w_0()
                                    .flex_1()
                                    .truncate()
                                    .text_ellipsis_middle()
                                    .child(label),
                            )
                            .child(
                                div()
                                    .id(SharedString::from(format!("review-agent-{id}")))
                                    .test_support()
                                    .text_size(ROW_META_FONT)
                                    .text_color(theme.muted_foreground)
                                    .child(record.agent.clone()),
                            )
                            .child(
                                div()
                                    .id(SharedString::from(format!("review-age-{id}")))
                                    .test_support()
                                    .text_size(ROW_META_FONT)
                                    .text_color(theme.muted_foreground)
                                    .child(age),
                            )
                            .on_click(move |_, window, cx| {
                                let _ = row_owner.update(cx, |desk, cx| desk.open_review(&id, window, cx));
                            })
                            .on_mouse_down(gpui_kit::MouseButton::Right, move |event, window, cx| {
                                let _ = action_owner.update(cx, |desk, cx| desk.open_menu(target.clone(), event.position, window, cx));
                            })
                            .into_any_element(),
                    )
                })
                .collect()
        })
        .flex_1()
        .min_h_0();
        v_flex()
            .id("menu-reviews-log")
            .accessibility_id("menu-reviews-log")
            .test_support()
            .role(Role::Group)
            .aria_label("Review list")
            .flex_1()
            .min_h_0()
            .pt_2()
            .text_size(ROW_META_FONT)
            .when(self.reviews.entries.is_empty(), |body| {
                body.child(
                    div()
                        .id("reviews-empty")
                        .test_support()
                        .aria_label("No reviews yet")
                        .px_3()
                        .py_2()
                        .text_color(cx.theme().muted_foreground)
                        .child("No reviews yet"),
                )
            })
            .when(!self.reviews.entries.is_empty(), |body| body.child(list))
            .into_any_element()
    }

    pub(super) fn push_review_commit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(flow) = self.reviews.commit.as_ref().filter(|flow| flow.committed) else { return };
        let Some(env) = self.snapshot.repo_env(&flow.repo) else { return };
        let Some(branch) = env.worktrees.iter().find(|tree| tree.path == flow.dir).and_then(|tree| tree.branch.as_deref()) else { return };
        if branch != flow.branch {
            return self.action_error("This Worktree switched branches after the review", window, cx);
        }
        let Some(branch) = self.snapshot.repos.iter().find(|repo| repo.id == flow.repo).and_then(|repo| repo.branches.iter().find(|ref_| ref_.name == branch))
        else {
            return;
        };
        let target = Target::Branch {
            repo: flow.repo.clone(),
            name: branch.name.clone(),
            kind: branch.kind.clone(),
            upstream: branch.upstream.clone(),
            sha: branch.sha.clone(),
        };
        if self.menus.is_running(&target, "branch.push") {
            return;
        }
        let review_id = flow.id.clone();
        self.invoke_with(
            target,
            "branch.push",
            Answers::new(),
            Some(Box::new(move |desk, report, _, cx| {
                if report.ok() && desk.reviews.commit.as_ref().is_some_and(|flow| flow.id == review_id) {
                    desk.reviews.commit = None;
                    cx.notify();
                }
            })),
            window,
            cx,
        );
    }

    pub(super) fn render_review_commit_steps(&self, dir: &Path, cx: &Context<Self>) -> Option<AnyElement> {
        let flow = self.reviews.commit.as_ref().filter(|flow| flow.dir == dir)?;
        let record = &self.reviews.entries.get(&flow.id)?.record;
        let id = flow.id.clone();
        let theme = cx.theme();
        Some(
            h_flex()
                .id("detail-review-steps")
                .test_support()
                .h_6()
                .w_full()
                .border_1()
                .border_color(theme.border)
                .text_size(UI_FONT)
                .child(
                    h_flex()
                        .id("detail-step-review")
                        .test_support()
                        .flex_1()
                        .h_full()
                        .px_1()
                        .border_r_1()
                        .border_color(theme.border)
                        .child(
                            Button::new("detail-review-open")
                                .xsmall()
                                .ghost()
                                .desk_label("Review")
                                .on_click(cx.listener(move |desk, _, window, cx| desk.open_review(&id, window, cx))),
                        )
                        .child(self.review_chip(record, "detail-review-state")),
                )
                .child(div().id("detail-step-commit").test_support().h_full().px_2().border_r_1().border_color(theme.border).child(if flow.committed {
                    "Committed"
                } else {
                    "Commit"
                }))
                .child(
                    h_flex().id("detail-step-push").test_support().h_full().border_r_1().border_color(theme.border).child(
                        Button::new("detail-push-now")
                            .xsmall()
                            .ghost()
                            .desk_label("Push")
                            .disabled(!flow.committed)
                            .on_click(cx.listener(|desk, _, window, cx| desk.push_review_commit(window, cx))),
                    ),
                )
                .child(Button::new("detail-steps-close").xsmall().ghost().desk_label("×").tooltip("Close review steps").on_click(cx.listener(
                    |desk, _, _, cx| {
                        desk.reviews.commit = None;
                        cx.notify();
                    },
                )))
                .into_any_element(),
        )
    }
}
