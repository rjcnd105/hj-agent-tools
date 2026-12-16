#[cfg(test)]
mod tests;

use super::{HjDesk, ROW_META_FONT, UI_FONT};
use crate::model::git_logs::{GitLogs, GitOutput, GitRun, GitStatus, RunId, RunList};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, IconName, Selectable as _, Sizable as _,
    button::{Button, ButtonVariants as _},
    h_flex, v_flex,
};
use gpui_kit::{
    AnyElement, ClipboardItem, Context, FocusHandle, InteractiveElement as _, IntoElement, ParentElement as _, Role, ScrollHandle,
    StatefulInteractiveElement as _, Styled as _, TestSupportExt as _, Window, canvas, div, prelude::FluentBuilder as _, px,
};
use hj_desk_providers::time;
use std::{
    collections::BTreeMap,
    time::{Duration, UNIX_EPOCH},
};

const BATCH: Duration = Duration::from_millis(40);

#[derive(Default)]
pub(super) struct LogView {
    desk: Option<String>,
    all: bool,
    selected: Option<RunId>,
    expanded: BTreeMap<RunId, bool>,
    handles: BTreeMap<RunId, FocusHandle>,
    scroll: ScrollHandle,
    pinned: bool,
    reveal: Option<RunId>,
    clipped_failure: Option<RunId>,
    pub(super) footer: Option<FocusHandle>,
}

impl LogView {
    fn in_desk(&mut self, desk: Option<&str>) {
        if self.desk.as_deref() != desk {
            *self = Self { desk: desk.map(str::to_owned), footer: self.footer.take(), ..Self::default() };
        }
    }

    fn retain_runs(&mut self, ids: &[RunId]) {
        let retained = |id: &RunId| ids.binary_search(id).is_ok();
        self.handles.retain(|id, _| retained(id));
        self.expanded.retain(|id, _| retained(id));
        self.selected = self.selected.filter(retained);
        self.reveal = self.reveal.filter(retained);
    }

    fn expanded(&mut self, run: &GitRun) -> bool {
        *self.expanded.entry(run.id).or_insert_with(|| run.action.is_some() && (run.status == GitStatus::Running || failed(&run.status)))
    }

    fn at_latest(&self) -> bool {
        self.scroll.max_offset().y + self.scroll.offset().y <= px(2.)
    }

    pub(super) fn open(&mut self, desk: &str, run: RunId, window: &mut Window, cx: &mut Context<HjDesk>) {
        self.in_desk(Some(desk));
        self.all = false;
        self.selected = Some(run);
        self.expanded.insert(run, true);
        self.reveal = Some(run);
        self.handles.entry(run).or_insert_with(|| cx.focus_handle()).focus(window, cx);
    }
}

impl HjDesk {
    pub(super) fn watch_git_logs(&mut self, logs: GitLogs, window: &Window, cx: &mut Context<Self>) {
        let events = logs.changes();
        let mut last = logs.live();
        self.git_log_watch = Some(cx.spawn_in(window, async move |desk, cx| {
            loop {
                #[cfg(not(test))]
                if events.recv().await.is_err() {
                    break;
                }
                // Like the Git file watcher, poll only in tests: GPUI's simulated
                // scheduler cannot accept a wake from a Git worker's OS thread.
                cx.background_executor().timer(BATCH).await;
                let drained = events.try_recv();
                if cfg!(test) && drained.is_err() {
                    continue;
                }
                if desk
                    .update_in(cx, |desk, _, cx| {
                        let current = logs.live();
                        if current != last || desk.git_tab_visible() {
                            cx.notify();
                        }
                        last = current;
                    })
                    .is_err()
                {
                    break;
                }
            }
        }));
    }

