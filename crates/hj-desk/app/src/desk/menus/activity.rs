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

impl Running {
    pub(super) fn new(target: Target, action: String, label: SharedString, lane: Lane, task: Task<()>, started: Instant) -> Self {
        let verb = label.trim_end_matches('…');
        let (footer_label, git_label) = match &lane {
            Lane::Repo(repo) if !verb.ends_with(&format!(" · {repo}")) => {
                (format!("{verb} · {repo}").into(), format!("Show Git logs for {verb} in {repo}").into())
            }
            _ => (label.clone(), format!("Show Git logs for {verb}").into()),
        };
        Self { started, phases: Arc::default(), phase: None, footer_label, git_label, target, action, label, lane, push_message: None, _task: task }
    }

    fn next_boundary(&self, now: Instant) -> Instant {
        let age = now.saturating_duration_since(self.started);
        self.started
            + if age < SHOW_AFTER {
                SHOW_AFTER
            } else if age < ELAPSED_AFTER {
                ELAPSED_AFTER
            } else {
                Duration::from_secs(age.as_secs() + 1)
            }
    }
}

#[derive(Clone, Copy)]
enum Opens {
    Git(RunId),
    Reviews,
    Activity,
}

struct Activity<'a> {
    job: &'a Running,
    detail: Option<SharedString>,
    hook: bool,
    opens: Opens,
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

    // Sequence numbers are assigned as actions start, not when they queue.
    fn activities(&self) -> impl ExactSizeIterator<Item = Activity<'_>> {
        let live = self.session.as_ref().filter(|_| !self.menus.running.is_empty()).map(|s| s.backend.git.logs.live());
        self.menus.running.iter().map(move |(&seq, job)| {
            let git = live.as_ref().and_then(|index| index.latest(seq));
            let hook = git.and_then(|(_, run)| run.hook.clone());
            let opens = match git {
                Some((id, run)) if self.desk().is_some_and(|desk| run.visible(&desk.name)) => Opens::Git(id),
                None if matches!(job.target, Target::Review { .. } | Target::ReviewScope { .. }) => Opens::Reviews,
                _ => Opens::Activity,
            };
            Activity { job, hook: hook.is_some(), detail: hook.map(SharedString::from).or_else(|| job.phase.and_then(|ix| job.phases.get(ix).cloned())), opens }
        })
    }

    // Focus restoration must target the same button as rendering, including
    // the gap while the next action is still below the display threshold.
    fn footer_activity(&self, now: Instant) -> Option<(Activity<'_>, usize)> {
        let mut activities = self.activities();
        let first = activities.next()?;
        let remaining = activities.len() + self.menus.pending.len() + self.menus.queued_fetches.len();
        (now.saturating_duration_since(first.job.started) >= SHOW_AFTER).then_some((first, remaining))
    }

    pub(super) fn git_footer_focus(&self, cx: &Context<Self>) -> Option<&FocusHandle> {
        let (activity, _) = self.footer_activity(cx.background_executor().now())?;
        match activity.opens {
            Opens::Git(_) => self.git_log_view.footer.as_ref(),
            _ => None,
        }
    }

    fn sync_activity_clock(&mut self, now: Instant, cx: &Context<Self>) {
        let mut running = self.menus.running.values();
        // Only the oldest is visible with the drawer closed.
        let next = if self.git_tab_visible() { running.map(|job| job.next_boundary(now)).min() } else { running.next().map(|job| job.next_boundary(now)) };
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
        let (Activity { job, detail, hook, opens }, remaining) = self.footer_activity(now)?;
        let elapsed = now.saturating_duration_since(job.started);
        let (id, aria) = match opens {
            Opens::Git(_) => ("footer-open-git-log", job.git_label.clone()),
            Opens::Reviews => ("footer-open-reviews", "Show reviews".into()),
            Opens::Activity => ("footer-open-activity", job.footer_label.clone()),
        };
        let muted = cx.theme().muted_foreground;
        let row = h_flex()
            .gap_1()
            .min_w_0()
            .text_size(UI_FONT)
            .child(Icon::new(IconName::Loader).size(px(12.)).text_color(muted))
            .child(div().min_w_0().truncate().child(job.footer_label.clone()))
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
                Opens::Git(run) => {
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
        if matches!(opens, Opens::Git(_)) {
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
