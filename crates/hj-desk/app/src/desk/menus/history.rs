use super::*;
use hj_desk_core::undo::Plan;

/// An old notification must not undo today's work or act on another desk.
pub(super) fn toast(message: SharedString, repo: String, action: &str, completed: &Plan, owner: WeakEntity<HjDesk>) -> Notification {
    let undo = action == "repo.redo";
    let (id, label, action) = if undo { ("history-toast-undo", "Undo", "repo.undo") } else { ("history-toast-redo", "Redo", "repo.redo") };
    let completed = completed.clone();
    Notification::new().with_type(NotificationType::Success).content(move |_, _, cx| {
        let (repo, completed, owner) = (repo.clone(), completed.clone(), owner.clone());
        let button = Button::new(id).accessibility_id(id).small().ghost().desk_label(label).on_click(cx.listener(move |_, _, window, cx| {
            let _ = owner.update(cx, |desk, cx| {
                if let Some(env) = desk.active_repository().filter(|env| env.id == repo) {
                    let offer = if undo { &env.undo.undo } else { &env.undo.redo };
                    if completed.inverse_matches(offer) {
                        return desk.invoke(Target::Repo { repo: repo.clone() }, action, window, cx);
                    }
                }
                desk.action_error(format!("Review the current history of {repo} before using {label}."), window, cx);
            });
        }));
        v_flex().items_start().child(toast_message(message.clone())).child(button).into_any_element()
    })
}