    pub(super) fn render_git_logs(&mut self, cx: &Context<Self>) -> AnyElement {
        let name = self.desk().map(|desk| desk.name.clone());
        self.git_log_view.in_desk(name.as_deref());
        let view = &mut self.git_log_view;
        let all = view.all;
        let scope = self.session.as_ref().zip(name.as_deref()).map(|(session, name)| (&session.backend.git.logs, name));
        let RunList { retained, visible: runs } = scope.map_or_else(RunList::default, |(logs, name)| logs.list(name, all));
        view.retain_runs(&retained);
        let selected = view.selected.filter(|id| runs.binary_search_by_key(id, |run| run.id).is_ok());
        let clear = runs.iter().any(|run| run.status != GitStatus::Running);
        let theme = cx.theme();
        let controls = h_flex()
            .id("git-logs-toolbar")
            .test_support()
            .w_full()
            .h_7()
            .flex_none()
            .justify_between()
            .px_3()
            .border_b_1()
            .border_color(theme.border)
            .child(
                h_flex()
                    .id("git-logs-filter")
                    .accessibility_id("git-logs-filter")
                    .test_support()
                    .role(Role::Group)
                    .aria_label("Git log filter")
                    .gap_1()
                    .children([(false, "Actions", "git-logs-actions"), (true, "All git", "git-logs-all")].map(|(filter, label, id)| {
                        Button::new(id)
                            .accessibility_id(id)
                            .small()
                            .compact()
                            .ghost()
                            .h(px(22.))
                            .label(label)
                            .selected(all == filter)
                            .toggled(all == filter)
                            .on_click(cx.listener(move |desk, _, _, cx| {
                                if desk.git_log_view.all != filter {
                                    desk.git_log_view.all = filter;
                                    desk.git_log_view.pinned = false;
                                    cx.notify();
                                }
                            }))
                    })),
            )
            .child(
                h_flex()
                    .gap_1()
                    .when(view.pinned, |right| {
                        right.child(
                            Button::new("git-logs-latest")
                                .accessibility_id("git-logs-latest")
                                .small()
                                .compact()
                                .ghost()
                                .h(px(22.))
                                .label("Jump to latest")
                                .on_click(cx.listener(|desk, _, _, cx| {
                                    desk.git_log_view.pinned = false;
                                    desk.git_log_view.reveal = None;
                                    cx.notify();
                                })),
                        )
                    })
                    .child(
                        Button::new("git-logs-copy")
                            .accessibility_id("git-logs-copy")
                            .small()
                            .compact()
                            .ghost()
                            .h(px(22.))
                            .label("Copy")
                            .disabled(selected.is_none())
                            .tooltip("Copy selected Git log")
                            .on_click(cx.listener(move |desk, _, _, cx| {
                                let Some((session, name)) = desk.session.as_ref().zip(desk.desk()) else { return };
                                if let Some(id) = desk.git_log_view.selected
                                    && let Some((run, output)) = session.backend.git.logs.entry(&name.name, desk.git_log_view.all, id)
                                {
                                    cx.write_to_clipboard(ClipboardItem::new_string(copy_text(&run, &output)));
                                }
                            })),
                    )
                    .child(
                        Button::new("git-logs-clear")
                            .accessibility_id("git-logs-clear")
                            .small()
                            .compact()
                            .ghost()
                            .h(px(22.))
                            .label("Clear")
                            .disabled(!clear)
                            .accessibility_label("Clear completed logs")
                            .tooltip("Clear completed logs")
                            .on_click(cx.listener(|desk, _, _, cx| {
                                if let Some((session, name)) = desk.session.as_ref().zip(desk.desk()) {
                                    session.backend.git.logs.clear_completed(&name.name, desk.git_log_view.all);
                                }
                                cx.notify();
                            })),
                    ),
            );

        let mut list = div()
            .id("git-logs-list")
            .accessibility_id("git-logs-list")
            .test_support()
            .role(Role::List)
            .aria_label("Git runs")
            .size_full()
            .min_h_0()
            .flex_1()
            .overflow_y_scroll()
            .track_scroll(&view.scroll);
        // GPUI's overflow listener updates the tracked offset before this bubble listener.
        list.interactivity().on_scroll(cx.listener(|desk, _, _, cx| {
            let pinned = !desk.git_log_view.at_latest();
            if pinned != desk.git_log_view.pinned {
                desk.git_log_view.pinned = pinned;
                cx.notify();
            }
        }));
        if let Some(target) = view.reveal.take() {
            if let Some(index) = runs.iter().position(|run| run.id == target) {
                view.scroll.scroll_to_top_of_item(index);
                view.pinned = index + 1 < runs.len();
            }
        } else if !view.pinned {
            view.scroll.scroll_to_bottom();
        }
        let tail = runs.last().filter(|run| !view.pinned && failed(&run.status) && view.expanded.get(&run.id).copied().unwrap_or(run.action.is_some()));
        let pinned_summary = tail.filter(|run| Some(run.id) == view.clipped_failure).map(|run| {
            h_flex()
                .id("git-logs-latest-failure")
                .test_support()
                .role(Role::Status)
                .aria_label(format!("{}: {} · {}", run.repo, run.command, status_text(run)))
                .absolute()
                .top_0()
                .left_0()
                .right_0()
                .h(px(24.))
                .bg(theme.background)
                .px_3()
                .child(run_heading(run, true, cx))
        });
        // Measure after the tracked viewport lays out: long commands can wrap in the detail
        // and the renderer's actual text metrics determine when the summary scrolls off.
        let tail = tail.map(|run| (runs.len() - 1, run.id));
        let measuring = (tail.is_some() || view.clipped_failure.is_some()).then(|| {
            let owner = cx.weak_entity();
            let scroll = view.scroll.clone();
            let previous = view.clipped_failure;
            canvas(
                move |_, window, cx| {
                    let clipped = tail
                        .filter(|(index, _)| scroll.bounds_for_item(*index).is_some_and(|item| item.top() + scroll.offset().y < scroll.bounds().top()))
                        .map(|(_, id)| id);
                    if clipped != previous {
                        window.defer(cx, move |_, cx| {
                            let _ = owner.update(cx, |desk, cx| {
                                desk.git_log_view.clipped_failure = clipped;
                                cx.notify();
                            });
                        });
                    }
                },
                |_, (), _, _| {},
            )
            .absolute()
            .inset_0()
        });

        if runs.is_empty() {
            list = list.child(
                v_flex()
                    .h_full()
                    .items_center()
                    .justify_center()
                    .gap_1()
                    .text_size(UI_FONT)
                    .child(if all { "No Git logs yet" } else { "No Git actions yet" })
                    .when(!all, |empty| {
                        empty.child(div().text_size(ROW_META_FONT).text_color(theme.muted_foreground).child("Choose All git to see background reads."))
                    }),
            );
        } else {
            for run in runs {
                let expanded = view.expanded(&run);
                let selected = view.selected == Some(run.id);
                let focus = view.handles.entry(run.id).or_insert_with(|| cx.focus_handle());
                let output = scope.filter(|_| expanded).and_then(|(logs, name)| logs.output(name, all, run.id));
                list = list.child(run_row(&run, selected, expanded, output, focus, cx));
            }
        }
        v_flex()
            .id("git-logs-panel")
            .accessibility_id("git-logs-panel")
            .test_support()
            .role(Role::Group)
            .aria_label("Git logs")
            .flex_1()
            .min_h_0()
            .w_full()
            .child(controls)
            .child(div().relative().flex_1().min_h_0().w_full().child(list).children(measuring).children(pinned_summary))
            .into_any_element()
    }
}

