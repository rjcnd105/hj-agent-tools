use super::*;
use crate::desk::{DeskButtonLabel as _, SECTION_HEADER_H, UI_FONT, tabular_numbers};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, Selectable as _, Sizable as _, StyledExt as _,
    button::{Button, ButtonVariants as _},
    diff::{Diff, DiffAnnotation},
    h_flex,
    list::ListItem,
    resizable::{h_resizable, resizable_panel, v_resizable},
    tooltip::Tooltip,
    v_flex,
};
use gpui_kit::{
    AnyElement, AssetSource as _, InteractiveElement as _, IntoElement, ParentElement as _, Role, StatefulInteractiveElement as _, Styled as _,
    TestSupportExt as _, assets::IconName, canvas, div, prelude::FluentBuilder as _, px, uniform_list,
};
use hj_desk_core::action::Target;

const CODE_SIZE: gpui_kit::Rems = gpui_kit::rems(10. / crate::desk::BASE_REM);
const NARROW: f32 = 600.;

gpui_kit::assets::icon_assets!(ChangesIcons, [PanelLeft, PanelLeftClose]);

fn files_icon(open: bool) -> Icon {
    let icon = if open { IconName::PanelLeftClose } else { IconName::PanelLeft };
    let svg = ChangesIcons.load(icon.path().as_ref()).expect("embedded Changes icon").expect("icon listed in ChangesIcons");
    Icon::new(icon).data(&svg).size(px(14.))
}

fn changes_note(owner: &gpui_kit::WeakEntity<HjDesk>, path: &str, cx: &App) -> AnyElement {
    let note = owner
        .upgrade()
        .and_then(|entity| {
            let current = entity.read(cx).changes.current.as_ref()?;
            current.slots.get(current.index(path)?)?.displayed().note.clone()
        })
        .unwrap_or_default();
    div()
        .id(format!("diff-note-{path}"))
        .test_support()
        .role(Role::Label)
        .aria_label(note.clone())
        .h_5()
        .px_3()
        .text_size(CODE_SIZE)
        .text_color(cx.theme().muted_foreground)
        .child(note)
        .into_any_element()
}

