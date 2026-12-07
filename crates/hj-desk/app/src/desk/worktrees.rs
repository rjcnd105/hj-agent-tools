//! Desk-scoped Worktrees, independent of the Work branch list and Graph scope.

use super::{BASE_REM, HjDesk, ROW_FONT, ROW_META_FONT, SECTION_HEADER_H, UI_FONT, compact_tag, repo_mark, repo_mark_dot, tabular_numbers, work::stale_chip};
use crate::model::{self, Selection, SelectionKind, Snapshot, WorktreeList, WorktreeRow};
use gpui_kit::component::{
    ActiveTheme as _, IconName, Sizable as _, StyledExt as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    list::ListItem,
    menu::ContextMenuExt as _,
    scroll::Scrollbar,
    tag::Tag,
    tooltip::Tooltip,
    v_flex,
};
use gpui_kit::{
    AnyElement, App, Context, FocusHandle, InteractiveElement as _, IntoElement, KeyBinding, ListAlignment, ListState, ParentElement as _, Role, SharedString,
    StatefulInteractiveElement as _, Styled as _, TestSupportExt as _, WeakEntity, Window, div, list, prelude::FluentBuilder as _, px, relative,
};
use hj_desk_core::action::Target;
use std::{
    fmt::Write as _,
    path::Path,
    sync::{Arc, Weak},
};

#[cfg(test)]
#[path = "worktrees_tests.rs"]
mod tests;

const ROW: f32 = 24.;
pub(super) const DEFAULT_HEIGHT: f32 = 32. + 5. * ROW;

gpui_kit::actions!(desk_worktrees, [Previous, Next, First, Last, Select]);

pub(super) fn init(cx: &mut App) {
    let context = Some("DeskWorktrees");
    cx.bind_keys([
        KeyBinding::new("up", Previous, context),
        KeyBinding::new("down", Next, context),
        KeyBinding::new("home", First, context),
        KeyBinding::new("end", Last, context),
        KeyBinding::new("enter", Select, context),
    ]);
}

#[derive(Default)]
struct ListInputs {
    snapshot: Weak<Snapshot>,
    repos: Vec<String>,
    filter: String,
}

pub(super) struct WorktreesPane {
    inputs: ListInputs,
    list: WorktreeList,
    scroll: ListState,
    cursor: Option<usize>,
    #[cfg(test)]
    projection_builds: usize,
    #[cfg(test)]
    cursor_visits: std::cell::Cell<usize>,
    pub(super) focus: FocusHandle,
    pub(super) collapse_focus: FocusHandle,
    body_focus: FocusHandle,
}

impl WorktreesPane {
    pub(super) fn new(cx: &mut Context<HjDesk>) -> Self {
        Self {
            inputs: ListInputs::default(),
            list: WorktreeList::default(),
            scroll: ListState::new(0, ListAlignment::Top, px(96.)),
            cursor: None,
            #[cfg(test)]
            projection_builds: 0,
            #[cfg(test)]
            cursor_visits: std::cell::Cell::new(0),
            focus: cx.focus_handle().tab_stop(true),
            collapse_focus: cx.focus_handle(),
            body_focus: cx.focus_handle(),
        }
    }

    pub(super) fn switch_desks(&mut self) {
        self.inputs = ListInputs::default();
        self.list = WorktreeList::default();
        self.scroll.reset(0);
        self.cursor = None;
    }

    pub(super) fn return_focus_on_collapse(&self, window: &mut Window, cx: &mut App) {
        if self.body_focus.contains_focused(window, cx) {
            self.collapse_focus.focus(window, cx);
        }
    }

    pub(super) fn clear_selection(&mut self) {
        self.cursor = None;
    }

    pub(super) fn has_rows(&self) -> bool {
        !self.list.rows.is_empty()
    }
}

pub(super) fn row_id(repo: &str, path: &Path) -> SharedString {
    // The separator cannot occur in either encoded field. No hashing, lossy path
    // conversion or basename aliases, even for the same path in different repos.
    let mut id = String::from("worktrees-row-");
    for byte in repo.as_bytes() {
        let _ = write!(id, "{byte:02x}");
    }
    id.push('-');
    for byte in path.as_os_str().as_encoded_bytes() {
        let _ = write!(id, "{byte:02x}");
    }
    id.into()
}