fn started_at(run: &GitRun) -> String {
    run.started.duration_since(UNIX_EPOCH).ok().and_then(|time| time.as_secs().try_into().ok()).map_or_else(|| "—".into(), time::local_clock)
}

fn run_heading(run: &GitRun, expanded: bool, cx: &Context<HjDesk>) -> impl IntoElement + use<> {
    let theme = cx.theme();
    h_flex()
        .w_full()
        .min_w_0()
        .gap_2()
        .items_center()
        .text_size(ROW_META_FONT)
        .child(Icon::new(if expanded { IconName::ChevronDown } else { IconName::ChevronRight }).size(px(12.)).text_color(theme.muted_foreground))
        .child(div().flex_none().text_color(theme.muted_foreground).child(started_at(run)))
        .child(div().flex_none().max_w(px(120.)).truncate().child(run.repo.clone()))
        .when(run.cwd != ".", |row| {
            row.child(div().min_w_0().max_w(px(128.)).flex_shrink(1.).truncate().text_color(theme.muted_foreground).child(run.cwd.clone()))
        })
        .child(div().flex_1().min_w(px(80.)).truncate().font_family(theme.mono_font_family.clone()).child(run.command.clone()))
        .child(
            h_flex()
                .flex_none()
                .gap_1()
                .items_center()
                .text_color(if failed(&run.status) { theme.danger } else { theme.muted_foreground })
                .font_features(super::tabular_numbers())
                .when(run.status == GitStatus::Running, |row| row.child(Icon::new(IconName::Loader).size(px(12.))))
                .child(visible_status(run)),
        )
}