impl HjDesk {
    pub(in crate::desk) fn render_changes(&self, cx: &mut Context<Self>) -> AnyElement {
        let scope_bar = self.changes_scope_bar(cx);
        let content = self.changes_content(cx);
        let show_files = self.changes.current.as_ref().is_some_and(|current| !current.slots.is_empty()) && self.changes.problem.is_none();
        let narrow = self.changes.narrow;
        let owner = cx.weak_entity();
        let measure = canvas(
            move |bounds, window, cx| {
                let next = bounds.size.width < px(NARROW);
                if narrow != next {
                    let owner = owner.clone();
                    window.defer(cx, move |_, cx| {
                        let _ = owner.update(cx, |desk, cx| {
                            if desk.changes.narrow != next {
                                desk.changes.narrow = next;
                                desk.changes.file_overlay = false;
                                cx.notify();
                            }
                        });
                    });
                }
            },
            |_, (), _, _| {},
        )
        .absolute()
        .inset_0();
        let body = if show_files && !narrow {
            h_resizable("changes-split")
                .child(resizable_panel().size(px(240.)).size_range(px(200.)..px(360.)).child(self.render_change_files(false, cx)))
                .child(resizable_panel().child(content))
                .into_any_element()
        } else {
            div()
                .relative()
                .size_full()
                .child(content)
                .when(show_files && self.changes.file_overlay, |body| {
                    body.child(div().absolute().top_0().bottom_0().left_0().w(px(240.)).shadow_lg().occlude().child(self.render_change_files(true, cx)))
                })
                .into_any_element()
        };
        let body = if let Some(review) = self.render_review_panel(cx) {
            v_resizable("changes-review-split")
                .child(resizable_panel().child(body))
                .child(resizable_panel().size(px(240.)).size_range(px(120.)..px(480.)).child(review))
                .into_any_element()
        } else {
            body
        };
        v_flex()
            .id("changes-pane")
            .accessibility_id("changes-pane")
            .test_support()
            .role(Role::Group)
            .aria_label("Changes pane")
            .key_context("DeskChanges")
            .track_focus(&self.changes.focus)
            .relative()
            .size_full()
            .min_w_0()
            .min_h_0()
            .on_action(cx.listener(|desk, _: &Close, window, cx| {
                if std::mem::take(&mut desk.changes.file_overlay) {
                    desk.changes.focus.focus(window, cx);
                    cx.notify();
                } else {
                    desk.close_changes(window, cx);
                }
            }))
            .on_action(cx.listener(|desk, _: &NextFile, window, cx| desk.move_change_file(1, window, cx)))
            .on_action(cx.listener(|desk, _: &PreviousFile, window, cx| desk.move_change_file(-1, window, cx)))
            .on_action(cx.listener(|desk, _: &FirstFile, window, cx| desk.pick_change(0, window, cx)))
            .on_action(cx.listener(|desk, _: &LastFile, window, cx| {
                if let Some(current) = &desk.changes.current {
                    desk.pick_change(current.slots.len().saturating_sub(1), window, cx)
                }
            }))
            .on_action(cx.listener(|desk, _: &NextHunk, _, cx| {
                desk.changes.follow_viewport = true;
                if let Some(diff) = &desk.changes.diff {
                    diff.update(cx, DiffState::next_change);
                }
            }))
            .on_action(cx.listener(|desk, _: &PreviousHunk, _, cx| {
                desk.changes.follow_viewport = true;
                if let Some(diff) = &desk.changes.diff {
                    diff.update(cx, DiffState::previous_change);
                }
            }))
            .on_action(cx.listener(|desk, _: &ToggleViewer, window, cx| desk.toggle_current_viewer(None, window, cx)))
            .on_action(cx.listener(|desk, _: &OpenLine, window, cx| {
                if desk.changes.files_focus.contains_focused(window, cx) {
                    if let Some(current) = &desk.changes.current {
                        desk.pick_change(current.selected, window, cx)
                    }
                    desk.changes.focus.focus(window, cx);
                    return;
                }
                let line = desk
                    .changes
                    .diff
                    .as_ref()
                    .and_then(|diff| diff.read(cx).selected_lines())
                    .map(|range| DiffLinePosition::new(range.path().clone(), range.end_side(), range.end()));
                if line.is_some() {
                    desk.toggle_current_viewer(line, window, cx)
                }
            }))
            .on_action(cx.listener(|desk, _: &OpenEditor, window, cx| {
                if let Some(path) = desk.changes.current.as_ref().and_then(Current::selected_path).map(str::to_owned) {
                    desk.open_changes_editor(&path, window, cx);
                }
            }))
            .on_action(cx.listener(|desk, _: &Swap, window, cx| desk.swap_changes_compare(window, cx)))
            .child(measure)
            .child(scope_bar)
            .children(self.branch_update_notice(cx))
            .children(self.resolution_bar(cx))
            .child(div().flex_1().min_h_0().min_w_0().child(body))
            .into_any_element()
    }

    fn branch_update_notice(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (id, message) = match self.changes.branch_update {
            BranchUpdate::Current => return None,
            BranchUpdate::Moved { .. } => ("diff-branch-moved", "Branch changed"),
            BranchUpdate::Unavailable => ("diff-branch-unavailable", "Branch unavailable. Showing the original commits."),
        };
        Some(
            h_flex()
                .flex_none()
                .flex_wrap()
                .gap_2()
                .px_3()
                .py_1()
                .bg(cx.theme().muted)
                .text_size(UI_FONT)
                .child(div().id(id).accessibility_id(id).test_support().role(Role::Label).aria_label(message).child(message))
                .when(matches!(self.changes.branch_update, BranchUpdate::Moved { .. }), |row| {
                    row.child(
                        Button::new("diff-update-comparison").accessibility_id("diff-update-comparison").small().desk_label("Update comparison").on_click(
                            cx.listener(|desk, _, window, cx| {
                                let BranchUpdate::Moved { old, new } = &desk.changes.branch_update else { return };
                                desk.reopen_comparison(Scope::BranchTips { old: old.clone(), new: new.clone() }, window, cx);
                            }),
                        ),
                    )
                })
                .into_any_element(),
        )
    }

