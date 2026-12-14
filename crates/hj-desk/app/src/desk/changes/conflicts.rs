//! DiffState previews edits. Only the explicit Save action writes to Git.
use super::*;
use crate::desk::{DeskButtonLabel as _, UI_FONT};
use gpui_kit::StatefulInteractiveElement as _;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Sizable as _,
    button::{Button, ButtonVariants as _},
    diff::{DiffConflictResolution, DiffEvent},
    h_flex,
};
use gpui_kit::{AnyElement, InteractiveElement as _, IntoElement, ParentElement as _, Role, Styled as _, TestSupportExt as _, div};
use hj_desk_core::{diff::Conflict, run::Runner};

pub(super) struct Preview {
    original: Conflict,
    choices: BTreeMap<usize, DiffConflictResolution>,
}

pub(super) fn preview(runner: &dyn Runner, rev: &Rev, path: &str) -> Document {
    let Rev::Worktree(dir) = rev else { return Document::note(path, "Open this conflict in Unstaged") };
    if let Ok(original) = Conflict::read(runner, dir, path) {
        // Never feed the shortened display version back into the working file.
        let text = original.source();
        if text.lines().count() <= 5000
            && text.lines().all(|line| line.chars().nth(CODE_LIMIT).is_none())
            && let Ok(file) = DiffFile::parse_conflicts(path.to_owned(), text)
            && !file.conflicts().is_empty()
        {
            return Document { file, note: None, hunks: vec![], conflict: Some(Box::new(Preview { original, choices: BTreeMap::new() })) };
        }
        return Document {
            file: DiffFile::unchanged(path.to_owned(), &display_text(text, false)),
            note: Some("Review the working file before marking it resolved".into()),
            hunks: vec![],
            conflict: None,
        };
    }
    Document::note(path, "Resolve in your editor or choose a side from the file menu")
}

impl Document {
    pub(super) fn carry_choices(mut self, previous: &mut Document) -> Self {
        if let Some((new, old)) = self.conflict.as_mut().zip(previous.conflict.as_mut())
            && new.original == old.original
        {
            new.choices = std::mem::take(&mut old.choices);
        }
        self
    }

    pub(super) fn restore_choices(&self, state: &mut DiffState, cx: &mut Context<DiffState>) {
        if let Some(conflict) = &self.conflict {
            for (&ix, &choice) in &conflict.choices {
                state.resolve_conflict(self.file.path(), ix, Some(choice), cx);
            }
        }
    }
}

impl HjDesk {
    pub(super) fn record_conflict_choice(&mut self, state: Entity<DiffState>, event: &DiffEvent, cx: &mut Context<Self>) {
        let DiffEvent::ConflictResolved(path, ix) = event else { return };
        let Some(current) = &mut self.changes.current else { return };
        let Some(index) = current.index(path) else { return };
        let Some(preview) = &mut current.slots[index].patch.conflict else { return };
        if let Some(choice) = state.read(cx).conflict_resolution(path, *ix) {
            preview.choices.insert(*ix, choice);
        } else {
            preview.choices.remove(ix);
        }
        self.changes.follow_viewport = false;
        current.selected = index;
        cx.notify();
    }

    pub(super) fn resolution_bar(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let current = self.changes.current.as_ref()?;
        let entry = current.list.files.get(current.selected)?;
        if entry.change != Change::Conflicted
            || self.changes.problem.is_some()
            || !matches!(self.visible_review_scope()?.source, Scope::Draft { .. } | Scope::Staging { .. })
        {
            return None;
        }
        let Rev::Worktree(dir) = &current.list.new else { return None };
        let doc = current.slots[current.selected].displayed();
        let path = entry.path.clone();
        let (status, id, label, ready) = if let Some(preview) = &doc.conflict {
            let all = doc.file.conflicts().len();
            let selected = preview.choices.len();
            (format!("{selected}/{all} chosen · {path}"), "file.resolve", "Save and stage", selected == all)
        } else {
            (format!("Resolve in editor · {path}"), "file.mark-resolved", "Mark resolved", true)
        };
        let rev = self.changes.revision;
        let dir = dir.clone();
        let help = self
            .snapshot
            .repo_at(&dir)
            .and_then(|id| self.snapshot.repo_env(id))
            .and_then(|repo| repo.operations.get(&dir))
            .map(|op| {
                let (current, incoming) = op.sides();
                format!("Current: {current} · Incoming: {incoming}")
            })
            .unwrap_or_else(|| "Review the selected file before staging".into());
        Some(
            h_flex()
                .w_full()
                .flex_none()
                .px_2()
                .py_1()
                .gap_2()
                .text_size(UI_FONT)
                .bg(cx.theme().muted)
                .child(div().id("resolution-status").test_support().role(Role::Label).aria_label(status.clone()).flex_1().min_w_0().truncate().child(status))
                .child(
                    Button::new("resolution-save")
                        .accessibility_id("resolution-save")
                        .xsmall()
                        .primary()
                        .desk_label(label)
                        .tooltip(help)
                        .disabled(!ready || self.changes.load.is_some())
                        .on_click(cx.listener(move |desk, _, window, cx| {
                            if rev != desk.changes.revision || desk.changes.load.is_some() {
                                return;
                            }
                            let target = if id == "file.resolve" {
                                let Some(current) = &desk.changes.current else { return };
                                let Some(index) = current.index(&path) else { return };
                                let Some(preview) = &current.slots[index].displayed().conflict else { return };
                                let Some(text) = desk.changes.diff.as_ref().and_then(|d| d.read(cx).resolved_text(&path)) else { return };
                                Target::Resolution(preview.original.resolve(text))
                            } else {
                                Target::File { dir: dir.clone(), path: path.clone(), staged: None, unstaged: Some(Change::Conflicted) }
                            };
                            if !desk.menus.is_running(&target, id) {
                                desk.invoke(target, id, window, cx)
                            }
                        })),
                )
                .into_any_element(),
        )
    }
}
