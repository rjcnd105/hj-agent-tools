//! Native Summary surfaces; feed state and navigation belong to the parent module.

use super::{HjDesk, Kind, Scope, SummaryEscape, SummaryFirst, SummaryLast, SummaryNext, SummaryPrev, SummaryVisit};
use crate::{
    desk::{ConnectionFocus, DeskButtonLabel as _, PANE_HEADER_H, PANE_SUBBAR_H, ROW_FONT, ROW_META_FONT, UI_FONT, repo_mark, settings, tabular_numbers},
    model,
};
use gpui_kit::{
    AnyElement, App, AssetSource as _, Context, FontWeight, HighlightStyle, Hsla, InteractiveElement as _, IntoElement, ParentElement as _, Role, SharedString,
    StatefulInteractiveElement as _, Styled as _, StyledText, TestSupportExt as _, WeakEntity, div, list, prelude::FluentBuilder as _, px, relative,
};
use gpui_kit::{
    assets::IconName,
    component::{
        ActiveTheme as _, Disableable as _, Icon, Sizable as _, StyledExt as _,
        button::{Button, ButtonVariants as _},
        h_flex,
        menu::{ContextMenuExt as _, PopupMenu, PopupMenuItem},
        scroll::Scrollbar,
        tooltip::Tooltip,
        v_flex,
    },
};
use hj_desk_core::{
    feed::{FeedKind, FeedTarget},
    forge::{BuildState, PrState, ReviewState},
    ticket::StatusCategory,
};
use hj_desk_providers::time;
use std::sync::Arc;

gpui_kit::assets::icon_assets!(
    SummaryIcons,
    [
        PanelRight,
        PanelRightClose,
        MessageSquare,
        Check,
        TriangleAlert,
        CircleX,
        GitPullRequest,
        GitMerge,
        GitPullRequestClosed,
        Clock,
        RefreshCw,
        SlidersHorizontal
    ]
);

fn glyph(name: IconName, size: f32) -> Icon {
    let svg = SummaryIcons.load(name.path().as_ref()).expect("embedded Summary icon").expect("icon listed in SummaryIcons");
    Icon::new(name).data(&svg).size(px(size))
}

fn dot(color: Hsla) -> gpui_kit::Div {
    div().size(px(6.)).flex_none().rounded_full().bg(color)
}

// The marker and the accessible/fallback verdict describe the same activity.
fn activity<'a>(kind: &'a FeedKind, cx: &App) -> (AnyElement, &'a str) {
    let theme = cx.theme();
    use IconName as I;
    let (icon, color, label) = match kind {
        FeedKind::TicketComment | FeedKind::PrComment { .. } => (I::MessageSquare, theme.muted_foreground, "Comment"),
        FeedKind::SlackMention => (I::MessageSquare, theme.muted_foreground, "Mention"),
        FeedKind::SlackDm => (I::MessageSquare, theme.muted_foreground, "Direct message"),
        FeedKind::TicketStatus { status, category } => {
            let color = match category {
                StatusCategory::Todo => theme.muted_foreground,
                StatusCategory::InProgress => theme.info,
                StatusCategory::Done => theme.success,
            };
            return (h_flex().w_3().flex_none().justify_center().child(dot(color)).into_any_element(), status);
        }
        FeedKind::PrReview { state } => match state {
            ReviewState::Approved => (I::Check, theme.success, "Approved"),
            ReviewState::ChangesRequested => (I::TriangleAlert, theme.warning, "Changes requested"),
            ReviewState::Commented => (I::MessageSquare, theme.muted_foreground, "Review comment"),
            ReviewState::Dismissed => (I::CircleX, theme.muted_foreground, "Review dismissed"),
            ReviewState::Pending => (I::Clock, theme.muted_foreground, "Review pending"),
        },
        FeedKind::PrBuild { state } => match state {
            BuildState::Failed => (I::CircleX, theme.danger, "Build failed"),
            BuildState::Passed => (I::Check, theme.success, "Build passed"),
            BuildState::Running => (I::Clock, theme.muted_foreground, "Build running"),
        },
        FeedKind::PrState { state } => match state {
            PrState::Open => (I::GitPullRequest, theme.info, "Opened"),
            PrState::Draft => (I::GitPullRequest, theme.muted_foreground, "Draft"),
            PrState::Merged => (I::GitMerge, theme.success, "Merged"),
            PrState::Declined => (I::GitPullRequestClosed, theme.danger, "Declined"),
        },
    };
    (div().size_3().flex_none().child(glyph(icon, 12.).text_color(color)).into_any_element(), label)
}