fn selected_worktree(selection: Option<&Selection>) -> Option<(&str, &Path)> {
    let Selection::InRepo { repo, kind: SelectionKind::Worktree, name } = selection? else { return None };
    Some((repo, Path::new(name)))
}

impl HjDesk {
    pub(super) fn selected_worktree_target(&self) -> Option<Target> {
        let (repo, path) = selected_worktree(self.ui.selected.as_ref())?;
        let tree = self.snapshot.worktree(repo, path)?.clone();
        Some(Target::Worktree { repo: repo.to_owned(), tree })
    }

    pub(super) fn rebuild_worktrees(&mut self) {
        let repos = self.desk().map_or(&[][..], |desk| desk.repos.as_slice());
        let filter = &self.ui.filter;
        let prior = &self.worktrees.inputs;
        // Like the Work branch index, a weak reference invalidates the key
        // even when Arc::make_mut changes the sole live Snapshot.
        if std::ptr::eq(prior.snapshot.as_ptr(), Arc::as_ptr(&self.snapshot)) && prior.repos == repos && prior.filter == *filter {
            return;
        }
        let list = model::worktree_rows(&self.snapshot, repos, filter);
        let inputs = ListInputs { snapshot: Arc::downgrade(&self.snapshot), repos: repos.to_vec(), filter: filter.clone() };
        let pane = &mut self.worktrees;
        pane.inputs = inputs;
        #[cfg(test)]
        {
            pane.projection_builds += 1;
        }
        if pane.list.rows != list.rows {
            pane.cursor = None;
        }
        if pane.scroll.item_count() != list.rows.len() {
            pane.scroll.reset_with_uniform_height(list.rows.len(), px(ROW));
        }
        pane.list = list;
    }

    pub(super) fn render_worktrees(&self, collapsed: bool, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let pane = &self.worktrees;
        let error =
            if let Some(problem) = &self.config_problem { Some(problem.clone()) } else { (!pane.list.errors.is_empty()).then(|| pane.list.errors.join("\n")) };
        let loading = self.loading() && pane.list.total == 0;
        let count = if loading {
            "…".into()
        } else if error.is_some() && pane.list.total == 0 {
            "—".into()
        } else {
            pane.list.rows.len().to_string()
        };
        v_flex()
            .id("worktrees-pane")
            .accessibility_id("worktrees-pane")
            .test_support()
            .role(Role::Group)
            .aria_label("Worktrees pane")
            .size_full()
            .min_w_0()
            .min_h_0()
            .child(
                h_flex()
                    .id("worktrees-header")
                    .accessibility_id("worktrees-header")
                    .test_support()
                    .role(Role::Group)
                    .aria_label("Worktrees")
                    .h(SECTION_HEADER_H)
                    .flex_none()
                    .px_3()
                    .gap_2()
                    .when(!collapsed, |header| header.border_b_1().border_color(cx.theme().border))
                    .child(div().flex_1().min_w_0().truncate().font_semibold().text_size(UI_FONT).child("Worktrees"))
                    .when_some(error.as_deref(), |header, error| {
                        header
                            .child(div().id("worktrees-stale").test_support().role(Role::Label).aria_label(format!("Stale: {error}")).child(stale_chip(error)))
                    })
                    .child(
                        div()
                            .id("worktrees-count")
                            .accessibility_id("worktrees-count")
                            .test_support()
                            .role(Role::Label)
                            .aria_label(if loading { "Loading worktrees".into() } else { count.clone() })
                            .text_size(ROW_META_FONT)
                            .text_color(cx.theme().muted_foreground)
                            .font_features(tabular_numbers())
                            .child(count),
                    )
                    .child(
                        Button::new("worktrees-collapse")
                            .accessibility_id("worktrees-collapse")
                            .accessibility_label(if collapsed { "Expand Worktrees" } else { "Collapse Worktrees" })
                            .aria_expanded(!collapsed)
                            .track_focus(&pane.collapse_focus)
                            .icon(if collapsed { IconName::ChevronRight } else { IconName::ChevronDown })
                            .xsmall()
                            .ghost()
                            .on_click(cx.listener(|this, _, window, cx| this.toggle_worktrees(window, cx))),
                    ),
            )
            .when(!collapsed, |panel| panel.child(self.render_worktree_body(loading, error.is_some(), window, cx)))
            .into_any_element()
    }

