//! Existing-branch selection. The kit Select owns popup positioning, virtual rows and keyboard focus.

use gpui_kit::component::{
    ActiveTheme as _, Icon, IndexPath, Sizable as _,
    select::{Select, SelectDelegate, SelectEvent, SelectItem, SelectState},
    tooltip::Tooltip,
};
use gpui_kit::{
    AnyElement, App, AppContext as _, Context, Entity, FocusHandle, Focusable as _, InteractiveElement as _, IntoElement, ParentElement as _, Role,
    SharedString, StatefulInteractiveElement as _, Styled as _, Subscription, Task, TestSupportExt as _, Window, div, px,
};
use hj_desk_core::action::BranchScope;
use hj_desk_core::git::{Branch, RefKind};
use std::collections::HashSet;

#[derive(Clone, Copy)]
pub(super) enum BranchNames {
    Refs(BranchScope),
    /// The Forge takes head names, never remote-tracking refs.
    PullRequest,
}

impl BranchNames {
    fn value(self, branch: &Branch) -> Option<&str> {
        match self {
            Self::PullRequest => Some(branch.bare_name()),
            Self::Refs(BranchScope::Remote) if branch.kind == RefKind::Local => None,
            Self::Refs(_) => Some(&branch.name),
        }
    }
}

#[derive(Clone)]
struct BranchOption {
    value: SharedString,
    folded: String,
    bare: String,
    remote: bool,
    disabled: Option<&'static str>,
}

impl BranchOption {
    fn new(branch: &Branch, value: &str, disabled: Option<&'static str>) -> Self {
        Self::from_names(value, branch.bare_name(), branch.kind != RefKind::Local, disabled)
    }

    fn from_names(value: &str, bare: &str, remote: bool, disabled: Option<&'static str>) -> Self {
        let folded = value.to_lowercase();
        let bare = if value == bare { folded.clone() } else { bare.to_lowercase() };
        Self { value: value.to_owned().into(), folded, bare, remote, disabled }
    }

    fn rank(&self, query: &str, tokens: &[&str]) -> Option<usize> {
        let names = [&self.folded, &self.bare];
        let quality = if names.iter().any(|name| name.as_str() == query) {
            0
        } else if names.iter().any(|name| name.starts_with(query)) {
            1
        } else if tokens.iter().all(|token| names.iter().any(|name| name.contains(token))) {
            2
        } else {
            return None;
        };
        Some(quality * 4 + usize::from(self.remote) * 2 + usize::from(self.disabled.is_some()))
    }
}

impl SelectItem for BranchOption {
    type Value = SharedString;

    fn title(&self) -> SharedString {
        self.value.clone()
    }

    fn value(&self) -> &SharedString {
        &self.value
    }

    fn disabled(&self) -> bool {
        self.disabled.is_some()
    }

    fn display_title(&self) -> Option<AnyElement> {
        Some(
            div()
                .id("branch-picker-value")
                .test_support()
                .role(Role::Label)
                .aria_label(self.title())
                .min_w_0()
                .truncate()
                .text_ellipsis_middle()
                .child(self.title())
                .into_any_element(),
        )
    }

    fn render(&self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let name = self.title();
        let help = self.disabled.map_or_else(|| name.clone(), |reason| format!("{name} · {reason}").into());
        div()
            .id(SharedString::from(format!("branch-option-{name}")))
            .test_support()
            .role(Role::Label)
            .aria_label(name.clone())
            .min_w_0()
            .truncate()
            .text_ellipsis_middle()
            .font_family(cx.theme().mono_font_family.clone())
            .child(name)
            .tooltip(move |window, cx| Tooltip::new(help.clone()).build(window, cx))
    }
}

struct BranchOptions {
    options: Vec<BranchOption>,
    visible: Vec<usize>,
    checkout: Option<(SharedString, gpui_kit::WeakEntity<super::HjDesk>)>,
}

impl BranchOptions {
    fn new(mut options: Vec<BranchOption>) -> Self {
        // Prefer the local option when multiple refs have the same submitted value.
        options.sort_unstable_by(|a, b| (a.remote, &a.folded, &a.value).cmp(&(b.remote, &b.folded, &b.value)));
        let mut seen = HashSet::new();
        options.retain(|item| seen.insert(item.value.clone()));
        let visible = (0..options.len()).collect();
        Self { options, visible, checkout: None }
    }

    fn filter(&mut self, query: &str) {
        let query = query.to_lowercase();
        let tokens: Vec<_> = query.split_whitespace().collect();
        self.visible.clear();
        if tokens.is_empty() {
            self.visible.extend(0..self.options.len());
            return;
        }
        // Rank buckets keep filtering linear; the kit lays out only the visible rows.
        let mut ranked: [Vec<_>; 12] = Default::default();
        for (index, item) in self.options.iter().enumerate() {
            if let Some(rank) = item.rank(&query, &tokens) {
                ranked[rank].push(index);
            }
        }
        self.visible.extend(ranked.into_iter().flatten());
    }
}

