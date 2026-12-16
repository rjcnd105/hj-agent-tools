//! Enqueue owner-local reviews and hand each reserved slot to the existing runner.

use super::{CommitFlow, Entry, HjDesk, Launch, ReviewActivity, review_id};
use crate::{
    desk::changes::ViewScope,
    model::{Selection, SelectionKind},
};
use gpui_kit::{AppContext as _, Context, Task, Window};
use hj_desk_core::{
    exec::{self, ReviewLaunch},
    herdr::AgentSpec,
    packet::RepoContext,
    review::{self, Event, Review, Revision, ScopeKey, State, Subject},
    ticket::Ticket,
    time,
    workitem::WorkItem,
};
use std::collections::HashSet;

#[cfg(test)]
#[path = "reviews_batch_tests.rs"]
mod tests;

pub(super) struct PendingReview {
    scope: ViewScope,
    agent: AgentSpec,
    commit: bool,
    item: Option<WorkItem>,
    tickets: Vec<Ticket>,
    context: RepoContext,
    git_action: (Option<String>, u64),
    persisted: bool,
}

impl HjDesk {
    pub(in crate::desk) fn start_pr_reviews(&mut self, subjects: Vec<Subject>, agent: AgentSpec, window: &mut Window, cx: &mut Context<Self>) {
        let mut queued = Vec::with_capacity(subjects.len());
        let mut error = None;
        for subject in subjects {
            match self.enqueue_review(subject, agent.clone(), None, window, cx) {
                Ok(id) => queued.push(id),
                Err(reason) => {
                    error.get_or_insert(reason);
                }
            }
        }
        if let Some(error) = error {
            self.action_error(error, window, cx);
        }
        if !queued.is_empty() {
            self.clear_pr_checks(cx);
            self.show_reviews_log(cx);
            self.persist_queued_reviews(queued, window, cx);
        }
    }

