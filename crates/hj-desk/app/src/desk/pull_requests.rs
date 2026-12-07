//! The Desk-wide Pull requests list. Work Item pull request children stay in Work.

use super::{
    BULK_BAR_H, ConnectionFocus, DeskButtonLabel as _, HjDesk, PANE_HEADER_H, ROW_FONT, ROW_META_FONT, SECTION_HEADER_H, UI_FONT, repo_mark, repo_mark_dot,
    tabular_numbers, work::stale_chip,
};
use crate::model::{self, PrGroup, PrList, PrListRow, PrRow, RepoData};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, IconName, Sizable as _, StyledExt as _,
    button::{Button, ButtonVariants as _},
    checkbox::Checkbox,
    h_flex,
    list::ListItem,
    menu::ContextMenuExt as _,
    resizable::{ResizablePanelGroup, ResizableState, resizable_panel, v_resizable},
    scroll::Scrollbar,
    tooltip::Tooltip,
    v_flex,
};
use gpui_kit::{
    AnyElement, App, AppContext as _, AssetSource as _, Context, Entity, FocusHandle, InteractiveElement as _, IntoElement, KeyBinding, ListAlignment,
    ListState, ParentElement as _, Pixels, Role, SharedString, StatefulInteractiveElement as _, Styled as _, TestSupportExt as _, Window, div, list, point,
    prelude::FluentBuilder as _, px,
};
use hj_desk_core::{
    action::{self, Target},
    forge::{BuildState, PrState, PullRequest, ReviewState},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

#[cfg(test)]
#[path = "pull_requests_tests.rs"]
mod tests;

gpui_kit::actions!(desk_pull_requests, [Previous, Next, First, Last, Fold, Unfold, Open, ToggleCheck]);
gpui_kit::assets::icon_assets!(PullRequestIcons, [GitPullRequest, GitPullRequestDraft, GitMerge, GitPullRequestClosed, MessageSquare]);

const ROW: f32 = 24.;
const GLYPH: f32 = 12.;

pub(super) fn init(cx: &mut App) {
    let context = Some("DeskPullRequests");
    cx.bind_keys([
        KeyBinding::new("up", Previous, context),
        KeyBinding::new("down", Next, context),
        KeyBinding::new("home", First, context),
        KeyBinding::new("end", Last, context),
        KeyBinding::new("left", Fold, context),
        KeyBinding::new("right", Unfold, context),
        KeyBinding::new("enter", Open, context),
        KeyBinding::new("space", ToggleCheck, context),
    ]);
}

#[derive(Clone, Copy, Default)]
struct DisclosureLayout {
    expanded_height: Option<Pixels>,
    expanded: bool,
}

impl DisclosureLayout {
    fn height(self, default: Pixels, min: Pixels, max: Pixels) -> Pixels {
        if self.expanded { self.expanded_height.unwrap_or(default).clamp(min, max) } else { min }
    }

    fn resized(&mut self, actual: Pixels, prior: Pixels, header: Pixels) {
        if actual != prior {
            self.expanded = actual > header;
            if self.expanded {
                self.expanded_height = Some(actual);
            }
        }
    }
}

#[derive(Clone, Copy)]
struct LeftLayout {
    tickets: Option<Pixels>,
    pull_requests: DisclosureLayout,
    worktrees: DisclosureLayout,
}

impl Default for LeftLayout {
    fn default() -> Self {
        Self { tickets: None, pull_requests: DisclosureLayout { expanded: true, ..Default::default() }, worktrees: DisclosureLayout::default() }
    }
}

struct LeftSizes {
    pull_requests: Pixels,
    pr_max: Pixels,
    worktrees: Pixels,
    worktrees_max: Pixels,
    tickets: Pixels,
}

impl LeftLayout {
    fn sizes(self, height: Pixels, tickets_header: Pixels, section_header: Pixels) -> LeftSizes {
        let pr_max = (height - tickets_header - section_header * 2.).max(section_header);
        let pull_requests = self.pull_requests.height(px(208.), section_header, pr_max);
        let worktrees_max = (height - pull_requests - tickets_header - section_header).max(section_header);
        let worktrees = self.worktrees.height(px(super::worktrees::DEFAULT_HEIGHT), section_header, worktrees_max);
        let remainder = height - pull_requests - worktrees;
        let tickets = self.tickets.unwrap_or(remainder * 0.55).clamp(tickets_header, (remainder - section_header).max(tickets_header));
        LeftSizes { pull_requests, pr_max, worktrees, worktrees_max, tickets }
    }
}

pub(super) struct PullRequestsPane {
    layouts: BTreeMap<String, LeftLayout>,
    split: Entity<ResizableState>,
    split_extent: Option<(Pixels, Pixels)>,
    list: PrList,
    needs_connection: bool,
    loading: bool,
    stale: Option<String>,
    pub(super) focus: FocusHandle,
    scroll: ListState,
    selected_group: bool,
    checked: BTreeMap<String, BTreeSet<u64>>,
}

impl PullRequestsPane {
    pub(super) fn new(cx: &mut Context<HjDesk>) -> Self {
        Self {
            layouts: BTreeMap::new(),
            split: cx.new(|_| ResizableState::default()),
            split_extent: None,
            list: PrList::default(),
            needs_connection: false,
            loading: true,
            stale: None,
            focus: cx.focus_handle().tab_stop(true),
            scroll: ListState::new(0, ListAlignment::Top, px(96.)),
            selected_group: false,
            checked: BTreeMap::new(),
        }
    }

    pub(super) fn clear_selection(&mut self) {
        // Review checkboxes are a separate queue, not the active Detail selection.
        self.selected_group = false;
    }

    pub(super) fn switch_desks(&mut self, cx: &mut Context<HjDesk>) {
        self.clear_selection();
        self.checked.clear();
        self.scroll.reset(0);
        self.split = cx.new(|_| ResizableState::default());
    }

    pub(super) fn retain_desks(&mut self, config: &hj_desk_core::config::Config) {
        self.layouts.retain(|name, _| config.desk(name).is_some());
    }
}

fn reviewable(state: PrState) -> bool {
    matches!(state, PrState::Open | PrState::Draft)
}

fn glyph(name: gpui_kit::assets::IconName) -> Icon {
    let svg = PullRequestIcons.load(name.path().as_ref()).expect("embedded PR icon").expect("icon listed in PullRequestIcons");
    Icon::new(name).data(&svg).size(px(GLYPH))
}

// This is the only renderer for the Repository tag; it does not select a Repository.
fn repository_tag(repo: &str, mark: gpui_kit::Hsla, cx: &App) -> impl IntoElement {
    h_flex()
        .id("pr-repository")
        .test_support()
        .max_w(px(54.))
        .flex_none()
        .gap_1()
        .text_color(cx.theme().muted_foreground)
        .child(repo_mark_dot(mark))
        .child(div().min_w_0().truncate().text_ellipsis_middle().child(repo.to_owned()))
}

fn row_content(
    repo: &RepoData,
    pr: &PullRequest,
    mark: Option<gpui_kit::Hsla>,
    checkbox: Checkbox,
    agent_review: Option<AnyElement>,
    cx: &App,
) -> (impl IntoElement, String) {
    use gpui_kit::assets::IconName as Glyph;
    let theme = cx.theme();
    let (state, state_icon, state_color) = match pr.state {
        PrState::Open => ("Open", Glyph::GitPullRequest, theme.info),
        PrState::Draft => ("Draft", Glyph::GitPullRequestDraft, theme.muted_foreground),
        PrState::Merged => ("Merged", Glyph::GitMerge, theme.success),
        PrState::Declined => ("Declined", Glyph::GitPullRequestClosed, theme.danger),
    };
    let build = pr.build.map(|build| match build {
        BuildState::Running => ("Build running", IconName::Minus, theme.muted_foreground),
        BuildState::Passed => ("Build passed", IconName::CircleCheck, theme.success),
        BuildState::Failed => ("Build failed", IconName::CircleX, theme.danger),
    });
    let review = if pr.reviewers.iter().any(|r| r.state == Some(ReviewState::ChangesRequested)) {
        Some(("Changes requested", IconName::TriangleAlert, theme.warning))
    } else if pr.approvals > 0 || pr.reviewers.iter().any(|r| r.state == Some(ReviewState::Approved)) {
        Some(("Approved", IconName::Check, theme.success))
    } else if !pr.reviewers.is_empty() {
        Some(("Review pending", IconName::Ellipsis, theme.muted_foreground))
    } else {
        None
    };
    let statuses = [build, review].into_iter().flatten();
    let mut accessible = format!("{state} pull request #{}: {}, {} to {}, {}", pr.id, pr.title, pr.source, pr.target, repo.id);
    for (label, _, _) in statuses.clone() {
        accessible.push_str(", ");
        accessible.push_str(label);
    }
    if pr.comments > 0 {
        accessible.push_str(&format!(", {} comments", pr.comments));
    }
    let body = h_flex()
        .w_full()
        .min_w_0()
        .gap_1()
        .child(div().flex_none().child(checkbox))
        .child(glyph(state_icon).flex_none().text_color(state_color))
        .child(div().id("pr-row-title").test_support().flex_1().min_w(px(112.)).truncate().text_size(ROW_FONT).child(pr.title.clone()))
        .child(
            h_flex()
                .gap_1()
                .min_w_0()
                .text_size(ROW_META_FONT)
                .text_color(theme.muted_foreground)
                .font_features(tabular_numbers())
                .child(div().flex_none().child(format!("#{}", pr.id)))
                .child(
                    h_flex()
                        .max_w(px(88.))
                        .min_w_0()
                        .gap(px(2.))
                        .child(div().min_w_0().truncate().text_ellipsis_middle().child(pr.source.clone()))
                        .child(div().flex_none().child("→"))
                        .child(div().max_w(px(36.)).flex_shrink_0().truncate().text_ellipsis_middle().child(pr.target.clone())),
                )
                .when_some(mark, |meta, mark| meta.child(repository_tag(&repo.id, mark, cx)))
                .children(agent_review)
                .children(statuses.map(|(_, icon, color)| Icon::new(icon).size(px(GLYPH)).flex_none().text_color(color)))
                .when(pr.comments > 0, |meta| meta.child(h_flex().flex_none().gap(px(2.)).child(glyph(Glyph::MessageSquare)).child(pr.comments.to_string()))),
        );
    (body, accessible)
}

impl HjDesk {
    pub(super) fn prepare_left_split(&mut self, height: Pixels, rem: Pixels, window: &mut Window, cx: &mut Context<Self>) {
        let extent = (height, rem);
        if self.pull_requests.split_extent.replace(extent) != Some(extent) {
            // The kit retains measured sizes over frame changes. Reapply the
            // Desk preferences on window resize, including after a clamp.
            self.pull_requests.split = cx.new(|_| ResizableState::default());
            if self.worktrees_collapsed() {
                self.worktrees.return_focus_on_collapse(window, cx);
            }
        }
    }

    fn left_layout(&self) -> LeftLayout {
        self.desk().and_then(|desk| self.pull_requests.layouts.get(&desk.name)).copied().unwrap_or_default()
    }

    pub(super) fn worktrees_collapsed(&self) -> bool {
        self.pull_requests.split_extent.is_none_or(|(height, rem)| {
            let header = SECTION_HEADER_H.to_pixels(rem);
            self.left_layout().sizes(height, PANE_HEADER_H.to_pixels(rem), header).worktrees <= header
        })
    }

    pub(super) fn render_left_column(&self, height: Pixels, window: &Window, cx: &mut Context<Self>) -> ResizablePanelGroup {
        let rem = window.rem_size();
        let pane = &self.pull_requests;
        let desk = self.desk().map(|desk| desk.name.clone());
        let pane_header_h = PANE_HEADER_H.to_pixels(rem);
        let section_header_h = SECTION_HEADER_H.to_pixels(rem);
        let preferred = self.left_layout().sizes(height, pane_header_h, section_header_h);
        let owner = cx.weak_entity();
        // At the minimum only the header fits, and the next split handle
        // already separates that header from the following pane.
        let sizes = pane.split.read(cx).sizes();
        let has_body = |index: usize, preferred: Pixels, header: Pixels| sizes.get(index).copied().filter(|size| *size > px(0.)).unwrap_or(preferred) > header;
        let tickets_have_body = has_body(0, preferred.tickets, pane_header_h);
        let work_have = height - preferred.tickets - preferred.worktrees - preferred.pull_requests;
        let work_has_body = has_body(1, work_have, section_header_h);
        v_resizable("desk-left-split")
            .with_state(&pane.split)
            .on_resize(move |state, window, cx| {
                let [tickets, _, trees, prs] = state.read(cx).sizes().as_slice() else { return };
                let (tickets, trees, prs) = (*tickets, *trees, *prs);
                let Some(name) = desk.as_ref() else { return };
                let _ = owner.update(cx, |desk, cx| {
                    if desk.pull_requests.split != *state || desk.desk().is_none_or(|desk| &desk.name != name) {
                        return;
                    }
                    let layout = desk.pull_requests.layouts.entry(name.clone()).or_default();
                    if tickets != preferred.tickets {
                        layout.tickets = Some(tickets);
                    }
                    layout.worktrees.resized(trees, preferred.worktrees, section_header_h);
                    layout.pull_requests.resized(prs, preferred.pull_requests, section_header_h);
                    if trees <= section_header_h {
                        desk.worktrees.return_focus_on_collapse(window, cx);
                    }
                    cx.notify();
                });
            })
            .child(
                resizable_panel()
                    .size(preferred.tickets)
                    .size_range(pane_header_h..Pixels::MAX)
                    .child(div().size_full().overflow_hidden().child(self.render_tickets(tickets_have_body, cx))),
            )
            .child(resizable_panel().size_range(section_header_h..Pixels::MAX).child(div().size_full().overflow_hidden().child(self.render_work(
                work_has_body,
                window,
                cx,
            ))))
            .child(
                resizable_panel()
                    .size(preferred.worktrees)
                    .size_range(section_header_h..preferred.worktrees_max)
                    .fixed()
                    .child(div().size_full().overflow_hidden().child(self.render_worktrees(preferred.worktrees <= section_header_h, window, cx))),
            )
            .child(
                resizable_panel()
                    .size(preferred.pull_requests)
                    .size_range(section_header_h..preferred.pr_max)
                    .fixed()
                    .child(div().size_full().overflow_hidden().child(self.render_pull_requests(preferred.pull_requests <= section_header_h, cx))),
            )
    }

    fn toggle_pull_requests(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        let Some(desk) = self.desk().map(|desk| desk.name.clone()) else { return };
        let layout = self.pull_requests.layouts.entry(desk).or_default();
        layout.pull_requests.expanded = !layout.pull_requests.expanded;
        self.pull_requests.split = cx.new(|_| ResizableState::default());
        cx.notify();
    }

    pub(super) fn toggle_worktrees(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(desk) = self.desk().map(|desk| desk.name.clone()) else { return };
        let collapsed = self.worktrees_collapsed();
        self.pull_requests.layouts.entry(desk).or_default().worktrees.expanded = collapsed;
        if !collapsed {
            self.worktrees.return_focus_on_collapse(window, cx);
        }
        self.pull_requests.split = cx.new(|_| ResizableState::default());
        cx.notify();
    }

    pub(super) fn rebuild_pull_requests(&mut self) {
        let Some((desk, config)) = self.desk().zip(self.presentation_config()) else { return };
        let shows = |id: &str| config.repo(id).is_some_and(|repo| repo.in_desk(desk));
        let list = model::pull_request_rows(&self.snapshot, &self.ui, shows);
        let repos: Vec<_> = config.repos.iter().filter(|repo| repo.in_desk(desk)).collect();
        let rows: Vec<_> = self.snapshot.repos.iter().filter(|data| shows(&data.id)).collect();
        let connected = |id: &str| {
            self.session
                .as_ref()
                .map_or_else(|| self.snapshot.repo_env(id).is_some_and(|env| env.forge.is_some()), |session| session.backend.forges.contains_key(id))
        };
        let needs_connection = repos.is_empty() || repos.iter().any(|repo| !connected(&repo.id));
        let loading =
            self.loading() || rows.iter().any(|data| connected(&data.id) && data.pr_error.is_none() && data.prs.is_empty() && data.prs_fetched_at.is_none());
        let stale = rows
            .iter()
            .filter_map(|data| data.pr_error.as_ref().filter(|_| connected(&data.id)).map(|error| format!("{}: {error}", data.id)))
            .collect::<Vec<_>>()
            .join("\n");
        let snapshot = &self.snapshot;
        let pane = &mut self.pull_requests;
        pane.needs_connection = needs_connection;
        pane.loading = loading;
        pane.stale = (!stale.is_empty()).then_some(stale);
        // Filter only changes what is visible. Reconcile checks against this Desk's full PR data.
        pane.checked.retain(|repo, ids| {
            if !rows.iter().any(|data| data.id == *repo) {
                return false;
            }
            ids.retain(|id| snapshot.pull_request(repo, *id).is_some_and(|pr| reviewable(pr.state)));
            !ids.is_empty()
        });
        if pane.list.rows.len() != list.rows.len() || pane.scroll.item_count() != list.rows.len() {
            let mut top = pane.scroll.logical_scroll_top();
            top.item_ix = top.item_ix.min(list.rows.len().saturating_sub(1));
            pane.scroll.reset_with_uniform_height(list.rows.len(), px(ROW));
            if !list.rows.is_empty() {
                pane.scroll.scroll_to(top);
            }
        }
        pane.selected_group &= list.rows.iter().any(|row| matches!(row, PrListRow::Group(PrGroup::RecentlyClosed, _)));
        pane.list = list;
    }

    fn render_pull_requests(&self, collapsed: bool, cx: &mut Context<Self>) -> AnyElement {
        let pane = &self.pull_requests;
        let loading = pane.loading && pane.list.rows.is_empty();
        let chevron = if collapsed { IconName::ChevronRight } else { IconName::ChevronDown };
        let header = h_flex()
            .id("pull-requests-header")
            .test_support()
            .h(SECTION_HEADER_H)
            .flex_none()
            .px_3()
            .gap_2()
            .when(!collapsed, |header| header.border_b_1().border_color(cx.theme().border))
            .child(div().flex_1().min_w_0().truncate().font_semibold().text_size(UI_FONT).child("Pull requests"))
            .when_some(pane.stale.as_deref(), |header, error| {
                header.child(div().id("pr-stale").test_support().role(Role::Label).aria_label(format!("Stale: {error}")).child(stale_chip(error)))
            })
            .child(div().text_size(ROW_META_FONT).text_color(cx.theme().muted_foreground).font_features(tabular_numbers()).child(if loading {
                "…".into()
            } else {
                format!("{} open", pane.list.open)
            }))
            .child(
                Button::new("pull-requests-collapse")
                    .accessibility_id("pull-requests-collapse")
                    .accessibility_label(if collapsed { "Expand Pull requests" } else { "Collapse Pull requests" })
                    .icon(chevron)
                    .xsmall()
                    .ghost()
                    .on_click(cx.listener(|this, _, window, cx| this.toggle_pull_requests(window, cx))),
            );
        v_flex()
            .id("pull-requests-pane")
            .accessibility_id("pull-requests-pane")
            .test_support()
            .role(Role::Group)
            .aria_label("Pull requests pane")
            .size_full()
            .min_w_0()
            .min_h_0()
            .child(header)
            .when(!collapsed, |panel| panel.child(self.render_pull_request_body(loading, cx)))
            .into_any_element()
    }

    fn render_pull_request_body(&self, loading: bool, cx: &mut Context<Self>) -> AnyElement {
        let pane = &self.pull_requests;
        let outer = v_flex().flex_1().min_h_0().overflow_hidden().text_size(ROW_FONT).text_color(cx.theme().muted_foreground);
        if loading {
            // Static placeholders keep the layout still and don't schedule idle frames.
            return outer
                .id("pr-loading")
                .test_support()
                .role(Role::Label)
                .aria_label("Loading pull requests")
                .children([84., 128., 100.].map(|width| {
                    h_flex()
                        .h_6()
                        .flex_none()
                        .px_2()
                        .gap_1()
                        .child(div().size(px(10.)).rounded(cx.theme().radius).bg(cx.theme().skeleton))
                        .child(div().w(px(width)).h(px(6.)).rounded(cx.theme().radius).bg(cx.theme().skeleton))
                }))
                .into_any_element();
        }
        let owner = cx.entity().downgrade();
        let content = list(pane.scroll.clone(), move |ix, _, cx| {
            let Some(entity) = owner.upgrade() else { return div().into_any_element() };
            entity.read(cx).render_pr_list_row(ix, &owner, cx)
        })
        .size_full();
        let filtered_empty = pane.list.rows.is_empty() && !self.ui.filter.trim().is_empty() && pane.list.total > 0;
        let message = if filtered_empty {
            None
        } else if pane.list.rows.is_empty() && pane.stale.is_some() {
            Some("Couldn’t fetch pull requests")
        } else if pane.list.open == 0 && (!pane.needs_connection || !pane.list.rows.is_empty()) {
            Some("No open pull requests")
        } else {
            None
        };
        outer
            .when_some(self.desk().filter(|_| pane.needs_connection).map(|desk| desk.name.clone()), |outer, desk| {
                outer.child(
                    h_flex()
                        .id("pr-connect-row")
                        .test_support()
                        .h_8()
                        .flex_none()
                        .px_3()
                        .gap_2()
                        .when(!pane.list.rows.is_empty(), |row| row.border_b_1().border_color(cx.theme().border))
                        .child(div().flex_1().min_w_0().truncate().child(if pane.list.rows.is_empty() {
                            "Forge not connected"
                        } else {
                            "Some Forges aren’t connected"
                        }))
                        .child(
                            Button::new("pr-connect")
                                .accessibility_id("pr-connect")
                                .small()
                                .outline()
                                .desk_label("Connect")
                                .disabled(self.session.is_none())
                                .on_click(cx.listener(move |this, _, window, cx| this.open_desk_connections(&desk, ConnectionFocus::Repositories, window, cx))),
                        ),
                )
            })
            .when(filtered_empty, |outer| outer.child(self.filter_empty_state("pr-empty", "pr-clear-filter", "No pull requests match", cx)))
            .when_some(message, |outer, message| {
                outer.child(h_flex().id("pr-empty").test_support().role(Role::Label).aria_label(message).h_8().flex_none().px_3().child(message))
            })
            .when(!pane.list.rows.is_empty(), |outer| {
                outer.child(
                    div()
                        .id("pr-list")
                        .accessibility_id("pr-list")
                        .test_support()
                        .role(Role::List)
                        .aria_label("Pull requests")
                        .key_context("DeskPullRequests")
                        .track_focus(&pane.focus)
                        .on_action(cx.listener(|this, _: &Previous, window, cx| this.move_pr(false, false, window, cx)))
                        .on_action(cx.listener(|this, _: &Next, window, cx| this.move_pr(true, false, window, cx)))
                        .on_action(cx.listener(|this, _: &First, window, cx| this.move_pr(true, true, window, cx)))
                        .on_action(cx.listener(|this, _: &Last, window, cx| this.move_pr(false, true, window, cx)))
                        .on_action(cx.listener(|this, _: &Fold, _, cx| {
                            if this.selected_pr_group() {
                                this.set_pr_closed(false, cx);
                            }
                        }))
                        .on_action(cx.listener(|this, _: &Unfold, _, cx| {
                            if this.selected_pr_group() {
                                this.set_pr_closed(true, cx);
                            }
                        }))
                        .on_action(cx.listener(|this, _: &Open, window, cx| this.open_selected_pr(window, cx)))
                        .on_action(cx.listener(|this, _: &ToggleCheck, _, cx| this.toggle_selected_pr(cx)))
                        .relative()
                        .flex_1()
                        .min_h_0()
                        .child(content)
                        .child(Scrollbar::vertical(&pane.scroll)),
                )
            })
            .children(self.render_pr_bulk_bar(cx))
            .into_any_element()
    }

    fn render_pr_bulk_bar(&self, cx: &Context<Self>) -> Option<impl IntoElement> {
        let count: usize = self.pull_requests.checked.values().map(BTreeSet::len).sum();
        if count == 0 {
            return None;
        }
        let label = format!("{count} selected");
        let enabled = self.session.as_ref().is_some_and(|session| !session.config.agents.is_empty());
        Some(
            h_flex()
                .id("work-bulk")
                .accessibility_id("work-bulk")
                .test_support()
                .role(Role::Group)
                .aria_label("Pull request bulk actions")
                .h(BULK_BAR_H)
                .flex_none()
                .px_3()
                .gap_2()
                .border_t_1()
                .border_color(cx.theme().border)
                .child(
                    div()
                        .id("work-bulk-count")
                        .accessibility_id("work-bulk-count")
                        .test_support()
                        .role(Role::Label)
                        .aria_label(label.clone())
                        .text_size(UI_FONT)
                        .font_features(tabular_numbers())
                        .flex_1()
                        .child(label),
                )
                .child(
                    Button::new("work-bulk-review")
                        .accessibility_id("work-bulk-review")
                        .small()
                        .primary()
                        .desk_label("Review…")
                        .accessibility_label(if count == 1 { "Review 1 pull request".into() } else { format!("Review {count} pull requests") })
                        .disabled(!enabled)
                        .when(!enabled, |button| button.tooltip("No Agent command in settings"))
                        .on_click(cx.listener(|desk, _, window, cx| {
                            if let Some(target) = desk.checked_pr_target() {
                                desk.invoke(target, action::REVIEW_PULL_REQUESTS, window, cx);
                            }
                        })),
                )
                .child(
                    Button::new("work-bulk-clear")
                        .accessibility_id("work-bulk-clear")
                        .small()
                        .ghost()
                        .desk_label("Clear")
                        .on_click(cx.listener(|desk, _, _, cx| desk.clear_pr_checks(cx))),
                ),
        )
    }

    pub(super) fn checked_pr_target(&self) -> Option<Target> {
        let prs: Vec<_> = self
            .pull_requests
            .checked
            .iter()
            .flat_map(|(repo, ids)| {
                ids.iter().filter_map(|id| self.snapshot.pull_request(repo, *id).filter(|pr| reviewable(pr.state)).map(|pr| (repo.clone(), pr.clone())))
            })
            .collect();
        (!prs.is_empty()).then_some(Target::PullRequests { prs })
    }

    pub(super) fn clear_pr_checks(&mut self, cx: &mut Context<Self>) {
        self.pull_requests.checked.clear();
        cx.notify();
    }

    fn toggle_selected_pr(&mut self, cx: &mut Context<Self>) {
        let Some(ix) = self.selected_pr_index() else { return };
        match self.pull_requests.list.rows[ix] {
            PrListRow::Group(..) => self.set_pr_closed(!self.ui.pr_closed_expanded, cx),
            PrListRow::PullRequest(row) => self.toggle_pr_check(row, cx),
        }
    }

    fn toggle_pr_check(&mut self, row: PrRow, cx: &mut Context<Self>) {
        let (repo, pr) = row.data(&self.snapshot);
        if !reviewable(pr.state) {
            return;
        }
        let checked = self.pull_requests.checked.entry(repo.id.clone()).or_default();
        if !checked.remove(&pr.id) {
            checked.insert(pr.id);
        } else if checked.is_empty() {
            self.pull_requests.checked.remove(&repo.id);
        }
        cx.notify();
    }

    fn render_pr_list_row(&self, ix: usize, owner: &gpui_kit::WeakEntity<Self>, cx: &App) -> AnyElement {
        let row = self.pull_requests.list.rows[ix];
        let theme = cx.theme();
        let base = |id: SharedString| {
            ListItem::new(id.clone())
                .accessibility_id(id)
                .w_full()
                .h(gpui_kit::rems(ROW / super::BASE_REM))
                .pl_2()
                .pr_4()
                .py_0()
                .text_size(ROW_FONT)
                .role(Role::ListItem)
        };
        match row {
            PrListRow::Group(group, count) => {
                let foldable = group == PrGroup::RecentlyClosed;
                let expanded = self.ui.pr_closed_expanded;
                let selected = foldable && self.selected_pr_group();
                let item = base(format!("pr-group-{}", group.label()).into())
                    .bg(theme.sidebar)
                    .aria_label(format!("{} ({count})", group.label()))
                    .when(foldable, |item| item.selected(selected).aria_selected(selected).aria_expanded(expanded))
                    .child(
                        h_flex()
                            .w_full()
                            .gap_1()
                            .text_size(ROW_META_FONT)
                            .text_color(theme.muted_foreground)
                            .font_features(tabular_numbers())
                            .child(div().w(px(GLYPH)).flex_none().when(foldable, |icon| {
                                icon.child(Icon::new(if expanded { IconName::ChevronDown } else { IconName::ChevronRight }).size(px(GLYPH)))
                            }))
                            .child(div().flex_1().min_w_0().truncate().font_semibold().child(group.label()))
                            .child(count.to_string()),
                    );
                if foldable {
                    let owner = owner.clone();
                    return item
                        .on_click(move |_, window, cx| {
                            let _ = owner.update(cx, |desk, cx| {
                                desk.pull_requests.focus.focus(window, cx);
                                desk.pull_requests.selected_group = true;
                                desk.set_pr_closed(!desk.ui.pr_closed_expanded, cx);
                            });
                        })
                        .into_any_element();
                }
                item.into_any_element()
            }
            PrListRow::PullRequest(row) => {
                let (repo, pr) = row.data(&self.snapshot);
                let id: SharedString = format!("pr-{}-{}", repo.id, pr.id).into();
                let selected = self.ui.selected.as_ref() == Some(&row.selection(&self.snapshot)) && !self.selected_pr_group();
                let mark = self.desk().and_then(|desk| repo_mark(desk, &repo.id, cx));
                let check_owner = owner.clone();
                let check_repo = repo.id.clone();
                let pr_id = pr.id;
                let can_check = reviewable(pr.state);
                let check_id = SharedString::from(format!("work-pr-check-{}-{pr_id}", repo.id));
                let checkbox = Checkbox::new(check_id.clone())
                    .accessibility_id(check_id)
                    .small()
                    .checked(self.pull_requests.checked.get(&repo.id).is_some_and(|ids| ids.contains(&pr_id)))
                    .disabled(!can_check)
                    .when(!can_check, |checkbox| checkbox.tooltip("Only open or draft pull requests can be reviewed"))
                    .accessibility_label(format!("Select pull request #{pr_id} for review"))
                    .on_click(move |_, window, cx| {
                        cx.stop_propagation();
                        let _ = check_owner.update(cx, |desk, cx| {
                            if let Some(row) = desk.pr_at(ix, &check_repo, pr_id) {
                                desk.pull_requests.focus.focus(window, cx);
                                desk.toggle_pr_check(row, cx);
                            }
                        });
                    });
                let (body, label) = row_content(repo, pr, mark, checkbox, self.pr_review_chip(&repo.id, pr.id), cx);
                let mut help = format!("{}\n{} → {}", pr.title, pr.source, pr.target);
                if !pr.author.is_empty() {
                    help.push_str(&format!("\n{}", pr.author));
                }
                if let Some(at) = pr.updated_at.or(pr.merged_at) {
                    help.push_str(&format!(" · {}", model::ago(repo.prs_fetched_at.unwrap_or(self.snapshot_time()), at)));
                }
                let owner_click = owner.clone();
                let owner_menu = owner.clone();
                let repo_id = Arc::new(repo.id.clone());
                let clicked = repo_id.clone();
                base(id)
                    .text_color(theme.foreground)
                    .selected(selected)
                    .aria_selected(selected)
                    .aria_label(label)
                    .tooltip(move |window, cx| Tooltip::new(help.clone()).build(window, cx))
                    .child(body)
                    .on_click(move |event, window, cx| {
                        let _ = owner_click.update(cx, |desk, cx| {
                            if let Some(row) = desk.pr_at(ix, &clicked, pr_id) {
                                desk.select_pr(row, window, cx);
                                if event.click_count() == 2 {
                                    let (_, pr) = row.data(&desk.snapshot);
                                    let action = format!("open.url:{}", pr.url);
                                    desk.invoke(row.target(&desk.snapshot), &action, window, cx);
                                }
                            }
                        });
                    })
                    .context_menu(move |popup, window, cx| {
                        let Some(entity) = owner_menu.upgrade() else { return popup };
                        let desk = entity.read(cx);
                        let Some(row) = desk.pr_at(ix, &repo_id, pr_id) else { return popup };
                        let target = row.target(&desk.snapshot);
                        HjDesk::build_menu(popup, target, &owner_menu, window, cx)
                    })
                    .into_any_element()
            }
        }
    }

    fn pr_at(&self, ix: usize, repository: &str, number: u64) -> Option<PrRow> {
        // A refresh can reorder these indexes between drawing and a pointer event.
        let PrListRow::PullRequest(row) = *self.pull_requests.list.rows.get(ix)? else { return None };
        let (repo, pr) = row.data(&self.snapshot);
        (repo.id == repository && pr.id == number).then_some(row)
    }

    fn selected_pr_group(&self) -> bool {
        self.pull_requests.selected_group
    }

    fn set_pr_closed(&mut self, expanded: bool, cx: &mut Context<Self>) {
        if self.ui.pr_closed_expanded != expanded {
            self.ui.pr_closed_expanded = expanded;
            self.rebuild_pull_requests();
            cx.notify();
        }
    }

    fn select_pr(&mut self, row: PrRow, window: &mut Window, cx: &mut Context<Self>) {
        self.pull_requests.focus.focus(window, cx);
        self.pull_requests.selected_group = false;
        let selection = Some(row.selection(&self.snapshot));
        if selection != self.ui.selected {
            self.ui.selected = selection;
            self.work.clear_selection();
            self.rebuild_toolbar();
            self.reload_detail(window, cx);
        }
        cx.notify();
    }

    pub(super) fn summary_reveal_pr(&mut self) {
        self.pull_requests.selected_group = false;
        if let Some(ix) = self.selected_pr_index() {
            self.pull_requests.scroll.scroll_to_reveal_item(ix);
        }
    }

    fn selected_pr_index(&self) -> Option<usize> {
        self.pull_requests.list.rows.iter().position(|row| match row {
            PrListRow::Group(PrGroup::RecentlyClosed, _) => self.selected_pr_group(),
            PrListRow::PullRequest(row) => !self.selected_pr_group() && self.ui.selected.as_ref() == Some(&row.selection(&self.snapshot)),
            _ => false,
        })
    }

    fn move_pr(&mut self, forward: bool, edge: bool, window: &mut Window, cx: &mut Context<Self>) {
        let rows = &self.pull_requests.list.rows;
        let selected = (!edge).then(|| self.selected_pr_index()).flatten();
        let selectable = |ix: &usize| matches!(rows[*ix], PrListRow::PullRequest(_) | PrListRow::Group(PrGroup::RecentlyClosed, _));
        let next =
            if forward { (selected.map_or(0, |ix| ix + 1)..rows.len()).find(selectable) } else { (0..selected.unwrap_or(rows.len())).rev().find(selectable) };
        if let Some(ix) = next {
            match rows[ix] {
                PrListRow::PullRequest(row) => self.select_pr(row, window, cx),
                PrListRow::Group(..) => self.pull_requests.selected_group = true,
            }
            self.pull_requests.scroll.scroll_to_reveal_item(ix);
            cx.notify();
        }
    }

    fn open_selected_pr(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ix) = self.selected_pr_index() else { return };
        match self.pull_requests.list.rows[ix] {
            PrListRow::Group(..) => self.set_pr_closed(!self.ui.pr_closed_expanded, cx),
            PrListRow::PullRequest(row) => {
                let viewport = self.pull_requests.scroll.viewport_bounds();
                let y = self.pull_requests.scroll.bounds_for_item(ix).map_or(viewport.top(), |row| row.bottom());
                self.open_menu(row.target(&self.snapshot), point(viewport.left() + px(8.), y.clamp(viewport.top(), viewport.bottom())), window, cx);
            }
        }
    }
}