fn scope_label(scope: Scope) -> &'static str {
    match scope {
        Scope::All => "All Desks",
        Scope::This => "This Desk",
    }
}

fn other_scope(scope: Scope) -> Scope {
    match scope {
        Scope::All => Scope::This,
        Scope::This => Scope::All,
    }
}

impl HjDesk {
    pub(in crate::desk) fn render_summary_toggle(&self, open: bool, cx: &mut Context<Self>) -> Button {
        let unseen = self.summary_unseen_count();
        let mut label = if open { "Hide Summary (⌘\\)" } else { "Show Summary (⌘\\)" }.to_owned();
        if unseen > 0 {
            label.push_str(&format!(", {unseen} new"));
        }
        let info = cx.theme().info;
        Button::new("titlebar-summary")
            .accessibility_id("titlebar-summary")
            .small()
            .ghost()
            .when(open, |button| button.secondary())
            .toggled(open)
            .size_6()
            .px_0()
            .icon(glyph(if open { IconName::PanelRightClose } else { IconName::PanelRight }, 14.))
            .when(unseen > 0, |button| button.child(dot(info).id("titlebar-summary-badge").test_support().absolute().top(px(2.)).right(px(2.))))
            .tooltip(label.clone())
            .accessibility_label(label)
            .on_click(cx.listener(|desk, _, window, cx| desk.summary_toggle(window, cx)))
    }

