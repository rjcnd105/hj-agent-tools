//! Read running actions directly from the queue. The clock never owns an action.
use super::*;
use crate::desk::{FOOTER_ICON_BUTTON_H, tabular_numbers};
use model::git_logs::RunId;
use std::time::Duration;

#[cfg(test)]
#[path = "activity_tests.rs"]
mod tests;

const SHOW_AFTER: Duration = Duration::from_millis(300);
pub(in crate::desk) const ELAPSED_AFTER: Duration = Duration::from_secs(5);

// Reflog menu labels include commit titles. Only use the toolbar verb in live rows.
pub(super) fn progress_label(target: &Target, item: &MenuItem) -> SharedString {
    if let Some(repo) = fetch_repository(target, &item.id) {
        return format!("{} · {repo}", item.label).into();
    }
    crate::desk::TOOLBAR_HISTORY.iter().find(|cmd| cmd.action == item.id).map_or_else(|| item.label.clone().into(), |cmd| cmd.label.into())
}

impl Running {
    pub(super) fn new(target: Target, action: String, label: SharedString, lane: Lane, task: Task<()>, started: Instant) -> Self {
        let verb = label.trim_end_matches('…');
        let (footer_label, git_label) = match &lane {
            Lane::Repo(repo) if !verb.ends_with(&format!(" · {repo}")) => {
                (format!("{verb} · {repo}").into(), format!("Show Git logs for {verb} in {repo}").into())
            }
            _ => (label.clone(), format!("Show Git logs for {verb}").into()),
        };
        Self {
            started,
            phases: Arc::default(),
            phase: None,
            footer_label,
            git_label,
            target,
            action,
            label,
            lane,
            push_message: None,
            fetch: None,
            _task: task,
        }
    }
}

fn next_boundary(started: Instant, now: Instant) -> Instant {
    let age = now.saturating_duration_since(started);
    started
        + if age < SHOW_AFTER {
            SHOW_AFTER
        } else if age < ELAPSED_AFTER {
            ELAPSED_AFTER
        } else {
            Duration::from_secs(age.as_secs() + 1)
        }
}

enum Opens {
    Git(RunId, SharedString),
    Reviews,
    Activity,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::desk) enum ActivityState {
    Running { seq: u64, started: Instant },
    Queued,
}

pub(in crate::desk) struct Activity {
    pub state: ActivityState,
    pub label: SharedString,
    detail: Option<SharedString>,
    hook: bool,
    opens: Opens,
}

impl Activity {
    fn queued(label: &SharedString) -> Self {
        Self { label: label.clone(), state: ActivityState::Queued, detail: None, hook: false, opens: Opens::Activity }
    }
}

impl HjDesk {
    pub(in crate::desk) fn render_activity_toggle(&self, cx: &Context<Self>) -> Button {
        Button::new("menu-activity-toggle")
            .accessibility_id("menu-activity-toggle")
            .ghost()
            .small()
            .icon(IconName::PanelBottom)
            .selected(self.menus.show_activity)
            .tooltip("Activity log (⌘L)")
            .accessibility_label("Activity log")
            .on_click(cx.listener(|desk, _, window, cx| desk.toggle_activity(window, cx)))
    }

    pub(in crate::desk) fn git_tab_visible(&self) -> bool {
        self.menus.show_activity && self.menus.log_tab == LogTab::Git
    }

    pub(in crate::desk) fn git_action_footer(&self) -> (usize, Option<model::git_logs::RunId>) {
        self.session
            .as_ref()
            .zip(self.desk())
            .map_or((0, None), |(session, desk)| session.backend.git.logs.action_footer(&desk.name, self.menus.running.first_key_value().map(|(&id, _)| id)))
    }