    fn render_worktree_body(&self, loading: bool, has_error: bool, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let pane = &self.worktrees;
        let body = v_flex().id("worktrees-body").flex_1().min_h_0().overflow_hidden().track_focus(&pane.body_focus).text_size(ROW_FONT);
        if !pane.has_rows() {
            let message = if loading {
                "Loading worktrees…"
            } else if pane.list.total > 0 {
                return body
                    .overflow_y_scroll()
                    .child(self.filter_empty_state("worktrees-empty", "worktrees-clear-filter", "No worktrees match", cx))
                    .into_any_element();
            } else if has_error {
                "Couldn’t load worktrees."
            } else {
                "No worktrees in this Desk."
            };
            return body
                .px_3()
                .py_2()
                .text_color(cx.theme().muted_foreground)
                .child(div().id("worktrees-empty").test_support().role(Role::Label).aria_label(message).child(message))
                .into_any_element();
        }
        let owner = cx.weak_entity();
        // Resolve the keyboard cursor once for the virtual list, not per visible row.
        let cursor = pane.focus.is_focused(window).then(|| self.worktree_cursor());
        body.child(
            div()
                .id("worktrees-list")
                .accessibility_id("worktrees-list")
                .test_support()
                .role(Role::List)
                .aria_label("Worktrees")
                .key_context("DeskWorktrees")
                .track_focus(&pane.focus)
                .on_action(cx.listener(|this, _: &Previous, _, cx| this.move_worktree_cursor(false, false, cx)))
                .on_action(cx.listener(|this, _: &Next, _, cx| this.move_worktree_cursor(true, false, cx)))
                .on_action(cx.listener(|this, _: &First, _, cx| this.move_worktree_cursor(false, true, cx)))
                .on_action(cx.listener(|this, _: &Last, _, cx| this.move_worktree_cursor(true, true, cx)))
                .on_action(cx.listener(|this, _: &Select, window, cx| this.select_worktree(this.worktree_cursor(), window, cx)))
                .relative()
                .flex_1()
                .min_h_0()
                .child(
                    list(pane.scroll.clone(), move |ix, _, cx| {
                        let Some(entity) = owner.upgrade() else { return div().into_any_element() };
                        entity.read(cx).render_worktree_row(ix, &owner, cursor == Some(ix), cx)
                    })
                    .size_full(),
                )
                .child(Scrollbar::vertical(&pane.scroll)),
        )
        .into_any_element()
    }

    fn worktree_cursor(&self) -> usize {
        self.worktrees
            .cursor
            .or_else(|| {
                let (repo, path) = selected_worktree(self.ui.selected.as_ref())?;
                self.worktrees.list.rows.iter().position(|row| {
                    #[cfg(test)]
                    self.worktrees.cursor_visits.set(self.worktrees.cursor_visits.get() + 1);
                    row.repo == repo && row.tree.path == path
                })
            })
            .unwrap_or(0)
    }

    fn move_worktree_cursor(&mut self, forward: bool, edge: bool, cx: &mut Context<Self>) {
        let last = self.worktrees.list.rows.len().saturating_sub(1);
        let cursor = match (forward, edge) {
            (true, false) => (self.worktree_cursor() + 1).min(last),
            (false, false) => self.worktree_cursor().saturating_sub(1),
            (true, true) => last,
            (false, true) => 0,
        };
        self.worktrees.cursor = Some(cursor);
        self.worktrees.scroll.scroll_to_reveal_item(cursor);
        cx.notify();
    }

    fn select_worktree(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(row) = self.worktrees.list.rows.get(ix) else { return };
        let selection = Some(row.selection());
        self.worktrees.focus.focus(window, cx);
        self.worktrees.cursor = Some(ix);
        if selection != self.ui.selected {
            self.ui.selected = selection;
            self.work.clear_selection();
            self.rebuild_toolbar();
            self.reload_detail(window, cx);
        }
        cx.notify();
    }

