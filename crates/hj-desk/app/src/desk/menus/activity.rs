//! Read running actions directly from the queue. The clock never owns an action.
use super::*;
use crate::desk::{FOOTER_ICON_BUTTON_H, tabular_numbers};
use hj_desk_core::run::CancelToken;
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
    stop: Option<CancelToken>,
    opens: Opens,
}

impl Opens {
    fn open(&self, desk: &mut HjDesk, window: &mut Window, cx: &mut Context<HjDesk>) {
        match self {
            Opens::Git(run, _) => {
                if let Some(name) = desk.desk().map(|desk| desk.name.clone()) {
                    desk.menus.show_activity = true;
                    desk.menus.log_tab = LogTab::Git;
                    desk.git_log_view.open(&name, *run, window, cx);
                    cx.notify();
                }
            }
            Opens::Reviews => {
                if let Some(focus) = &desk.menus.log_focus
                    && focus.contains_focused(window, cx)
                {
                    focus.focus(window, cx);
                }
                desk.show_reviews_log(cx);
            }
            Opens::Activity => desk.show_activity(cx),
        }
    }
}

fn stop_button(id: SharedString, stop: CancelToken, owner: WeakEntity<HjDesk>, cx: &gpui_kit::App) -> Button {
    let stopping = stop.is_cancelled();
    let label = if stopping { "Stopping…" } else { "Stop" };
    Button::new(id.clone())
        .accessibility_id(id)
        .accessibility_label(label)
        .ghost()
        .compact()
        .small()
        .flex_none()
        .h(FOOTER_ICON_BUTTON_H)
        .disabled(stopping)
        .child(div().text_size(UI_FONT).text_color(cx.theme().muted_foreground).child(label))
        .on_click(move |_, _, cx| {
            stop.cancel();
            let _ = owner.update(cx, |_, cx| cx.notify());
        })
}

fn loader(cx: &gpui_kit::App) -> Icon {
    Icon::new(IconName::Loader).size(px(12.)).text_color(cx.theme().muted_foreground)
}

fn elapsed_time(id: &'static str, elapsed: Duration, cx: &gpui_kit::App) -> impl IntoElement + use<> {
    let time = SharedString::from(format!("{}s", elapsed.as_secs()));
    #[cfg(test)]
    let time = {
        use gpui_kit::base::TestTextExt as _;
        time.clone().test_text(time)
    };
    div().id(id).test_support().flex_none().font_features(tabular_numbers()).text_color(cx.theme().muted_foreground).child(time)
}

impl ActivityLine {
    fn row(&self, ix: usize, cx: &gpui_kit::App) -> AnyElement {
        let theme = cx.theme();
        let failure = self.failure.clone();
        h_flex()
            .id(ix)
            .h_6()
            .px_3()
            .gap_2()
            .text_size(ROW_META_FONT)
            .text_color(theme.muted_foreground)
            .child(div().id("activity-time").test_support().flex_shrink_0().font_family(theme.mono_font_family.clone()).child(self.time.clone()))
            .child(div().child("·"))
            .child(div().flex_shrink_0().child(self.label.clone()))
            .child(div().child("·"))
            .child(
                div()
                    .id("activity-step")
                    .test_support()
                    .min_w_0()
                    .truncate()
                    .role(Role::Label)
                    .aria_label(self.step.clone())
                    .when(failure.is_some(), |line| line.text_color(theme.danger))
                    .child(self.step.clone()),
            )
            .when_some(failure, |row, (_, detail)| row.tooltip(move |window, cx| Tooltip::new(detail.clone()).build(window, cx)))
            .into_any_element()
    }
}

struct RowFocus {
    handle: FocusHandle,
    neighbors: std::cell::Cell<(usize, usize)>,
    _reveal: Subscription,
}

#[derive(IntoElement)]
struct ActivityRow {
    action: Activity,
    index: usize,
    queued_at: usize,
    active: usize,
    scroll: UniformListScrollHandle,
    owner: WeakEntity<HjDesk>,
}

