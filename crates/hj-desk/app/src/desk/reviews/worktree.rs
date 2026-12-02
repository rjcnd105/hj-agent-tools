use super::{HjDesk, ScopeKey, Subject};
use gpui_kit::{AppContext as _, Context, Task, Window};
use hj_desk_core::{diff, review::CompareHead};
use std::{
    collections::{HashMap, HashSet},
    path::Path,
};

#[derive(Default)]
pub(super) struct WorktreeChecks {
    verified: HashMap<Subject, String>,
    pending: HashSet<Subject>,
    in_flight: HashSet<Subject>,
    reading: Option<Task<()>>,
}

impl WorktreeChecks {
    pub(super) fn matches(&self, subject: &Subject, digest: Option<&str>) -> bool {
        self.verified.get(subject).is_some_and(|current| Some(current.as_str()) == digest)
    }

    pub(super) fn discard(&mut self, subject: &Subject) {
        self.verified.remove(subject);
        self.pending.remove(subject);
        self.in_flight.remove(subject);
    }
}

fn worktree(subject: &Subject) -> Option<&Path> {
    match &subject.scope {
        ScopeKey::Draft(dir) | ScopeKey::Compare { new: CompareHead::Worktree(dir), .. } => Some(dir),
        _ => None,
    }
}

impl HjDesk {
    pub(in crate::desk) fn refresh_review_worktrees(&mut self, window: &Window, cx: &mut Context<Self>, includes: impl Fn(&Subject, &Path) -> bool) {
        let visible = self.visible_review_scope().and_then(|scope| scope.review_subject());
        let checks = &mut self.reviews.worktrees;
        let mut invalidated = false;
        for entry in self.reviews.entries.values() {
            let subject = &entry.record.subject;
            if entry.record.revision.draft_digest.is_none() || !worktree(subject).is_some_and(|path| includes(subject, path)) {
                continue;
            }
            // Unknown content must not show the old verdict as current. Drafts can
            // be shown on Work rows; only resolve a historical Compare while it is
            // visible, rather than rereading every old comparison after an edit.
            invalidated |= checks.verified.remove(subject).is_some();
            checks.in_flight.remove(subject);
            if matches!(&subject.scope, ScopeKey::Draft(_)) || visible.as_ref() == Some(subject) {
                checks.pending.insert(subject.clone());
            }
        }
        if invalidated {
            cx.notify();
        }
        self.read_review_worktrees(window, cx);
    }

    fn read_review_worktrees(&mut self, window: &Window, cx: &mut Context<Self>) {
        let checks = &mut self.reviews.worktrees;
        if checks.reading.is_some() || checks.pending.is_empty() {
            return;
        }
        let Some(session) = self.session.as_ref() else { return };
        let runner = session.backend.runner.clone();
        let revision = self.session_revision;
        let pending = std::mem::take(&mut checks.pending);
        let visible = self.visible_review_scope().and_then(|scope| scope.review_subject());
        let jobs = pending
            .into_iter()
            .filter(|subject| matches!(subject.scope, ScopeKey::Draft(_)) || visible.as_ref() == Some(subject))
            .filter_map(|subject| self.changes_scope_for_review(&subject).map(|scope| (subject, scope)))
            .collect::<Vec<_>>();
        if jobs.is_empty() {
            return;
        }
        self.reviews.worktrees.in_flight.extend(jobs.iter().map(|(subject, _)| subject.clone()));
        self.reviews.worktrees.reading = Some(cx.spawn_in(window, async move |desk, cx| {
            let checked = cx
                .background_spawn(async move {
                    jobs.into_iter()
                        .filter_map(|(subject, scope)| {
                            let changes = diff::changes(runner.as_ref(), &scope.root, &scope.source).ok()?;
                            let digest = diff::worktree_review_digest(runner.as_ref(), &scope.root, &changes).ok()??;
                            Some((subject, digest))
                        })
                        .collect::<Vec<_>>()
                })
                .await;
            let _ = desk.update_in(cx, |desk, window, cx| {
                let checks = &mut desk.reviews.worktrees;
                checks.reading = None;
                if revision == desk.session_revision {
                    for (subject, digest) in checked {
                        if checks.in_flight.remove(&subject) {
                            checks.verified.insert(subject, digest);
                        }
                    }
                }
                checks.in_flight.clear();
                desk.read_review_worktrees(window, cx);
                cx.notify();
            });
        }));
    }
}