    pub(in crate::desk) fn render_summary(&self, overlay: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let pane = &self.summary;
        let theme = cx.theme();
        let load = pane.feed.items.is_empty() && self.summary_loading();
        let warning = self.summary_slack_note().map(str::to_owned).or_else(|| self.summary_stale().then(|| "Some updates could not be refreshed".into()));
        let header = h_flex()
            .id("summary-header")
            .test_support()
            .h(PANE_HEADER_H)
            .flex_none()
            .px_3()
            .gap_1()
            .border_b_1()
            .border_color(theme.border)
            .child(div().flex_none().text_size(UI_FONT).font_semibold().child("Summary"))
            .when(self.summary_has_multiple_desks(), |header| {
                let next = other_scope(pane.scope);
                header.child(
                    Button::new("summary-scope")
                        .accessibility_id("summary-scope")
                        .small()
                        .secondary()
                        .desk_label(scope_label(pane.scope))
                        .tooltip(format!("Show {}", scope_label(next)))
                        .on_click(cx.listener(move |desk, _, _, cx| desk.summary_set_scope(next, cx))),
                )
            })
            .when_some(warning, |header, warning| {
                header.child(
                    div()
                        .id("summary-stale")
                        .test_support()
                        .role(Role::Label)
                        .aria_label(warning.clone())
                        .flex_none()
                        .child(glyph(IconName::TriangleAlert, 12.).text_color(theme.warning))
                        .tooltip(move |window, cx| Tooltip::new(warning.clone()).build(window, cx)),
                )
            })
            .child(div().flex_1().min_w_0())
            .child(div().id("summary-count").test_support().flex_none().text_size(ROW_META_FONT).text_color(theme.muted_foreground).child(if load {
                "…".to_owned()
            } else {
                pane.rows.len().to_string()
            }))
            .child(
                h_flex()
                    .flex_none()
                    .child(
                        Button::new("summary-refresh")
                            .accessibility_id("summary-refresh")
                            .accessibility_label(if self.summary_busy() { "Refreshing Summary" } else { "Refresh Summary" })
                            .tooltip("Refresh Summary")
                            .small()
                            .ghost()
                            .size_6()
                            .px_0()
                            .icon(glyph(IconName::RefreshCw, 14.))
                            .loading(self.summary_busy())
                            .disabled(self.summary_busy() || self.session.is_none() || !self.summary_connected())
                            .on_click(cx.listener(|desk, _, window, cx| desk.summary_refresh_now(window, cx))),
                    )
                    .child(
                        Button::new("summary-rules")
                            .accessibility_id("summary-rules")
                            .accessibility_label("Summary collection rules…")
                            .tooltip("Summary collection rules…")
                            .small()
                            .ghost()
                            .size_6()
                            .px_0()
                            .icon(glyph(IconName::SlidersHorizontal, 14.))
                            .disabled(self.session.is_none() || self.config_path.is_none())
                            .on_click(cx.listener(|desk, _, window, cx| desk.open_summary_rules(window, cx))),
                    )
                    .child(
                        Button::new("summary-close")
                            .accessibility_id("summary-close")
                            .accessibility_label("Hide Summary")
                            .tooltip("Hide Summary")
                            .small()
                            .ghost()
                            .size_6()
                            .px_0()
                            .icon(glyph(IconName::PanelRightClose, 14.))
                            .on_click(cx.listener(|desk, _, window, cx| desk.summary_close(window, cx))),
                    ),
            );
        let filters =
            h_flex().id("summary-filters").test_support().h(PANE_SUBBAR_H).flex_none().px_2().gap_1().border_b_1().border_color(theme.border).children(
                [
                    ("summary-kind-all", "All", Kind::All),
                    ("summary-kind-tickets", "Tickets", Kind::Tickets),
                    ("summary-kind-prs", "PRs", Kind::Prs),
                    ("summary-kind-slack", "Slack", Kind::Slack),
                ]
                .map(|(id, label, kind)| {
                    let active = pane.kind == kind;
                    Button::new(id)
                        .accessibility_id(id)
                        .small()
                        .h_5()
                        .ghost()
                        .when(active, |button| button.secondary())
                        .toggled(active)
                        .desk_label(label)
                        .on_click(cx.listener(move |desk, _, _, cx| desk.summary_set_kind(kind, cx)))
                }),
            );
        v_flex()
            .id("summary-pane")
            .accessibility_id("summary-pane")
            .test_support()
            .role(Role::Group)
            .aria_label("Summary pane")
            .size_full()
            .min_w_0()
            .min_h_0()
            .font_features(tabular_numbers())
            .bg(theme.background)
            .text_color(theme.foreground)
            .when(overlay, |root| root.border_l_1().border_color(theme.border).shadow_lg().occlude())
            .key_context("DeskSummary")
            .track_focus(&pane.focus)
            .on_action(cx.listener(|desk, _: &SummaryPrev, window, cx| desk.summary_step(-1, window, cx)))
            .on_action(cx.listener(|desk, _: &SummaryNext, window, cx| desk.summary_step(1, window, cx)))
            .on_action(cx.listener(|desk, _: &SummaryFirst, window, cx| desk.summary_edge(false, window, cx)))
            .on_action(cx.listener(|desk, _: &SummaryLast, window, cx| desk.summary_edge(true, window, cx)))
            .on_action(cx.listener(|desk, _: &SummaryVisit, window, cx| desk.summary_visit(window, cx)))
            .on_action(cx.listener(|desk, _: &SummaryEscape, window, cx| desk.summary_escape(window, cx)))
            .child(header)
            .child(filters)
            .child(self.render_summary_body(load, cx))
    }

    fn summary_has_multiple_desks(&self) -> bool {
        self.presentation_config().is_some_and(|config| config.desks.len() > 1)
    }