impl gpui_kit::RenderOnce for ActivityRow {
    fn render(self, window: &mut Window, cx: &mut gpui_kit::App) -> impl IntoElement {
        let Self { action, index, queued_at, active, scroll, owner } = self;
        let (id, elapsed, detail) = match action.state {
            ActivityState::Running { seq, started } => {
                (format!("activity-running-{seq}"), Some(cx.background_executor().now().saturating_duration_since(started)), action.detail)
            }
            ActivityState::Queued => (format!("activity-queued-{}", index - queued_at), None, Some("Queued".into())),
        };
        let id = SharedString::from(id);
        let state = window.use_keyed_state(id.clone(), cx, |window, cx: &mut Context<RowFocus>| {
            let handle = cx.focus_handle();
            let reveal = cx.on_focus(&handle, window, move |row, _, cx| {
                // Keep both adjacent Tab stops mounted in the virtual list.
                let (first, last) = row.neighbors.get();
                scroll.scroll_to_item_with_offset(last, ScrollStrategy::Nearest, last - first);
                cx.notify();
            });
            RowFocus { handle, neighbors: Default::default(), _reveal: reveal }
        });
        // An earlier action may finish while this row still owns focus.
        let focus = state.read(cx);
        focus.neighbors.set((index.saturating_sub(1), (index + 1).min(active - 1)));
        let muted = cx.theme().muted_foreground;
        let content = h_flex()
            .w_full()
            .min_w_0()
            .text_size(ROW_META_FONT)
            .gap_2()
            .child(div().flex_none().w(px(12.)).when(elapsed.is_some(), |icon| icon.child(loader(cx))))
            .child(div().min_w_0().truncate().child(action.label.clone()))
            .when_some(detail.clone(), |row, detail| {
                row.child(
                    div()
                        .id("activity-detail")
                        .test_support()
                        .role(Role::Label)
                        .aria_label(detail.clone())
                        .text_color(muted)
                        .max_w(relative(0.5))
                        .truncate()
                        .child(detail),
                )
                .when(action.hook, |row| row.child(div().flex_none().text_color(muted).child("hook")))
            })
            .child(div().flex_1())
            .when_some(elapsed.filter(|age| *age >= ELAPSED_AFTER), |row, elapsed| row.child(elapsed_time("activity-elapsed", elapsed, cx)));
        let open_owner = owner.clone();
        let open = Button::new(id.clone())
            .accessibility_id(id)
            .accessibility_label(action.label)
            .track_focus(&focus.handle)
            .when_some(detail, |button, detail| button.tooltip(detail))
            .ghost()
            .compact()
            .small()
            .h_6()
            .flex_1()
            .min_w_0()
            .px_3()
            .child(content)
            .on_click(move |_, window, cx| {
                let _ = open_owner.update(cx, |desk, cx| action.opens.open(desk, window, cx));
            });
        h_flex().w_full().h_6().child(open).when_some(action.stop, |row, stop| {
            let ActivityState::Running { seq, .. } = action.state else { return row };
            row.pr_3().child(stop_button(format!("activity-stop-{seq}").into(), stop, owner, cx))
        })
    }
}

impl Activity {
    fn queued(label: &SharedString) -> Self {
        Self { label: label.clone(), state: ActivityState::Queued, detail: None, hook: false, stop: None, opens: Opens::Activity }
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
                stop: git.and_then(|(_, run)| run.stop.clone()),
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

    pub(super) fn activity_count(&self) -> usize {
        self.menus.running.len() + self.reviews.activities().count() + self.menus.pending.len() + self.menus.queued_fetches.len()
    }

    pub(super) fn render_activity_lines(&self, cx: &Context<Self>) -> AnyElement {
        let owner = cx.weak_entity();
        let active = self.activity_count();
        let queued_at = active - self.menus.pending.len() - self.menus.queued_fetches.len();
        let count = active + self.menus.activity.len();
        let list = uniform_list("menu-activity-rows", count, move |range, _, cx| {
            let Some(entity) = owner.upgrade() else {
                return Vec::new();
            };
            let desk = entity.read(cx);
            let mut rows = Vec::with_capacity(range.len());
            if range.start < active {
                let visible = desk.activities().enumerate().skip(range.start).take(range.end.min(active) - range.start);
                rows.extend(visible.map(|(index, action)| {
                    ActivityRow { action, index, queued_at, active, scroll: desk.menus.activity_scroll.clone(), owner: owner.clone() }.into_any_element()
                }));
            }
            for ix in range.start.max(active)..range.end {
                let Some(line) = desk.menus.activity.get(ix - active) else { break };
                rows.push(line.row(ix - active, cx));
            }
            rows
        })
        .size_full()
        .track_scroll(&self.menus.activity_scroll);
        div()
            .id("menu-activity-log")
            .test_support()
            .pt_2()
            .w_full()
            .flex_1()
            .min_h_0()
            .when(count == 0, |panel| {
                panel.child(div().px_3().py_2().text_size(ROW_META_FONT).text_color(cx.theme().muted_foreground).child("No activity yet"))
            })
            .when(count != 0, |panel| panel.child(list))
            .into_any_element()
    }

    fn footer_activity(&self, now: Instant) -> Option<(Activity, Duration, usize)> {
        let mut activities = self.activities();
        let first = activities.next()?;
        let ActivityState::Running { started, .. } = first.state else { return None };
        let elapsed = now.saturating_duration_since(started);
        (elapsed >= SHOW_AFTER).then(|| (first, elapsed, self.activity_count() - 1))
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
        let next = if self.menus.show_activity && matches!(self.menus.log_tab, LogTab::Activity | LogTab::Git) {
            starts.map(|start| next_boundary(start, now)).min()
        } else {
            starts.min().map(|start| next_boundary(start, now))
        };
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
        let (Activity { label, detail, hook, opens, stop, .. }, elapsed, remaining) = self.footer_activity(now)?;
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
            .child(loader(cx))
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
            .when(elapsed >= ELAPSED_AFTER, |row| row.child(elapsed_time("footer-activity-time", elapsed, cx)));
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
            .on_click(cx.listener(move |desk, _, window, cx| opens.open(desk, window, cx)));
        if is_git {
            button = button.track_focus(self.git_log_view.footer.get_or_insert_with(|| cx.focus_handle()));
        }
        Some(
            h_flex()
                .min_w_0()
                .max_w(px(520.))
                .gap_1()
                .child(button)
                .when_some(stop, |row, stop| row.child(stop_button("footer-stop-activity".into(), stop, cx.weak_entity(), cx)))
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
                            .on_click(cx.listener(|desk, _, _, cx| {
                                desk.menus.activity_scroll.scroll_to_item_strict(0, ScrollStrategy::Top);
                                desk.show_activity(cx);
                            })),
                    )
                })
                .into_any_element(),
        )
    }
}