    pub(in crate::desk) fn activities(&self) -> impl Iterator<Item = Activity> + '_ {
        let actions = self.menus.running.iter().map(|(&seq, job)| (job.started, seq, &job.footer_label, Some(job)));
        let reviews = self.reviews.activities().map(|review| (review.started, review.seq, &review.label, None));
        // Reviews reserve their sequence before waiting for a launch slot.
        let mut running: Vec<_> = actions.chain(reviews).collect();
        running.sort_unstable_by_key(|&(started, seq, ..)| (started, seq));
        let live = self.session.as_ref().filter(|_| !running.is_empty()).map(|session| session.backend.git.logs.live());
        let running = running.into_iter().map(move |(started, seq, label, job)| {
            let git = live.as_ref().and_then(|live| live.latest(seq));
            let hook = git.and_then(|(_, run)| run.hook.clone());
            let opens = match (job, git) {
                (None, _) | (Some(Running { target: Target::Review { .. } | Target::ReviewScope { .. }, .. }), _) => Opens::Reviews,
                (Some(job), Some((id, run))) if self.desk().is_some_and(|desk| run.visible(&desk.name)) => Opens::Git(id, job.git_label.clone()),
                _ => Opens::Activity,
            };
            Activity {
                state: ActivityState::Running { seq, started },
                label: label.clone(),
                hook: hook.is_some(),
                detail: hook.map(SharedString::from).or_else(|| job.and_then(|job| job.phases.get(job.phase?).cloned())),
                opens,
            }
        });
        let pending = self.menus.pending.iter().map(|job| {
            Activity::queued(match job {
                QueuedAction::Menu(_, label) => label,
                QueuedAction::Local { job, .. } => &job.label,
            })
        });
        running.chain(pending).chain(self.menus.queued_fetches.iter().map(|(_, label)| Activity::queued(label)))
    }

    fn footer_activity(&self, now: Instant) -> Option<(Activity, Duration, usize)> {
        let mut activities = self.activities();
        let first = activities.next()?;
        let ActivityState::Running { started, .. } = first.state else { return None };
        let elapsed = now.saturating_duration_since(started);
        (elapsed >= SHOW_AFTER).then(|| {
            // Count the remaining queue without constructing every offscreen row.
            let (min, max) = activities.size_hint();
            let remaining = if max == Some(min) { min } else { activities.count() };
            (first, elapsed, remaining)
        })
    }

    pub(super) fn git_footer_focus(&self, cx: &Context<Self>) -> Option<&FocusHandle> {
        let (activity, _, _) = self.footer_activity(cx.background_executor().now())?;
        match activity.opens {
            Opens::Git(..) => self.git_log_view.footer.as_ref(),
            _ => None,
        }
    }

    fn sync_activity_clock(&mut self, now: Instant, cx: &Context<Self>) {
        let starts = self.menus.running.values().map(|job| job.started).chain(self.reviews.activities().map(|review| review.started));
        // Only the oldest is visible with the drawer closed.
        let next =
            if self.git_tab_visible() { starts.map(|start| next_boundary(start, now)).min() } else { starts.min().map(|start| next_boundary(start, now)) };
        let next = next.into_iter().chain(self.refresh_queue.next_boundary(now)).min();
        if self.menus.activity_clock.as_ref().map(|(at, _)| *at) == next {
            return;
        }
        self.menus.activity_clock = next.map(|at| {
            let timer = cx.background_executor().timer(at.saturating_duration_since(now));
            let task = cx.spawn(async move |desk, cx| {
                timer.await;
                let _ = desk.update(cx, |_desk, cx| {
                    #[cfg(test)]
                    {
                        _desk.menus.activity_wakes += 1;
                    }
                    cx.notify();
                });
            });
            (at, task)
        });
    }

    pub(in crate::desk) fn render_action_status(&mut self, cx: &Context<Self>) -> Option<AnyElement> {
        #[cfg(test)]
        {
            self.menus.activity_renders += 1;
        }
        let now = cx.background_executor().now();
        self.sync_activity_clock(now, cx);
        let (Activity { label, detail, hook, opens, .. }, elapsed, remaining) = self.footer_activity(now)?;
        let is_git = matches!(opens, Opens::Git(..));
        let (id, aria) = match &opens {
            Opens::Git(_, git_label) => ("footer-open-git-log", git_label.clone()),
            Opens::Reviews => ("footer-open-reviews", "Show reviews".into()),
            Opens::Activity => ("footer-open-activity", label.clone()),
        };
        let muted = cx.theme().muted_foreground;
        let row = h_flex()
            .gap_1()
            .min_w_0()
            .text_size(UI_FONT)
            .child(Icon::new(IconName::Loader).size(px(12.)).text_color(muted))
            .child(div().min_w_0().truncate().child(label))
            .when_some(detail, |row, name| {
                row.child(div().flex_none().text_color(muted).child("—"))
                    .child(
                        div()
                            .id("footer-activity-detail")
                            .test_support()
                            .role(Role::Label)
                            .aria_label(name.clone())
                            .flex_none()
                            .max_w(px(208.))
                            .truncate()
                            .child(name),
                    )
                    .when(hook, |row| row.child(div().flex_none().child("hook")))
            })
            .when(elapsed >= ELAPSED_AFTER, |row| {
                let time = SharedString::from(format!("{}s", elapsed.as_secs()));
                #[cfg(test)]
                let time = {
                    use gpui_kit::base::TestTextExt as _;
                    time.clone().test_text(time)
                };
                row.child(div().id("footer-activity-time").test_support().flex_none().font_features(tabular_numbers()).text_color(muted).child(time))
            });
        let mut button = Button::new(id)
            .accessibility_id(id)
            .accessibility_label(aria.clone())
            .ghost()
            .compact()
            .small()
            .h(FOOTER_ICON_BUTTON_H)
            .flex_shrink(1.)
            .min_w_0()
            .tooltip(aria)
            .child(row)
            .on_click(cx.listener(move |desk, _, window, cx| match opens {
                Opens::Git(run, _) => {
                    if let Some(name) = desk.desk().map(|desk| desk.name.clone()) {
                        desk.menus.show_activity = true;
                        desk.menus.log_tab = LogTab::Git;
                        desk.git_log_view.open(&name, run, window, cx);
                        cx.notify();
                    }
                }
                Opens::Reviews => desk.show_reviews_log(cx),
                Opens::Activity => desk.show_activity(cx),
            }));
        if is_git {
            button = button.track_focus(self.git_log_view.footer.get_or_insert_with(|| cx.focus_handle()));
        }
        Some(
            h_flex()
                .min_w_0()
                .max_w(px(520.))
                .gap_1()
                .child(button)
                .when(remaining > 0, |row| {
                    let count = SharedString::from(format!("+{remaining}"));
                    row.child(
                        Button::new("footer-more-activity")
                            .accessibility_id("footer-more-activity")
                            .accessibility_label(count.clone())
                            .tooltip("Show all activity")
                            .ghost()
                            .compact()
                            .small()
                            .flex_none()
                            .h(FOOTER_ICON_BUTTON_H)
                            .child(div().text_size(UI_FONT).font_features(tabular_numbers()).text_color(muted).child(count))
                            .on_click(cx.listener(|desk, _, _, cx| desk.show_activity(cx))),
                    )
                })
                .into_any_element(),
        )
    }
}