    fn changes_scope_bar(&self, cx: &mut Context<Self>) -> AnyElement {
        let scope = self.changes.scope.as_ref();
        let tips = scope.and_then(|scope| match &scope.source {
            Scope::BranchTips { old, new } => Some((scope, old, new)),
            _ => None,
        });
        let list = self.changes.current.as_ref().map(|current| &current.list);
        let theme = cx.theme();
        let (muted, border, success, danger, mono) = (theme.muted_foreground, theme.border, theme.success, theme.danger, theme.mono_font_family.clone());
        h_flex()
            .id("diff-bar")
            .accessibility_id("diff-bar")
            .test_support()
            .role(Role::Group)
            .aria_label("Changes controls")
            .min_h(SECTION_HEADER_H)
            .flex_none()
            .min_w_0()
            .overflow_hidden()
            .flex_wrap()
            .px_3()
            .py_1()
            .gap_1()
            .border_b_1()
            .border_color(border)
            .when_some(tips, |bar, (scope, old, new)| {
                let branch = |name: &str| div().min_w_0().truncate().text_ellipsis_middle().child(name.to_owned());
                let description = format!(
                    "{} · {} ({}) → {} ({}) · Committed changes only",
                    scope.repo,
                    old.name(),
                    scope::short(&old.sha),
                    new.name(),
                    scope::short(&new.sha)
                );
                bar.child(
                    h_flex()
                        .id("diff-scope-label")
                        .accessibility_id("diff-scope-label")
                        .test_support()
                        .role(Role::Label)
                        .aria_label(scope.label.clone())
                        .when(self.changes.narrow, |row| row.w_full())
                        .when(!self.changes.narrow, |row| row.max_w(gpui_kit::relative(0.52)))
                        .min_w_0()
                        .gap_1()
                        .font_family(mono.clone())
                        .text_size(UI_FONT)
                        .font_semibold()
                        .child(branch(old.name()))
                        .child(div().flex_none().text_color(muted).child("→"))
                        .child(branch(new.name()))
                        .tooltip(move |window, cx| Tooltip::new(description.clone()).build(window, cx)),
                )
            })
            .when(self.changes.narrow && list.is_some_and(|list| !list.files.is_empty()) && self.changes.problem.is_none(), |bar| {
                let label = if self.changes.file_overlay { "Hide changed files" } else { "Show changed files" };
                bar.child(
                    Button::new("diff-files-toggle")
                        .accessibility_id("diff-files-toggle")
                        .small()
                        .ghost()
                        .icon(files_icon(self.changes.file_overlay))
                        .when(tips.is_some(), |button| button.desk_label("Files"))
                        .selected(self.changes.file_overlay)
                        .toggled(self.changes.file_overlay)
                        .accessibility_label(label)
                        .tooltip(label)
                        .on_click(cx.listener(|desk, _, window, cx| {
                            desk.changes.file_overlay = !desk.changes.file_overlay;
                            if desk.changes.file_overlay {
                                desk.changes.files_focus.focus(window, cx)
                            } else {
                                desk.changes.focus.focus(window, cx)
                            }
                            cx.notify();
                        })),
                )
            })
            .when_some(scope.filter(|scope| scope.other.is_some()), |bar, scope| {
                let draft = matches!(scope.source, Scope::Draft { .. });
                bar.child(h_flex().gap_1().children([("diff-scope-draft", "Draft", draft), ("diff-scope-branch", "Branch", !draft)].map(
                    |(id, text, selected)| {
                        Button::new(id).accessibility_id(id).xsmall().ghost().desk_label(text).selected(selected).on_click(cx.listener(
                            move |desk, _, window, cx| {
                                if !selected && let Some(scope) = desk.changes.scope.as_ref().and_then(ViewScope::swapped) {
                                    desk.open_changes(scope, None, window, cx);
                                }
                            },
                        ))
                    },
                )))
            })
            .when_some(scope, |bar, scope| {
                let Scope::Staging { side, .. } = scope.source else { return bar };
                bar.child(self.staging_switch(side, cx))
            })
            .when_some(scope.filter(|s| tips.is_none() && !matches!(s.source, Scope::Staging { .. })), |bar, scope| {
                bar.child(
                    div()
                        .id("diff-scope-label")
                        .accessibility_id("diff-scope-label")
                        .test_support()
                        .role(Role::Label)
                        .aria_label(scope.label.clone())
                        .max_w(px(160.))
                        .min_w_0()
                        .truncate()
                        .text_size(UI_FONT)
                        .font_semibold()
                        .child(scope.label.clone()),
                )
            })
            .when_some(list, |bar, list| {
                let count = list.files.len() + list.more;
                let (added, deleted) = list.files.iter().fold((0_u64, 0_u64), |(a, d), file| (a + u64::from(file.added), d + u64::from(file.deleted)));
                let count = format!("{count} {}", if count == 1 { "file" } else { "files" });
                bar.child(
                    h_flex()
                        .id("diff-stat")
                        .test_support()
                        .role(Role::Label)
                        .aria_label(format!("{count} +{added} −{deleted}"))
                        .gap_1()
                        .flex_none()
                        .font_family(mono)
                        .font_features(tabular_numbers())
                        .text_size(CODE_SIZE)
                        .text_color(muted)
                        .child(count)
                        .child(div().text_color(success).child(format!("+{added}")))
                        .child(div().text_color(danger).child(format!("−{deleted}"))),
                )
            })
            .when(list.is_none() && self.changes.load.is_some(), |bar| bar.child(div().id("diff-stat").test_support().text_color(muted).child("Loading…")))
            .child(div().flex_1())
            .when_some(self.editor_comparison(None), |bar, (repo, diff)| {
                let busy = self.menus.is_running(&Target::Repo { repo: repo.clone() }, "commit.diff-editor");
                let label = format!("Open in {}", diff.editor.name);
                let tip = format!("{} → {} · Committed files only", scope::short(&diff.old), scope::short(&diff.new));
                bar.child(
                    Button::new("diff-open-comparison")
                        .accessibility_id("diff-open-comparison")
                        .small()
                        .outline()
                        .desk_label(label)
                        .tooltip(tip)
                        .loading(busy)
                        .on_click(cx.listener(move |desk, _, window, cx| desk.open_editor_diff(&repo, diff.clone(), window, cx))),
                )
            })
            .children(self.render_review_controls(cx))
            .when_some(scope.filter(|scope| matches!(scope.source, Scope::Compare { .. } | Scope::BranchTips { .. })), |bar, scope| {
                let problem = scope.swap_problem();
                bar.child(
                    Button::new("diff-swap")
                        .accessibility_id("diff-swap")
                        .small()
                        .ghost()
                        .desk_label("Swap sides")
                        .disabled(problem.is_some())
                        .tooltip(problem.unwrap_or("Swap sides (S)"))
                        .on_click(cx.listener(|desk, _, window, cx| desk.swap_changes_compare(window, cx))),
                )
            })
            .into_any_element()
    }