impl SelectDelegate for BranchOptions {
    type Item = BranchOption;

    fn items_count(&self, _: usize) -> usize {
        self.visible.len()
    }

    fn item(&self, index: IndexPath) -> Option<&BranchOption> {
        Some(&self.options[*self.visible.get(index.row)?])
    }

    fn render_item(&self, _: IndexPath, item: &BranchOption, checked: bool, window: &mut Window, cx: &mut App) -> Option<AnyElement> {
        let (repo, owner) = self.checkout.as_ref()?;
        if checked {
            return None;
        }
        let (repo, owner, name) = (repo.clone(), owner.clone(), item.title());
        Some(
            div()
                .w_full()
                .child(item.render(window, cx))
                .on_mouse_down(gpui_kit::MouseButton::Right, move |event, window, cx| {
                    cx.stop_propagation();
                    window.prevent_default();
                    if let Some(focus) = window.focused(cx) {
                        focus.dispatch_action(&gpui_kit::base::actions::Cancel, window, cx);
                    }
                    let (repo, owner, name, position) = (repo.clone(), owner.clone(), name.clone(), event.position);
                    window.defer(cx, move |window, cx| {
                        let _ = owner.update(cx, |desk, cx| {
                            if let Some(target) = desk.toolbar_branch_target(&repo, &name) {
                                desk.open_menu(target, position, window, cx);
                            }
                        });
                    });
                })
                .into_any_element(),
        )
    }

    fn position<V: PartialEq>(&self, value: &V) -> Option<IndexPath>
    where
        BranchOption: SelectItem<Value = V>,
    {
        self.visible.iter().position(|&index| self.options[index].value() == value).map(IndexPath::new)
    }

    fn perform_search(&mut self, query: &str, _: &mut Window, _: &mut App) -> Task<()> {
        self.filter(query);
        Task::ready(())
    }
}

pub(super) struct BranchPicker {
    state: Entity<SelectState<BranchOptions>>,
    // A configured default may not be in the loaded Snapshot (e.g. before the first fetch).
    // Preserve it as a value, but don't offer it as a search result.
    fallback: SharedString,
}

impl BranchPicker {
    pub(super) fn for_field(branches: &[Branch], names: BranchNames, initial: &str, window: &mut Window, cx: &mut App) -> Self {
        let initial = match names {
            // A guessed tracking name is not a valid upstream until it exists.
            BranchNames::Refs(BranchScope::Remote) if !branches.iter().any(|branch| names.value(branch) == Some(initial)) => "",
            BranchNames::PullRequest if !branches.iter().any(|branch| branch.kind == RefKind::Local && branch.name == initial) => {
                branches.iter().find(|branch| branch.name == initial).map_or(initial, Branch::bare_name)
            }
            _ => initial,
        };
        let items = branches.iter().filter_map(|branch| names.value(branch).map(|value| BranchOption::new(branch, value, None)));
        Self::new(BranchOptions::new(items.collect()), initial, window, cx)
    }

    pub(super) fn for_checkout(repo: &str, checkout: &super::ToolbarCheckout, window: &mut Window, cx: &mut Context<super::HjDesk>) -> Self {
        let items = checkout.branches.iter().map(|(name, disabled)| BranchOption::from_names(name, name, false, *disabled));
        let mut options = BranchOptions::new(items.collect());
        options.checkout = Some((repo.to_owned().into(), cx.weak_entity()));
        Self::new(options, checkout.head.as_deref().unwrap_or("detached"), window, cx)
    }

    fn new(options: BranchOptions, initial: &str, window: &mut Window, cx: &mut App) -> Self {
        let state = cx.new(|cx| SelectState::new(options, None, window, cx).searchable(true));
        let mut picker = Self { state, fallback: SharedString::default() };
        picker.set_value(initial, window, cx);
        picker
    }

    pub(super) fn set_value(&mut self, value: &str, window: &mut Window, cx: &mut App) {
        self.fallback = value.to_owned().into();
        self.state.update(cx, |state, cx| state.set_selected_value(&self.fallback, window, cx));
    }

    pub(super) fn value<'a>(&'a self, cx: &'a App) -> &'a str {
        self.state.read(cx).selected_value().unwrap_or(&self.fallback).as_str()
    }