    fn render_summary_body(&self, loading: bool, cx: &mut Context<Self>) -> AnyElement {
        let pane = &self.summary;
        if !pane.rows.is_empty() {
            let owner = cx.entity().downgrade();
            return div()
                .id("summary-list")
                .accessibility_id("summary-list")
                .test_support()
                .role(Role::List)
                .aria_label("Recent updates")
                .relative()
                .flex_1()
                .min_h_0()
                .child(
                    list(pane.scroll.clone(), move |ix, _, cx| {
                        let Some(entity) = owner.upgrade() else { return div().into_any_element() };
                        entity.read(cx).render_summary_item(ix, &owner, cx)
                    })
                    .size_full(),
                )
                .child(Scrollbar::vertical(&pane.scroll))
                .into_any_element();
        }
        let state = v_flex().p_3().gap_2().items_start().text_size(ROW_FONT).text_color(cx.theme().muted_foreground);
        if loading {
            let skeleton = cx.theme().skeleton;
            let border = cx.theme().border;
            return state
                .id("summary-loading")
                .test_support()
                .role(Role::Label)
                .aria_label("Loading Summary")
                .children([0.68, 0.83, 0.59].map(|width| {
                    v_flex()
                        .w_full()
                        .gap_2()
                        .py_2()
                        .border_b_1()
                        .border_color(border)
                        .child(div().w(relative(0.30)).h(px(6.)).rounded_sm().bg(skeleton))
                        .child(div().w(relative(width)).h_2().rounded_sm().bg(skeleton))
                        .child(div().w(relative(0.93)).h(px(6.)).rounded_sm().bg(skeleton))
                }))
                .into_any_element();
        }
        let (message, button) = if !self.summary_connected() {
            (
                "Connect a Tracker, Forge, or Slack to see recent updates.".to_owned(),
                empty_button("summary-empty-connect", "Connect").on_click(cx.listener(|desk, _, window, cx| {
                    if let Some(key) = desk.desk().map(|desk| desk.name.clone()) {
                        let focus = if desk.summary.kind == Kind::Slack { ConnectionFocus::Slack } else { ConnectionFocus::Tracker };
                        desk.open_desk_connections(&key, focus, window, cx);
                    } else {
                        desk.open_settings(settings::Section::Connections, window, cx);
                    }
                })),
            )
        } else if !pane.feed.items.is_empty() || pane.kind == Kind::Slack {
            (
                "No updates match this filter.".to_owned(),
                empty_button("summary-empty-reset", "Show all updates").on_click(cx.listener(|desk, _, _, cx| desk.summary_reset(cx))),
            )
        } else {
            let days = self.presentation_config().map_or_else(|| hj_desk_core::config::SummaryRules::default().days(), |config| config.summary.days());
            let unit = if days == 1 { "day" } else { "days" };
            (
                format!("No updates in the last {days} {unit}."),
                empty_button("summary-empty-refresh", "Refresh").on_click(cx.listener(|desk, _, window, cx| desk.refresh_active_desk(window, cx))),
            )
        };
        state
            .id("summary-empty")
            .test_support()
            .child(div().id("summary-empty-message").test_support().role(Role::Label).aria_label(message.clone()).child(message))
            .child(button)
            .into_any_element()
    }