    fn staging_switch(&self, side: StageSide, cx: &Context<Self>) -> impl IntoElement {
        let sides =
            [("diff-unstaged", StageSide::Unstaged, "Index → working directory"), ("diff-staged", StageSide::Staged, "HEAD → index · what will be committed")];
        h_flex().gap_1().children(sides.map(|(id, to, hint)| {
            Button::new(id).accessibility_id(id).xsmall().ghost().desk_label(to.label()).selected(to == side).toggled(to == side).tooltip(hint).on_click(
                cx.listener(move |desk, _, window, cx| {
                    if let Some(ViewScope { repo, source: Scope::Staging { dir, .. }, .. }) = desk.changes.scope.clone() {
                        let path = desk.changes.current.as_ref().and_then(Current::selected_path).map(str::to_owned);
                        desk.open_staging(&repo, &dir, to, path, window, cx);
                    }
                }),
            )
        }))
    }

    fn changes_content(&self, cx: &mut Context<Self>) -> AnyElement {
        let mut message = None;
        let mut action = None;
        let mut detail = None;
        if let Some(problem) = &self.changes.problem {
            match problem {
                Problem::MissingWorktree => message = Some(("diff-error", "Could not read the changes. The folder may have been removed.".to_owned())),
                Problem::Unfetched => {
                    message = Some(("diff-unfetched", "This pull request's commits are not fetched yet.".into()));
                    action = self.changes.scope.as_ref().is_some_and(|s| s.fetch.is_some()).then_some(("diff-fetch", "Fetch"));
                }
                Problem::Read(error) => {
                    message = Some(("diff-error", "Could not read the changes.".into()));
                    detail = Some(error.clone());
                }
            }
            if matches!(problem, Problem::MissingWorktree | Problem::Read(_)) {
                action = Some(("diff-retry", "Retry"))
            }
        } else if self.changes.current.as_ref().is_some_and(|current| !current.slots.is_empty()) {
            return self.render_change_diff(cx);
        } else if self.changes.load.is_some() {
            message = Some(("diff-loading", "Loading changes…".into()));
        } else if let Some(scope) = &self.changes.scope {
            message = Some(("diff-empty", scope.empty_message()));
        }
        let (id, message) = message.unwrap_or_else(|| ("diff-empty", "Select a worktree, branch, commit or pull request to see its changes".into()));
        let (muted, mono) = (cx.theme().muted_foreground, cx.theme().mono_font_family.clone());
        v_flex()
            .size_full()
            .items_start()
            .gap_2()
            .p_3()
            .text_color(muted)
            .child(div().id(id).test_support().role(Role::Label).aria_label(message.clone()).text_size(UI_FONT).child(message))
            .when_some(detail.filter(|detail| !detail.is_empty()), |frame, detail| {
                frame.child(div().max_w_full().truncate().font_family(mono).text_size(CODE_SIZE).child(detail))
            })
            .when_some(action, |frame, (id, text)| {
                frame.child(Button::new(id).accessibility_id(id).small().outline().desk_label(text).loading(self.changes.fetch.is_some()).on_click(
                    cx.listener(move |desk, _, window, cx| {
                        if id == "diff-fetch" {
                            desk.fetch_changes(window, cx)
                        } else {
                            desk.reload_visible_changes(window, cx);
                            if matches!(desk.changes.scope.as_ref().map(|s| &s.source), Some(Scope::Commit { .. })) {
                                desk.load_changes(None, window, cx)
                            }
                        }
                    }),
                ))
            })
            .into_any_element()
    }