    pub(super) fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.state.read(cx).focus_handle(cx)
    }

    pub(super) fn on_select<T: 'static>(
        &self,
        window: &Window,
        cx: &mut Context<T>,
        mut callback: impl FnMut(&mut T, &str, &mut Window, &mut Context<T>) + 'static,
    ) -> Subscription {
        cx.subscribe_in(&self.state, window, move |owner, _, event: &SelectEvent<BranchOptions>, window, cx| {
            if let SelectEvent::Confirm(Some(value)) = event {
                callback(owner, value, window, cx);
            }
        })
    }

    pub(super) fn control(&self, id: impl Into<SharedString>, label: impl Into<SharedString>, disabled: bool, cx: &App) -> impl IntoElement {
        self.select(id, label, cx).w_full().disabled(disabled)
    }

    pub(super) fn toolbar(&self, head: Option<&str>, icon: Icon, cx: &App) -> impl IntoElement {
        let label = head.map_or_else(|| "No branch checked out".to_owned(), |head| format!("Branch {head}"));
        let width = (head.unwrap_or("detached").chars().count() as f32 * 7. + 44.).clamp(96., 164.);
        let theme = cx.theme();
        div()
            .id("toolbar-branch-surface")
            .relative()
            .h_6()
            .w(px(width))
            .min_w(px(96.))
            .flex_shrink_1()
            .rounded(theme.radius)
            .hover(|style| style.bg(theme.accent.opacity(0.5)))
            .active(|style| style.bg(theme.accent))
            .tooltip({
                let label = label.clone();
                move |window, cx| Tooltip::new(label.clone()).build(window, cx)
            })
            .child(self.select("toolbar-branch", label, cx).w_full().pl(px(24.)).bg(theme.transparent).border_color(theme.transparent))
            .child(div().absolute().left_2().top(px(5.)).child(icon.text_color(theme.muted_foreground)))
    }

    fn select(&self, id: impl Into<SharedString>, label: impl Into<SharedString>, cx: &App) -> Select<BranchOptions> {
        let placeholder = if self.fallback.is_empty() { "Select a branch".into() } else { self.fallback.clone() };
        Select::new(&self.state)
            .id(id.into())
            .small()
            .h_6()
            .font_family(cx.theme().mono_font_family.clone())
            .accessibility_label(label)
            .placeholder(placeholder)
            .search_placeholder("Search branches")
            .menu_width(px(280.))
            .menu_max_h(px(192.))
            .empty(|_, cx| {
                div()
                    .id("branch-picker-empty")
                    .test_support()
                    .role(Role::Label)
                    .aria_label("No matching branches")
                    .px_2()
                    .py_2()
                    .text_size(px(11.))
                    .text_color(cx.theme().muted_foreground)
                    .child("No matching branches")
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(in crate::desk) fn reference(name: &str, kind: RefKind) -> Branch {
        Branch {
            name: name.into(),
            kind,
            sha: String::new(),
            upstream: None,
            ahead: 0,
            behind: 0,
            gone: false,
            worktree: None,
            is_head: false,
            committed_at: 0,
            subject: String::new(),
        }
    }

    fn choices(options: &BranchOptions) -> Vec<&str> {
        options.visible.iter().map(|&ix| options.options[ix].value.as_str()).collect()
    }

    #[test]
    fn finds_whole_prefix_and_token_matches_case_insensitively_and_prefers_local_ties() {
        let remote = |name| reference(name, RefKind::Remote { remote: "origin".into() });
        let branches = [
            reference("feature/ABC-140-paging", RefKind::Local),
            reference("developer", RefKind::Local),
            reference("env-dev", RefKind::Local),
            reference("Dev", RefKind::Local),
            remote("origin/dev"),
            remote("origin/developing"),
            remote("origin/z-dev"),
        ];
        let mut options = BranchOptions::new(branches.iter().map(|branch| BranchOption::new(branch, &branch.name, None)).collect());
        options.filter("dEv");
        assert_eq!(choices(&options), ["Dev", "origin/dev", "developer", "origin/developing", "env-dev", "origin/z-dev"]);
        options.filter("PAG");
        assert_eq!(choices(&options), ["feature/ABC-140-paging"]);
        options.filter("paging abc-140");
        assert_eq!(choices(&options), ["feature/ABC-140-paging"]);
        options.filter("abc no-match");
        assert!(choices(&options).is_empty());
        options.filter(" ");
        assert_eq!(choices(&options).len(), branches.len());
    }

    #[test]
    fn remote_scope_keeps_tracking_names_and_prs_submit_deduplicated_forge_names() {
        let branches = [
            reference("feature/local", RefKind::Local),
            reference("origin/feature/local", RefKind::Remote { remote: "origin".into() }),
            reference("company/mirror/feature/local", RefKind::Remote { remote: "company/mirror".into() }),
            reference("origin/feature/remote", RefKind::Remote { remote: "origin".into() }),
        ];
        let options_for =
            |names: BranchNames| BranchOptions::new(branches.iter().filter_map(|b| names.value(b).map(|name| BranchOption::new(b, name, None))).collect());
        let upstream = options_for(BranchNames::Refs(BranchScope::Remote));
        assert_eq!(choices(&upstream), ["company/mirror/feature/local", "origin/feature/local", "origin/feature/remote"]);
        let target = options_for(BranchNames::PullRequest);
        assert_eq!(choices(&target), ["feature/local", "feature/remote"]);
        assert!(!target.options[0].remote);
    }
}