    fn render_summary_item(&self, ix: usize, owner: &WeakEntity<Self>, cx: &App) -> AnyElement {
        let pane = &self.summary;
        let Some(item) = pane.rows.get(ix).and_then(|&index| pane.feed.items.get(index)) else { return div().into_any_element() };
        let theme = cx.theme();
        let selected = pane.cursor == Some(ix) || self.summary_item_active(item);
        let unseen = self.summary_item_unseen(item);
        let (marker, verdict) = activity(&item.kind, cx);
        let slack = matches!(item.target, FeedTarget::Slack { .. });
        let (target, repo) = match &item.target {
            FeedTarget::Ticket { key, .. } => (key.as_str().to_owned(), None),
            FeedTarget::PullRequest { repo, pr_id, .. } => (format!("#{pr_id}"), Some(repo.as_str())),
            FeedTarget::Slack { .. } => (item.title.clone(), None),
        };
        let show_desk = pane.scope == Scope::All && self.summary_has_multiple_desks();
        let mark = repo.and_then(|repo| {
            let desk = match pane.scope {
                Scope::All => self.presentation_config()?.desk(&item.desk),
                Scope::This => self.desk(),
            }?;
            repo_mark(desk, repo, cx)
        });
        let age = model::ago(time::now(), item.at);
        let at = item.at;
        let meta = h_flex()
            .h_4()
            .gap_1()
            .text_size(ROW_META_FONT)
            .line_height(px(16.))
            .text_color(theme.muted_foreground)
            .child(marker)
            .child(
                div()
                    .when(slack, |label| label.min_w_0().max_w(relative(0.66)).truncate())
                    .when(!slack, |label| label.flex_none())
                    .font_semibold()
                    .text_color(theme.foreground)
                    .when(repo.is_none() && !slack, |label| label.font_family(theme.mono_font_family.clone()))
                    .child(target.clone()),
            )
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_1()
                    .when(show_desk, |context| context.child(div().min_w_0().truncate().text_ellipsis_middle().child(item.desk.clone())))
                    .when_some(item.location.as_ref().filter(|_| slack && !show_desk), |context, workspace| {
                        context.child(div().min_w_0().truncate().child(workspace.clone()))
                    })
                    .when_some(mark, |context, color| context.child(dot(color).id("repo-mark").test_support()))
                    .when_some(repo, |context, repo| context.child(div().min_w_0().truncate().text_ellipsis_middle().child(repo.to_owned()))),
            )
            .child(div().id("summary-age").flex_none().child(age.clone()).tooltip(move |window, cx| Tooltip::new(time::local_day_clock(at)).build(window, cx)))
            .when(unseen, |meta| meta.child(dot(theme.info).id("summary-unseen").test_support()));
        let title = if !slack {
            item.title.clone()
        } else if item.author.is_empty() {
            verdict.to_owned()
        } else {
            format!("{} · {verdict}", item.author)
        };
        let subject = div()
            .id("summary-subject")
            .h_4()
            .line_height(px(16.))
            .min_w_0()
            .truncate()
            .font_weight(FontWeight::MEDIUM)
            .child(title.clone())
            .tooltip(move |window, cx| Tooltip::new(title.clone()).build(window, cx));
        let excerpt = if item.excerpt.is_empty() { verdict } else { &item.excerpt };
        let show_preview_author = !slack && !item.author.is_empty();
        let text = if show_preview_author { format!("{}  {excerpt}", item.author) } else { excerpt.to_owned() };
        let preview = div().min_w_0().line_height(px(15.)).line_clamp(2).overflow_hidden().text_ellipsis().text_color(theme.muted_foreground).child(
            StyledText::new(text).with_highlights(show_preview_author.then_some((
                0..item.author.len(),
                HighlightStyle { color: Some(theme.foreground), font_weight: Some(FontWeight::SEMIBOLD), ..Default::default() },
            ))),
        );
        let location = item.location.as_ref().filter(|_| matches!(item.kind, FeedKind::PrComment { inline: true }));
        let mut label = if slack { format!("{target}, {verdict}") } else { format!("{target}, {}, {verdict}", item.title) };
        if show_desk {
            label.push_str(&format!(", {}", item.desk));
        }
        if let Some(repo) = repo {
            label.push_str(&format!(", {repo}"));
        }
        label.push_str(&format!(", {age}"));
        if !item.author.is_empty() {
            label.push_str(&format!(", {}", item.author));
        }
        if !item.excerpt.is_empty() {
            label.push_str(&format!(", {}", item.excerpt));
        }
        if let Some(location) = location {
            label.push_str(&format!(", {location}"));
        }
        if unseen {
            label.push_str(", new");
        }
        let hover = theme.list_hover;
        let active = theme.list_active;
        let click_owner = owner.clone();
        let menu_owner = owner.clone();
        let id: Arc<str> = Arc::from(item.id.as_str());
        let click_id = id.clone();
        v_flex()
            .id(SharedString::from(format!("summary-item-{ix}")))
            .accessibility_id(format!("summary-item-{id}"))
            .test_support()
            .role(Role::ListItem)
            .aria_label(label)
            .aria_selected(selected)
            .relative()
            .w_full()
            .min_w_0()
            .pl_3()
            .pr_4()
            .py_2()
            .gap_0p5()
            .border_b_1()
            .border_color(theme.border)
            .text_size(ROW_FONT)
            .cursor_pointer()
            .hover(move |row| if selected { row } else { row.bg(hover) })
            .active(move |row| row.bg(active))
            .when(selected, |row| row.bg(active).child(div().absolute().left_0().top_0().bottom_0().w(px(2.)).bg(theme.primary)))
            .child(meta)
            .child(subject)
            .child(preview)
            .when_some(location.cloned(), |row, path| {
                row.child(
                    div()
                        .id("summary-location")
                        .min_w_0()
                        .truncate()
                        .text_ellipsis_middle()
                        .text_size(ROW_META_FONT)
                        .text_color(theme.muted_foreground)
                        .font_family(theme.mono_font_family.clone())
                        .child(path.clone())
                        .tooltip(move |window, cx| Tooltip::new(path.clone()).build(window, cx)),
                )
            })
            .on_click(move |event, window, cx| {
                let _ = click_owner.update(cx, |desk, cx| {
                    if let Some(ix) = desk.summary_index(&click_id) {
                        desk.summary_click(ix, event.click_count() == 2, window, cx);
                    }
                });
            })
            .context_menu(move |popup, _, cx| Self::summary_item_menu(popup, &menu_owner, &id, cx))
            .into_any_element()
    }

    fn summary_index(&self, id: &str) -> Option<usize> {
        // Resolve by identity at dispatch: a refresh can reorder rows while a menu is open.
        self.summary.rows.iter().position(|&index| self.summary.feed.items.get(index).is_some_and(|item| item.id == id))
    }

    fn summary_item_menu(popup: PopupMenu, owner: &WeakEntity<Self>, id: &Arc<str>, cx: &App) -> PopupMenu {
        let Some(entity) = owner.upgrade() else { return popup };
        let desk = entity.read(cx);
        let Some(ix) = desk.summary_index(id) else { return popup };
        let item = &desk.summary.feed.items[desk.summary.rows[ix]];
        let jump_owner = owner.clone();
        let jump_id = id.clone();
        let open_owner = owner.clone();
        let open_id = id.clone();
        let popup = if matches!(item.target, FeedTarget::Slack { .. }) {
            popup
        } else {
            popup.item(PopupMenuItem::new("Jump to item").on_click(move |_, window, cx| {
                let _ = jump_owner.update(cx, |desk, cx| {
                    if let Some(ix) = desk.summary_index(&jump_id) {
                        desk.summary_jump(ix, false, window, cx);
                    }
                });
            }))
        };
        let popup = popup.item(PopupMenuItem::new("Open in browser").disabled(item.url.is_empty()).on_click(move |_, _, cx| {
            if let Some(entity) = open_owner.upgrade() {
                let desk = entity.read(cx);
                if let Some(url) = desk.summary_index(&open_id).and_then(|ix| desk.summary_url(ix)).map(str::to_owned) {
                    cx.open_url(&url);
                }
            }
        }));
        let popup = if matches!(item.kind, FeedKind::TicketComment | FeedKind::PrComment { .. }) {
            let comment = item.clone();
            popup.item(super::super::comment_herdr::menu_item(
                move |desk, window, cx| desk.ask_summary_comment_in_herdr(comment.clone(), window, cx),
                owner.clone(),
            ))
        } else {
            popup
        };
        if desk.summary_has_multiple_desks() {
            let label = match desk.summary.scope {
                Scope::All => "Show this Desk only",
                Scope::This => "Show all Desks",
            };
            let scope = other_scope(desk.summary.scope);
            let owner = owner.clone();
            popup.separator().item(PopupMenuItem::new(label).on_click(move |_, _, cx| {
                let _ = owner.update(cx, |desk, cx| desk.summary_set_scope(scope, cx));
            }))
        } else {
            popup
        }
    }
}

fn empty_button(id: &'static str, label: &'static str) -> Button {
    Button::new(id).accessibility_id(id).small().outline().desk_label(label)
}