fn run_row(run: &GitRun, selected: bool, expanded: bool, output: Option<GitOutput>, focus: &FocusHandle, cx: &Context<HjDesk>) -> AnyElement {
    let theme = cx.theme();
    let RunId(id) = run.id;
    let aria = format!("{}, {}, {}, {}, {}", started_at(run), run.repo, run.cwd, run.command, status_text(run));
    let row_id = format!("git-log-run-{id}");
    let row = Button::new(row_id.clone())
        .accessibility_id(row_id)
        .accessibility_label(aria)
        .small()
        .ghost()
        .track_focus(focus)
        .aria_expanded(expanded)
        .toggled(selected)
        .selected(selected)
        .w_full()
        .h(px(24.))
        .rounded_none()
        .px_3()
        .child(run_heading(run, expanded, cx))
        .on_click(cx.listener(move |desk, _, _, cx| {
            desk.git_log_view.selected = Some(RunId(id));
            desk.git_log_view.expanded.insert(RunId(id), !expanded);
            cx.notify();
        }));
    v_flex()
        .w_full()
        .child(row)
        .when_some(output, |group, output| {
            let output = details(run, &output);
            let output_id = format!("git-log-output-{id}");
            group.child(
                div()
                    .id(output_id.clone())
                    .accessibility_id(output_id)
                    .test_support()
                    .role(Role::Label)
                    .aria_label(output.clone())
                    .w_full()
                    .min_w_0()
                    .px_3()
                    .pl(px(34.))
                    .py_1()
                    .text_size(ROW_META_FONT)
                    .text_color(theme.muted_foreground)
                    .font_family(theme.mono_font_family.clone())
                    .child(output),
            )
        })
        .into_any_element()
}

fn failed(status: &GitStatus) -> bool {
    matches!(status, GitStatus::Failed(_)) || matches!(status, GitStatus::Exit(code) if *code != 0)
}

// Keep changing seconds out of the row's accessible name and copied output.
fn visible_status(run: &GitRun) -> String {
    if run.status == GitStatus::Running && run.action.is_some() && run.elapsed >= super::menus::ELAPSED_AFTER {
        format!("Running · {}s", run.elapsed.as_secs())
    } else {
        status_text(run)
    }
}

fn status_text(run: &GitRun) -> String {
    let code = match run.status {
        GitStatus::Running => return "Running".into(),
        GitStatus::Cancelled => "Cancelled".into(),
        GitStatus::Exit(code) => format!("Exit {code}"),
        GitStatus::Failed(_) => "Failed".into(),
    };
    format!("{code} · {:.1}s", run.elapsed.as_secs_f64())
}

fn details(run: &GitRun, output: &GitOutput) -> String {
    let mut text = format!("{} · {}\n{}", run.repo, run.cwd, run.command);
    if let GitStatus::Failed(error) = &run.status {
        text.push('\n');
        text.push_str(error);
    }
    for line in &output.lines {
        text.push('\n');
        if line.stderr {
            text.push_str("stderr: ");
        }
        text.push_str(&line.text);
    }
    if output.truncated {
        text.push_str("\n[Output truncated]");
    }
    text
}

fn copy_text(run: &GitRun, output: &GitOutput) -> String {
    format!("{} · {}\n{}\n{}", run.repo, run.cwd, status_text(run), details(run, output).split_once('\n').map_or("", |(_, output)| output))
}
