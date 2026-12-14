//! Keep a paused operation visible even when a rebase has detached HEAD.
use super::*;
use hj_desk_core::{
    diff::{Scope, StageSide},
    git::operation::Operation,
};

impl HjDesk {
    fn visible_operation(&self) -> Option<(&str, &Path, &Operation)> {
        let lookup = |dir: &Path| {
            let id = self.snapshot.repo_at(dir)?;
            let env = self.snapshot.repo_env(id)?;
            let (path, op) = env.operations.get_key_value(dir)?;
            Some((env.id.as_str(), path.as_path(), op))
        };
        if let Some(Scope::Draft { dir } | Scope::Staging { dir, .. }) = self.visible_review_scope().map(|scope| &scope.source)
            && let Some(active) = lookup(dir)
        {
            return Some(active);
        }
        if let Some(Target::Changes { dir }) = self.detail.commit_target()
            && let Some(active) = lookup(&dir)
        {
            return Some(active);
        }
        let repo = self.active_repository()?;
        lookup(repo.checkout_path()).or_else(|| {
            let (path, op) = repo.operations.first_key_value()?;
            Some((&repo.id, path.as_path(), op))
        })
    }

    pub(super) fn render_git_operation(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let (repo, dir, op) = self.visible_operation()?;
        let remaining = op.conflicts.len();
        let state = match remaining {
            0 => "Ready to continue".to_owned(),
            1 => "1 conflict".to_owned(),
            n => format!("{n} conflicts"),
        };
        let name = self.snapshot.worktree(repo, dir).and_then(|tree| tree.branch.as_deref()).unwrap_or("HEAD");
        let message = format!("{} · {state} · {repo} / {name}", op.title());
        let dir = dir.to_owned();
        let target = Target::Changes { dir: dir.clone() };
        let busy = |id| self.menus.is_running(&target, id);
        let running = busy("changes.abort") || busy("changes.continue");
        let review = if remaining == 0 { "Review staged" } else { "Resolve" };
        let (review_dir, repo, first) = (dir.clone(), repo.to_owned(), op.conflicts.first().cloned());
        let review_tip = dir.display().to_string();
        let context = (remaining > 0).then(|| {
            let (current, incoming) = op.sides();
            format!("Current = {current} · Incoming = {incoming}")
        });
        let announcement = context.as_ref().map_or_else(|| message.clone(), |sides| format!("{message} · {sides}"));
        let command = |key: &'static str, id: &'static str, label: &'static str| {
            let target = target.clone();
            let resume = id == "changes.continue";
            Button::new(key)
                .accessibility_id(key)
                .xsmall()
                .when(resume, |button| button.primary())
                .when(!resume, |button| button.ghost())
                .desk_label(label)
                .disabled(running || (resume && remaining > 0))
                .loading(busy(id))
                .on_click(cx.listener(move |desk, _, window, cx| desk.invoke(target.clone(), id, window, cx)))
        };
        Some(
            h_flex()
                .w_full()
                .flex_none()
                .h(SECTION_HEADER_H)
                .px_3()
                .gap_2()
                .text_size(UI_FONT)
                .bg(cx.theme().muted)
                .border_b_1()
                .border_color(cx.theme().border)
                .child(
                    div()
                        .id("git-operation")
                        .accessibility_id("git-operation")
                        .test_support()
                        .role(Role::Label)
                        .aria_label(announcement)
                        .min_w_0()
                        .truncate()
                        .font_semibold()
                        .child(message),
                )
                .child(div().flex_1().min_w_0().truncate().text_color(cx.theme().muted_foreground).children(context))
                .child(Button::new("operation-review").accessibility_id("operation-review").xsmall().outline().desk_label(review).tooltip(review_tip).on_click(
                    cx.listener(move |desk, _, window, cx| {
                        let side = if first.is_some() { StageSide::Unstaged } else { StageSide::Staged };
                        desk.open_staging(&repo, &review_dir, side, first.clone(), window, cx);
                    }),
                ))
                .child(command("operation-continue", "changes.continue", "Continue"))
                .child(command("operation-abort", "changes.abort", "Abort…"))
                .into_any_element(),
        )
    }
}
