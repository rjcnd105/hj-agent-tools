//! The Summary header's scoped settings editor. Saving never reconnects providers.

use super::HjDesk;
use crate::desk::{DeskButtonLabel as _, ROW_META_FONT, settings::persist_settings};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Sizable as _, StyledExt as _, WindowExt as _,
    button::{Button, ButtonVariants as _},
    checkbox::Checkbox,
    dialog::DialogFooter,
    h_flex,
    input::{Input, InputState},
    v_flex,
};
use gpui_kit::{
    AppContext as _, Context, Entity, InteractiveElement as _, IntoElement, ParentElement as _, Render, Role, StatefulInteractiveElement as _, Styled as _,
    Task, TestSupportExt as _, WeakEntity, Window, div, prelude::FluentBuilder as _, px,
};
use hj_desk_core::config::{Config, SummaryRules};
use std::{path::PathBuf, sync::Arc};

const TITLE: &str = "Summary collection rules";

struct RulesForm {
    desk: WeakEntity<HjDesk>,
    base: Arc<Config>,
    path: PathBuf,
    draft: SummaryRules,
    jql: Entity<InputState>,
    saving: Option<Task<()>>,
    problem: Option<String>,
}

impl HjDesk {
    pub(super) fn open_summary_rules(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((session, path)) = self.session.as_ref().zip(self.config_path.clone()) else { return };
        let base = session.config.clone();
        let draft = base.summary.clone();
        let jql = cx.new(|cx| InputState::new(window, cx).placeholder("project = ABC").default_value(draft.extra_jql().unwrap_or_default()));
        let desk = cx.weak_entity();
        let form = cx.new(|_| RulesForm { desk, base, path, draft, jql, saving: None, problem: None });
        window.open_dialog(cx, move |dialog, _, cx| {
            let saving = form.read(cx).saving.is_some();
            let submit = form.clone();
            let confirm = form.clone();
            let cancel = form.clone();
            dialog
                .title(TITLE)
                .w(px(360.))
                .close_button(!saving)
                .overlay_closable(!saving)
                .child(form.clone())
                .footer(
                    DialogFooter::new()
                        .child(
                            Button::new("summary-rules-cancel")
                                .accessibility_id("summary-rules-cancel")
                                .desk_label("Cancel")
                                .outline()
                                .disabled(saving)
                                .on_click(|_, window, cx| window.close_dialog(cx)),
                        )
                        .child(
                            Button::new("summary-rules-save")
                                .accessibility_id("summary-rules-save")
                                .desk_label("Save")
                                .primary()
                                .loading(saving)
                                .disabled(saving)
                                .on_click(move |_, window, cx| submit.update(cx, |form, cx| form.save(window, cx))),
                        ),
                )
                .on_cancel(move |_, _, cx| cancel.read(cx).saving.is_none())
                .on_ok(move |_, window, cx| {
                    confirm.update(cx, |form, cx| form.save(window, cx));
                    false
                })
        });
    }
}