    fn render_change_files(&self, overlay: bool, cx: &mut Context<Self>) -> AnyElement {
        let Some(current) = &self.changes.current else { return div().into_any_element() };
        let list = current.list.clone();
        let selected = current.selected;
        let over_limit = usize::from(list.more != 0);
        let owner = cx.weak_entity();
        let theme = cx.theme();
        let (border, background) = (theme.border, theme.background);
        let rows = uniform_list("diff-files-list", list.files.len() + over_limit, move |range, _, cx| {
            range
                .map(|index| {
                    let Some(file) = list.files.get(index) else {
                        return div()
                            .id("diff-files-more")
                            .test_support()
                            .h_6()
                            .px_3()
                            .text_color(cx.theme().muted_foreground)
                            .child("Showing the first 1000 changed files")
                            .into_any_element();
                    };
                    let (code, tint) = match file.change {
                        Change::Added => ("A", cx.theme().success),
                        Change::Untracked => ("?", cx.theme().success),
                        Change::Deleted => ("D", cx.theme().danger),
                        Change::Conflicted => ("U", cx.theme().warning),
                        Change::Modified | Change::Renamed => ("M", cx.theme().muted_foreground),
                    };
                    let owner = owner.clone();
                    let path = file.path.clone();
                    let (directory, name) = path.rsplit_once('/').map_or((String::new(), path.clone()), |(dir, name)| (format!("{dir}/"), name.to_owned()));
                    let mono = cx.theme().mono_font_family.clone();
                    let muted = cx.theme().muted_foreground;
                    ListItem::new(format!("diff-file-{path}"))
                        .accessibility_id(format!("diff-file-{path}"))
                        .role(Role::ListItem)
                        .aria_selected(index == selected)
                        .selected(index == selected)
                        .accessibility_label(path.clone())
                        .w_full()
                        .h_6()
                        .px_3()
                        .py_0()
                        .child(
                            h_flex()
                                .w_full()
                                .min_w_0()
                                .gap_1()
                                .font_family(mono)
                                .font_features(tabular_numbers())
                                .text_size(CODE_SIZE)
                                .child(div().id(format!("diff-file-status-{path}")).test_support().flex_none().w_4().text_color(tint).child(code))
                                .child(
                                    h_flex()
                                        .flex_1()
                                        .min_w_0()
                                        .child(div().min_w_0().truncate().text_color(muted).child(directory))
                                        .child(div().min_w_0().truncate().child(name)),
                                )
                                .child(div().id(format!("diff-file-stat-{path}")).test_support().flex_none().text_color(muted).child(if file.binary {
                                    "bin".into()
                                } else {
                                    format!("+{} −{}", file.added, file.deleted)
                                })),
                        )
                        .on_click(move |_, window, cx| {
                            let _ = owner.update(cx, |desk, cx| {
                                desk.changes.files_focus.focus(window, cx);
                                desk.pick_change(index, window, cx);
                            });
                        })
                        .into_any_element()
                })
                .collect::<Vec<_>>()
        })
        .size_full();
        div()
            .id("diff-files")
            .accessibility_id("diff-files")
            .test_support()
            .key_context("DeskChangesFiles")
            .track_focus(&self.changes.files_focus)
            .size_full()
            .min_h_0()
            .min_w_0()
            .bg(background)
            .when(overlay, |drawer| drawer.border_r_1().border_color(border))
            .child(rows)
            .into_any_element()
    }