    pub(in crate::desk) fn launch_agent_review(
        &mut self,
        subject: Subject,
        agent: AgentSpec,
        interactive_commit: Option<bool>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), &'static str> {
        let id = self.enqueue_review(subject, agent, interactive_commit, window, cx)?;
        self.persist_queued_reviews(vec![id], window, cx);
        Ok(())
    }

    fn enqueue_review(
        &mut self,
        subject: Subject,
        agent: AgentSpec,
        interactive_commit: Option<bool>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<String, &'static str> {
        let commit = interactive_commit == Some(true);
        let Some(session) = self.session.clone() else { return Err("No review session is available") };
        if self.reviews.load.is_some() {
            return Err("Reviews are still loading");
        }
        let scope = self
            .visible_review_scope()
            .filter(|scope| scope.review_subject().as_ref() == Some(&subject))
            .cloned()
            .or_else(|| self.changes_scope_for_review(&subject));
        let Some(scope) = scope else { return Err("The review scope is no longer available") };
        let Some(subject) = scope.review_subject() else { return Err("These changes do not support agent review") };
        if self.latest_review(&subject).is_some_and(|entry| matches!(entry.record.state, State::Queued | State::Running { .. })) {
            return Err("A review of these changes is already queued or running");
        }
        let item = match &subject.scope {
            ScopeKey::Draft(dir) => self.snapshot.items.iter().find(|item| item.repo == subject.repo && item.worktree_path() == Some(dir)),
            ScopeKey::Branch { tip_ref, .. } => {
                self.snapshot.item(&subject.repo, tip_ref).or_else(|| self.snapshot.item(&subject.repo, tip_ref.split_once('/')?.1))
            }
            ScopeKey::Commit(sha) => {
                self.snapshot.items.iter().find(|item| item.repo == subject.repo && item.worktree.as_ref().is_some_and(|tree| tree.sha == *sha))
            }
            ScopeKey::Pr(id) => self.snapshot.items.iter().find(|item| item.repo == subject.repo && item.prs.iter().any(|pr| pr.id == *id)),
            ScopeKey::Compare { .. } => None,
        }
        .cloned();
        // Capture the originating Desk's Tracker context. A later Desk switch cannot change it.
        let desk = self.desk().filter(|desk| desk.repos.contains(&subject.repo));
        let tickets: Vec<_> = item
            .iter()
            .flat_map(|item| &item.tickets)
            .filter_map(|key| {
                let desk = desk?;
                let tracker = &desk.project(key.project())?.tracker;
                self.tickets
                    .all()
                    .iter()
                    .find(|ticket| ticket.key == *key && ticket.source.as_ref().is_some_and(|source| source.desk == desk.name && source.id == *tracker))
            })
            .cloned()
            .collect();
        let forge = session.backend.forge_refs.get(&subject.repo).cloned();
        let keys = item.as_ref().map_or(&[][..], |item| &item.tickets);
        let context = RepoContext::new(&session.config, forge, keys);
        let id = review_id();
        let record = Review::queued(
            id.clone(),
            subject,
            Revision { base_sha: None, head_sha: None, draft_digest: None },
            scope.label.clone(),
            agent.name.clone(),
            time::now(),
        );
        if commit && let ScopeKey::Draft(dir) = &record.subject.scope {
            let repo = record.subject.repo.clone();
            let branch = self.snapshot.repo_env(&repo).and_then(|env| env.worktrees.iter().find(|tree| tree.path == *dir)).and_then(|tree| tree.branch.clone());
            let Some(branch) = branch else { return Err("Check out a branch to commit with review") };
            self.reviews.commit = Some(CommitFlow { id: id.clone(), repo: repo.clone(), dir: dir.clone(), branch: branch.clone(), committed: false });
            self.ui.selected = Some(Selection::InRepo { repo, kind: SelectionKind::Item, name: branch });
            self.reload_detail(window, cx);
        }
        if interactive_commit.is_some() {
            self.open_changes(scope.clone(), None, window, cx);
            self.select_review_panel(&id, window, cx);
        }
        let mut entry = Entry::new(record);
        let git_action = self.reserve_git_action();
        entry.pending = Some(PendingReview { scope, agent, commit, item, tickets, context, git_action, persisted: false });
        self.reviews.order.insert(0, id.clone());
        self.reviews.entries.insert(id.clone(), entry);
        cx.notify();
        Ok(id)
    }

    fn persist_queued_reviews(&mut self, ids: Vec<String>, window: &Window, cx: &mut Context<Self>) {
        let Some(dir) = self.reviews.dir.clone() else { return };
        let records = ids.iter().map(|id| self.reviews.entries[id].record.clone()).collect::<Vec<_>>();
        let previous = self.reviews.persist.take();
        self.reviews.persist = Some(cx.spawn_in(window, async move |desk, cx| {
            if let Some(previous) = previous {
                previous.await;
            }
            let state_dir = dir.clone();
            let results = cx.background_spawn(async move { records.into_iter().map(|record| (record.save(&state_dir), record.id)).collect::<Vec<_>>() }).await;
            let _ = desk.update_in(cx, |desk, window, cx| {
                if desk.reviews.dir.as_ref() != Some(&dir) {
                    return;
                }
                for (result, id) in results {
                    let Some(entry) = desk.reviews.entries.get_mut(&id) else { continue };
                    match result {
                        Ok(()) => {
                            if let Some(pending) = &mut entry.pending {
                                pending.persisted = true;
                            }
                        }
                        Err(error) => {
                            entry.pending = None;
                            let reason = format!("Could not save queued review: {error:#}");
                            review::apply_event(&mut entry.record, Event::StartFailed(&reason), time::now());
                            desk.action_error(reason, window, cx);
                        }
                    }
                }
                desk.drain_review_queue(window, cx);
                cx.notify();
            });
        }));
    }

    pub(super) fn drain_review_queue(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        loop {
            let busy: HashSet<_> =
                self.reviews.entries.values().filter(|entry| self.reviews.busy(&entry.record.id)).map(|entry| entry.record.subject.repo.as_str()).collect();
            let candidates: Vec<_> = self
                .reviews
                .order
                .iter()
                .rev()
                .filter_map(|id| self.reviews.entries.get(id))
                .filter(|entry| {
                    matches!(entry.record.state, State::Running { .. })
                        || (!self.reviews.removing.contains_key(&entry.record.id)
                            && entry.pending.as_ref().is_some_and(|pending| pending.persisted)
                            && !busy.contains(entry.record.subject.repo.as_str()))
                })
                .map(|entry| entry.record.clone())
                .collect();
            let Some(index) = review::next_to_start(&candidates) else { return };
            self.start_background_review(&candidates[index].id, window, cx);
        }
    }

    pub(in crate::desk) fn cancel_queued_reviews_on_quit(&mut self, cx: &mut Context<Self>) -> Task<()> {
        let dir = self.reviews.dir.clone();
        let now = time::now();
        let cancelled: Vec<_> = self
            .reviews
            .entries
            .values_mut()
            .filter(|entry| entry.record.state == State::Queued)
            .map(|entry| {
                entry.pending = None;
                review::apply_event(&mut entry.record, Event::Cancel, now);
                entry.record.clone()
            })
            .collect();
        let previous = self.reviews.persist.take();
        cx.spawn(async move |_, cx| {
            if let Some(previous) = previous {
                previous.await;
            }
            if let Some(dir) = dir
                && !cancelled.is_empty()
            {
                cx.background_spawn(async move {
                    for record in cancelled {
                        if let Err(error) = record.save(&dir) {
                            eprintln!("Could not save cancelled review: {error:#}");
                        }
                    }
                })
                .await;
            }
        })
    }

    fn start_background_review(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let entry = self.reviews.entries.get_mut(id).expect("the queue selected an existing review");
        let PendingReview { scope, agent, commit, item, tickets, context, git_action, .. } = entry.pending.take().expect("a queued review has pending work");
        let Some(session) = self.session.clone().filter(|session| {
            self.reviews.dir.as_ref() == Some(&session.backend.state_dir)
                && session.config.repo(&entry.record.subject.repo).is_some_and(|repo| repo.path == scope.root)
        }) else {
            review::apply_event(&mut entry.record, Event::StartFailed("The Repository is no longer available"), time::now());
            self.save_review(id, cx);
            cx.notify();
            return;
        };
        // The UI reserves a running slot now. The worker's record stays
        // queued (and cancellable) until launch_review starts the Agent.
        let mut launch = entry.record.clone();
        review::apply_event(&mut entry.record, Event::Starting, time::now());
        let (origin, seq) = git_action;
        let label = format!("Starting review · {}", entry.record.subject.repo).into();
        let activity = ReviewActivity { seq, started: cx.background_executor().now(), label };
        self.reviews.launching.insert(id.to_owned(), Launch { activity, removed: HashSet::new() });
        let previous = self
            .reviews
            .order
            .iter()
            .filter(|other| other.as_str() != id)
            .filter_map(|other| self.reviews.entries.get(other))
            .find(|other| other.record.subject == launch.subject && !self.reviews.removing.contains_key(&other.record.id))
            .map(|entry| entry.record.clone());
        let dir = session.backend.state_dir.clone();
        let starting_id = id.to_owned();
        let git = origin.map(|desk| session.backend.git.for_action(desk, seq));
        #[cfg(test)]
        let pause = self.reviews.pause_launch_reply.take_if(|(scope, _)| scope == &launch.subject.scope);
        let task = cx.spawn_in(window, async move |desk, cx| {
            let work_dir = dir.clone();
            let (record, warning) = cx
                .background_spawn(async move {
                    let fetch = scope.fetch.as_ref().map(|f| (f.remote.as_str(), f.source.as_str(), f.target.as_str()));
                    let request = ReviewLaunch {
                        root: &scope.root,
                        state_dir: &work_dir,
                        scope: &scope.source,
                        fetch,
                        agent: &agent,
                        item: item.as_ref(),
                        tickets: &tickets,
                        context: &context,
                        commit_after_review: commit,
                    };
                    let runner = git.as_ref().map_or(session.backend.runner.as_ref(), |git| git as &dyn hj_desk_core::run::Runner);
                    let warning = match exec::launch_review(runner, &mut launch, request) {
                        Ok(warning) => warning,
                        Err(error) => {
                            if error.is::<hj_desk_core::run::Cancelled>() {
                                review::apply_event(&mut launch, Event::Cancel, time::now());
                            } else {
                                review::apply_event(&mut launch, Event::StartFailed(&format!("{error:#}")), time::now());
                            }
                            launch.save(&work_dir).err().map(|error| format!("Could not save the review: {error:#}"))
                        }
                    };
                    (launch, warning)
                })
                .await;
            #[cfg(test)]
            if let Some((_, release)) = pause {
                let _ = release.recv().await;
            }
            let _ = desk.update_in(cx, |desk, window, cx| {
                if desk.reviews.dir.as_ref() != Some(&dir) || !desk.reviews.entries.contains_key(&starting_id) {
                    return;
                }
                let Some(Launch { removed, activity }) = desk.reviews.launching.remove(&starting_id) else { return };
                if record.state == State::Cancelled {
                    desk.record_cancelled(activity.label);
                }
                let started = matches!(record.state, State::Running { .. });
                if let Some(address) = &record.terminal {
                    desk.reviews.address.insert(address.clone(), record.id.clone());
                }
                let worktree_subject = record.revision.draft_digest.is_some().then(|| record.subject.clone());
                desk.reviews.entries.insert(starting_id.clone(), Entry::new(record));
                if let Some(subject) = worktree_subject {
                    desk.refresh_review_worktrees(window, cx, |candidate, _| candidate == &subject);
                }
                if let Some(warning) = warning {
                    desk.action_error(warning, window, cx);
                }
                if let Some(previous) = previous.filter(|old| started && old.terminal.is_none()) {
                    desk.dismiss_review(&previous.id, window, cx);
                }
                if let Some(address) = desk.reviews.entries.get(&starting_id).and_then(|entry| entry.record.terminal.clone()) {
                    if desk.snapshot.terminals.iter().any(|terminal| terminal.address == address) {
                        desk.refresh_review_terminal(&address, window, cx);
                    } else if removed.contains(&address) {
                        desk.review_terminal(&address, None, window, cx);
                    }
                }
                desk.drain_review_queue(window, cx);
                cx.notify();
            });
        });
        self.reviews.entries.get_mut(id).expect("the review was just marked starting").task = Some(task);
        cx.notify();
    }
}