impl RulesForm {
    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.saving.is_some() {
            return;
        }
        let mut draft = self.draft.clone();
        draft.days = draft.days();
        let jql = self.jql.read(cx).value();
        draft.extra_jql = (!jql.trim().is_empty()).then(|| jql.trim().to_owned());
        let (base, path, desk) = (self.base.clone(), self.path.clone(), self.desk.clone());
        self.problem = None;
        self.saving = Some(cx.spawn_in(window, async move |form, cx| {
            let result = cx
                .background_spawn(async move {
                    let latest = Config::load(&path)?;
                    anyhow::ensure!(latest.summary == base.summary, "Summary rules changed on disk. Reopen and try again.");
                    let mut next = latest.clone();
                    next.summary = draft;
                    anyhow::ensure!(next == latest || persist_settings(&path, &latest, &latest, &next)?, "Settings changed on disk. Reopen and try again.");
                    Ok::<_, anyhow::Error>(Arc::new(next))
                })
                .await;
            let _ = form.update_in(cx, |form, window, cx| {
                form.saving = None;
                match result {
                    Ok(config) => {
                        let unchanged = config.summary == form.base.summary;
                        let _ = desk.update(cx, |desk, cx| {
                            desk.config_changed(Ok(config), window, cx);
                            if unchanged {
                                desk.summary_refresh_now(window, cx);
                            }
                        });
                        window.close_dialog(cx);
                    }
                    Err(error) => form.problem = Some(error.to_string()),
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn checkbox(&self, id: &'static str, label: &'static str, checked: bool, change: fn(&mut SummaryRules) -> &mut bool, cx: &Context<Self>) -> Checkbox {
        Checkbox::new(id).accessibility_id(id).small().label(label).checked(checked).disabled(self.saving.is_some()).on_click(cx.listener(
            move |form, value: &bool, _, cx| {
                *change(&mut form.draft) = *value;
                cx.notify();
            },
        ))
    }
}

fn heading(label: &'static str, cx: &gpui_kit::App) -> impl IntoElement {
    div().text_size(ROW_META_FONT).font_semibold().text_color(cx.theme().muted_foreground).child(label)
}

impl Render for RulesForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let draft = &self.draft;
        let saving = self.saving.is_some();
        let presets = [3, 7, 14, 30];
        v_flex()
            .id("summary-rules-dialog")
            .accessibility_id("summary-rules-dialog")
            .test_support()
            .role(Role::Group)
            .aria_label(TITLE)
            .gap_3()
            .text_size(px(12.))
            .child(
                v_flex()
                    .gap_1()
                    .child(heading("Sources", cx))
                    .child(self.checkbox(
                        "summary-rule-assigned",
                        "Desk view tickets",
                        draft.include_assigned_tickets,
                        |rules| &mut rules.include_assigned_tickets,
                        cx,
                    ))
                    .child(self.checkbox(
                        "summary-rule-watched",
                        "Watched tickets",
                        draft.include_watched_tickets,
                        |rules| &mut rules.include_watched_tickets,
                        cx,
                    ))
                    .child(self.checkbox("summary-rule-prs", "Pull requests", draft.include_prs, |rules| &mut rules.include_prs, cx))
                    .child(h_flex().gap_2().children([
                        self.checkbox(
                            "summary-rule-slack-mentions",
                            "Slack mentions",
                            draft.include_slack_mentions,
                            |rules| &mut rules.include_slack_mentions,
                            cx,
                        ),
                        self.checkbox("summary-rule-slack-dms", "Slack DMs", draft.include_slack_dms, |rules| &mut rules.include_slack_dms, cx),
                    ]))
                    .child(heading("Extra Jira JQL", cx))
                    .child(
                        Input::new(&self.jql)
                            .id("summary-rule-extra-jql")
                            .small()
                            .accessibility_id("summary-rule-extra-jql")
                            .aria_label("Extra Jira JQL")
                            .disabled(saving),
                    )
                    .child(div().text_size(ROW_META_FONT).text_color(cx.theme().muted_foreground).child("Optional filter. Leave out ORDER BY.")),
            )
            .child(
                v_flex().gap_1().child(heading("Events", cx)).child(
                    h_flex()
                        .gap_2()
                        .child(
                            v_flex()
                                .flex_1()
                                .gap_1()
                                .child(self.checkbox(
                                    "summary-rule-ticket-comments",
                                    "Ticket comments",
                                    draft.ticket_comments,
                                    |rules| &mut rules.ticket_comments,
                                    cx,
                                ))
                                .child(self.checkbox(
                                    "summary-rule-ticket-status",
                                    "Ticket status changes",
                                    draft.ticket_status_changes,
                                    |rules| &mut rules.ticket_status_changes,
                                    cx,
                                ))
                                .child(self.checkbox("summary-rule-pr-comments", "PR comments", draft.pr_comments, |rules| &mut rules.pr_comments, cx)),
                        )
                        .child(
                            v_flex()
                                .flex_1()
                                .gap_1()
                                .child(self.checkbox("summary-rule-pr-reviews", "PR reviews", draft.pr_reviews, |rules| &mut rules.pr_reviews, cx))
                                .child(self.checkbox(
                                    "summary-rule-pr-state",
                                    "PR state changes",
                                    draft.pr_state_changes,
                                    |rules| &mut rules.pr_state_changes,
                                    cx,
                                ))
                                .child(self.checkbox(
                                    "summary-rule-pr-builds",
                                    "PR build failures",
                                    draft.pr_build_failures,
                                    |rules| &mut rules.pr_build_failures,
                                    cx,
                                )),
                        ),
                ),
            )
            .child(
                v_flex().gap_1().child(heading("Lookback window", cx)).child(
                    h_flex()
                        .gap_1()
                        .children(presets.map(|days| {
                            let selected = draft.days() == days;
                            let id = format!("summary-rule-days-{days}");
                            Button::new(id.clone())
                                .accessibility_id(id)
                                .accessibility_label(format!("{days} days"))
                                .desk_label(format!("{days}d"))
                                .small()
                                .outline()
                                .when(selected, |button| button.primary())
                                .toggled(selected)
                                .disabled(saving)
                                .on_click(cx.listener(move |form, _, _, cx| {
                                    form.draft.days = days;
                                    cx.notify();
                                }))
                        }))
                        .when(!presets.contains(&draft.days()), |row| {
                            row.child(div().text_size(ROW_META_FONT).text_color(cx.theme().muted_foreground).child(format!("Current: {}d", draft.days())))
                        }),
                ),
            )
            .when_some(self.problem.as_ref(), |form, error| {
                form.child(
                    div()
                        .id("summary-rules-error")
                        .test_support()
                        .role(Role::Alert)
                        .aria_label(error.clone())
                        .text_size(ROW_META_FONT)
                        .text_color(cx.theme().warning)
                        .child(error.clone()),
                )
            })
    }
}