    fn render_worktree_row(&self, ix: usize, owner: &WeakEntity<Self>, cursor: bool, cx: &App) -> AnyElement {
        let row = &self.worktrees.list.rows[ix];
        let WorktreeRow { repo, tree } = row;
        let theme = cx.theme();
        let id = row_id(repo, &tree.path);
        let folder = tree.path.file_name().unwrap_or(tree.path.as_os_str()).to_string_lossy().into_owned();
        let detached = tree.branch.is_none();
        let head = tree.branch.clone().unwrap_or_else(|| format!("Detached HEAD {}", tree.sha.get(..7).unwrap_or(&tree.sha)));
        let dirty = self.snapshot.draft(repo, &tree.path).is_some_and(|stat| stat.files > 0);
        let kind = if tree.is_main { "Main worktree" } else { "Linked worktree" };
        let mut label = format!(
            "{folder}, {kind}, Repository {repo}, {}, {}",
            tree.path.display(),
            if detached { format!("Detached HEAD {}", tree.sha) } else { format!("branch {head}") }
        );
        for status in
            [(tree.locked, "locked"), (tree.prunable, "prunable"), (dirty, "dirty")].into_iter().filter_map(|(present, label)| present.then_some(label))
        {
            label.push_str(", ");
            label.push_str(status);
        }
        let selected = selected_worktree(self.ui.selected.as_ref()).is_some_and(|(id, path)| repo == id && tree.path == path);
        let click_owner = owner.clone();
        let menu_owner = owner.clone();
        let repo_id = repo.clone();
        let path = tree.path.clone();
        let target = row.target();
        let badge = |tag, label: &'static str| compact_tag(tag).flex_none().child(label);
        ListItem::new(id.clone())
            .accessibility_id(id)
            .w_full()
            .h(gpui_kit::rems(ROW / BASE_REM))
            .px_3()
            .py_0()
            .text_size(ROW_FONT)
            .role(Role::ListItem)
            .aria_label(label.clone())
            .aria_selected(selected)
            .selected(selected)
            .relative()
            .when(cursor && !selected, |row| row.child(div().absolute().inset_0().rounded(theme.radius).border_1().border_color(theme.ring)))
            .tooltip(move |window, cx| Tooltip::new(label.clone()).build(window, cx))
            .child(
                h_flex()
                    .w_full()
                    .min_w_0()
                    .gap_1()
                    .child(
                        div()
                            .id("worktrees-folder")
                            .test_support()
                            .flex_grow_1()
                            .flex_shrink_0()
                            // A detached label carries both kind and SHA. Reserve
                            // more space for it when the folder name is short.
                            .when(detached, |folder| folder.flex_basis(px(72.)))
                            .when(!detached, |folder| folder.flex_basis(relative(0.42)))
                            .truncate()
                            .text_ellipsis_middle()
                            .child(folder),
                    )
                    .child(
                        div()
                            .id("worktrees-branch")
                            .test_support()
                            .min_w_0()
                            .max_w(px(150.))
                            .truncate()
                            .text_ellipsis_middle()
                            .font_family(theme.mono_font_family.clone())
                            .text_color(theme.muted_foreground)
                            .text_size(ROW_META_FONT)
                            .child(head),
                    )
                    .when_some(self.desk().and_then(|desk| repo_mark(desk, repo, cx)), |body, mark| {
                        body.child(
                            h_flex()
                                .id("worktrees-repository")
                                .test_support()
                                .flex_none()
                                .max_w(px(56.))
                                .gap_1()
                                .text_size(ROW_META_FONT)
                                .text_color(theme.muted_foreground)
                                .child(repo_mark_dot(mark))
                                .child(div().min_w_0().truncate().text_ellipsis_middle().child(repo.clone())),
                        )
                    })
                    .when(tree.is_main, |body| body.child(badge(Tag::secondary().outline(), "Main")))
                    .when(tree.locked, |body| body.child(badge(Tag::warning().outline(), "locked")))
                    .when(tree.prunable, |body| body.child(badge(Tag::warning().outline(), "prunable")))
                    .when(dirty, |body| body.child(div().id("worktrees-dirty").test_support().size(px(5.)).flex_none().rounded_full().bg(theme.warning))),
            )
            .on_click(move |_, window, cx| {
                let _ = click_owner.update(cx, |desk, cx| {
                    if desk.worktrees.list.rows.get(ix).is_some_and(|row| row.repo == repo_id && row.tree.path == path) {
                        desk.select_worktree(ix, window, cx);
                    }
                });
            })
            .context_menu(move |popup, window, cx| HjDesk::build_menu(popup, target.clone(), &menu_owner, window, cx))
            .into_any_element()
    }
}