    fn render_change_diff(&self, cx: &Context<Self>) -> AnyElement {
        let (Some(diff), Some(current)) = (&self.changes.diff, &self.changes.current) else { return div().into_any_element() };
        let owner = cx.weak_entity();
        let line_owner = owner.clone();
        let note_owner = owner.clone();
        let notice_owner = owner.clone();
        let revision = self.changes.revision;
        let mut annotations = current
            .list
            .files
            .iter()
            .zip(&current.slots)
            .filter(|(_, slot)| slot.displayed().note.is_some() && slot.displayed().file.source_lines().next().is_some())
            .map(|(file, _)| DiffAnnotation::file(format!("diff-note-{}", file.path), file.path.clone()))
            .collect::<Vec<_>>();
        let mut actions = std::collections::HashMap::new();
        for hunk in current.slots.iter().flat_map(|slot| &slot.displayed().hunks) {
            let (side, line) = match hunk.anchor() {
                HunkAnchor::Added(n) => (DiffSide::Modified, n),
                HunkAnchor::Removed(n) => (DiffSide::Original, n),
            };
            let pos = DiffLinePosition::new(hunk.path().to_owned(), side, line);
            let id = format!("diff-{}-{}-{line}", hunk.action().0, hunk.path());
            annotations.push(DiffAnnotation::line(id.clone(), pos.clone()));
            actions.insert(pos, (id, hunk.clone()));
        }
        let comparison = self.editor_comparison(None).is_some();
        let editor =
            comparison || (self.session.as_ref().is_some_and(|session| !session.config.editors.is_empty()) && matches!(current.list.new, Rev::Worktree(_)));
        div()
            .id("diff-view")
            .accessibility_id("diff-view")
            .test_support()
            .size_full()
            .min_w_0()
            .min_h_0()
            .on_scroll(cx.listener(|desk, _, _, _| desk.changes.follow_viewport = true))
            .child(
                Diff::new(diff)
                    .size_full()
                    .bordered(false)
                    .syntax_highlight(false)
                    .annotations(annotations)
                    .render_annotation(move |annotation, _, cx| {
                        let Some((id, hunk)) = annotation.position().and_then(|pos| actions.get(pos)) else {
                            return changes_note(&note_owner, annotation.path(), cx);
                        };
                        let (action, label) = hunk.action();
                        let target = Target::Hunk(hunk.clone());
                        let owner = note_owner.clone();
                        let Some(desk) = owner.upgrade() else { return div().into_any_element() };
                        let desk = desk.read(cx);
                        let busy = desk.menus.is_running(&target, action);
                        h_flex()
                            .w_full()
                            .px_2()
                            .justify_end()
                            .child(
                                Button::new(id.clone())
                                    .accessibility_id(id.clone())
                                    .xsmall()
                                    .outline()
                                    .desk_label(label)
                                    .disabled(desk.changes.load.is_some() || desk.changes.revision != revision)
                                    .loading(busy)
                                    .on_click(move |_, window, cx| {
                                        cx.stop_propagation();
                                        let _ = owner.update(cx, |desk, cx| {
                                            if desk.changes.revision == revision && !desk.menus.is_running(&target, action) {
                                                desk.invoke(target.clone(), action, window, cx);
                                            }
                                        });
                                    }),
                            )
                            .into_any_element()
                    })
                    .render_notice(move |file, _, cx| changes_note(&notice_owner, file.path(), cx))
                    .render_header(move |file, window, cx| {
                        let path = file.path().clone();
                        let (index, is_file, request, follow, counts) = owner
                            .upgrade()
                            .and_then(|desk| {
                                let changes = &desk.read(cx).changes;
                                let current = changes.current.as_ref()?;
                                let ix = current.index(&path)?;
                                let slot = &current.slots[ix];
                                let entry = current.list.files.get(ix)?;
                                let counts = (!entry.binary).then_some((entry.added, entry.deleted));
                                Some((ix, slot.showing_file, !slot.requested && changes.load.is_none(), changes.follow_viewport, counts))
                            })
                            .unwrap_or_default();
                        if request || follow {
                            let owner = owner.clone();
                            window.defer(cx, move |window, cx| {
                                let _ = owner.update(cx, |desk, cx| {
                                    if desk.changes.revision != revision {
                                        return;
                                    }
                                    // The header renderer runs inside DiffState::update.
                                    // Read the scroll anchor only after that render releases it.
                                    if follow
                                        && desk.changes.follow_viewport
                                        && let Some(diff) = &desk.changes.diff
                                        && let Some(path) = diff.read(cx).top_file()
                                        && let Some(current) = &mut desk.changes.current
                                        && let Some(index) = current.index(path)
                                        && current.selected != index
                                    {
                                        current.selected = index;
                                        cx.notify();
                                    }
                                    if request {
                                        desk.request_patch(index, false, window, cx);
                                    }
                                });
                            });
                        }
                        let change_mode = owner.clone();
                        let toggle_owner = owner.clone();
                        let editor_owner = owner.clone();
                        let editor_path = path.clone();
                        h_flex()
                            .id(format!("diff-file-header-{path}"))
                            .test_support()
                            .w_full()
                            .min_w_0()
                            .gap_2()
                            .child(
                                div().flex_1().min_w_0().truncate().font_family(cx.theme().mono_font_family.clone()).text_size(CODE_SIZE).child(path.clone()),
                            )
                            .when_some(counts, |header, (added, deleted)| {
                                let theme = cx.theme();
                                header.child(
                                    h_flex()
                                        .gap_1()
                                        .flex_none()
                                        .text_size(CODE_SIZE)
                                        .font_family(theme.mono_font_family.clone())
                                        .font_features(tabular_numbers())
                                        .child(div().text_color(theme.success).child(format!("+{added}")))
                                        .child(div().text_color(theme.danger).child(format!("−{deleted}"))),
                                )
                            })
                            .child(
                                Button::new(format!("diff-mode-diff-{path}"))
                                    .accessibility_id(format!("diff-mode-diff-{path}"))
                                    .xsmall()
                                    .ghost()
                                    .desk_label("Diff")
                                    .selected(!is_file)
                                    .toggled(!is_file)
                                    .on_click(move |_, window, cx| {
                                        if is_file {
                                            let _ = change_mode.update(cx, |desk, cx| desk.toggle_viewer(index, None, window, cx));
                                        }
                                    }),
                            )
                            .child(
                                Button::new(format!("diff-mode-file-{path}"))
                                    .accessibility_id(format!("diff-mode-file-{path}"))
                                    .xsmall()
                                    .ghost()
                                    .desk_label("File")
                                    .selected(is_file)
                                    .toggled(is_file)
                                    .on_click(move |_, window, cx| {
                                        if !is_file {
                                            let _ = toggle_owner.update(cx, |desk, cx| desk.toggle_viewer(index, None, window, cx));
                                        }
                                    }),
                            )
                            .child(
                                Button::new(format!("diff-open-editor-{path}"))
                                    .accessibility_id(format!("diff-open-editor-{path}"))
                                    .xsmall()
                                    .ghost()
                                    .desk_label("↗")
                                    .tooltip(if comparison {
                                        "Compare this file in editor (O)"
                                    } else if editor {
                                        "Open in editor"
                                    } else {
                                        "This version is not in a worktree or no editor is configured"
                                    })
                                    .disabled(!editor)
                                    .on_click(move |_, window, cx| {
                                        let _ = editor_owner.update(cx, |desk, cx| desk.open_changes_editor(&editor_path, window, cx));
                                    }),
                            )
                    })
                    .on_line_click(move |position, _, _, cx| {
                        let _ = line_owner.update(cx, |desk, cx| desk.select_change_line(position, cx));
                    }),
            )
            .into_any_element()
    }

    fn select_change_line(&mut self, position: &DiffLinePosition, cx: &mut Context<Self>) {
        self.changes.follow_viewport = false;
        if let Some(current) = &mut self.changes.current
            && let Some(index) = current.index(position.path())
        {
            current.selected = index;
        }
        if let Some(diff) = &self.changes.diff {
            diff.update(cx, |diff, cx| {
                diff.set_selected_lines(Some(DiffLineRange::new(position.path().clone(), position.side(), position.line(), position.line())), cx)
            });
        }
        cx.notify();
    }

    fn editor_comparison(&self, file: Option<String>) -> Option<(String, diff::EditorDiff)> {
        if self.changes.load.is_some() || self.changes.problem.is_some() {
            return None;
        }
        let scope = self.visible_review_scope()?;
        let editor = self.session.as_ref()?.config.editors.first()?;
        let diff = self.changes.current.as_ref()?.list.editor_diff(&scope.root, editor, file)?;
        Some((scope.repo.clone(), diff))
    }

    fn open_changes_editor(&mut self, path: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((repo, diff)) = self.editor_comparison(Some(path.to_owned())) {
            return self.open_editor_diff(&repo, diff, window, cx);
        }
        let Some(current) = &self.changes.current else { return };
        let Some(index) = current.index(path) else { return };
        let Rev::Worktree(dir) = &current.list.new else { return };
        let Some(editor) = self.session.as_ref().and_then(|session| session.config.editors.first()) else { return };
        let target = Target::File { dir: dir.clone(), path: path.to_owned(), staged: None, unstaged: Some(current.list.files[index].change) };
        self.invoke(target, &format!("open.editor:{}", editor.name), window, cx);
    }

    fn swap_changes_compare(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(scope) = self.changes.scope.as_ref().filter(|scope| scope.swap_problem().is_none()) else { return };
        let mut source = scope.source.clone();
        match &mut source {
            Scope::BranchTips { old, new } => std::mem::swap(old, new),
            Scope::Compare { old, new } => std::mem::swap(old, new),
            _ => return,
        }
        self.reopen_comparison(source, window, cx);
    }

    fn reopen_comparison(&mut self, source: Scope, window: &mut Window, cx: &mut Context<Self>) {
        let Some(scope) = self.changes.scope.as_ref() else { return };
        let Some(mut next) = self.diff_scope(&scope.repo, source) else { return };
        next.order_ancestors = false;
        let path = self.changes.current.as_ref().and_then(Current::selected_path).or(self.changes.pending_path.as_deref());
        self.open_changes(next, path.map(str::to_owned), window, cx);
    }
}
