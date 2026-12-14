//! The command menu is another view of the action registry, not an action owner.
use super::detail::COMMIT;
use super::menus::BoundTarget;
use super::settings::{OpenSettings, Section};
use super::tickets::{GROUPS, TicketActions};
use super::{CopyBranchName, FocusFilter, HjDesk, NextDesk, OpenNeedsYou, PreviousDesk, ROW_META_FONT, Refresh, ToggleActivity, UI_FONT};
use crate::model::{self, Selection, SelectionKind};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, IndexPath, WindowExt as _,
    command::{Command, CommandGroup, CommandItem, CommandState},
    dialog::DialogEntrance,
    h_flex,
    kbd::Kbd,
};
use gpui_kit::{
    Action, AppContext as _, Context, Entity, Focusable as _, InteractiveElement as _, IntoElement, KeyContext, ParentElement as _, Render, RenderOnce as _,
    Role, SharedString, StatefulInteractiveElement as _, Styled as _, TestSupportExt as _, WeakEntity, Window, div, prelude::FluentBuilder as _, px,
};
use hj_desk_core::action::{self, Target};
use hj_desk_core::ticket::GroupBy;
use std::rc::Rc;

const EMPTY_SELECTION: &str = "Select a ticket, branch or file to see its actions";
const LOADING: &str = "Loading actions…";
const EMPTY: &str = "No matching actions";

pub(super) struct PaletteHandle {
    view: WeakEntity<Palette>,
    pending_ticket: Option<Selection>,
}

#[derive(Clone)]
enum Run {
    Registry { target: RegistryTarget, id: String },
    Refresh,
    Filter,
    NeedsYou,
    Activity,
    Settings { section: Section, desk: Option<String> },
    Desk(String),
    View(usize),
    Group(GroupBy),
}

#[derive(Clone)]
enum RegistryTarget {
    Current(Rc<Target>),
    Stash(Rc<BoundTarget>),
}

impl Run {
    fn invoke(self, desk: &mut HjDesk, window: &mut Window, cx: &mut Context<HjDesk>) {
        match self {
            Self::Registry { target: RegistryTarget::Current(target), id } => desk.invoke((*target).clone(), &id, window, cx),
            Self::Registry { target: RegistryTarget::Stash(target), id } => desk.invoke_bound((*target).clone(), &id, window, cx),
            Self::Refresh => desk.refresh_active_desk(window, cx),
            Self::Filter => desk.filter.read(cx).focus_handle(cx).focus(window, cx),
            Self::NeedsYou => desk.toggle_needs_you(window, cx),
            Self::Activity => desk.toggle_activity(window, cx),
            Self::Settings { section, desk: name } => desk.open_settings_for(name, section, window, cx),
            Self::Desk(name) => desk.switch_desk(&name, window, cx),
            Self::View(index) => desk.switch_ticket_view(index, window, cx),
            Self::Group(by) => desk.save_ticket_group(by, window, cx),
        }
    }
}

#[derive(Clone)]
struct Row {
    text: SharedString,
    reason: Option<SharedString>,
    haystack: String,
    run: Option<Run>,
    shortcut: Option<Kbd>,
    checked: bool,
    middle_ellipsis: bool,
}

impl Row {
    fn item(&self) -> CommandItem {
        let label = self.reason.as_ref().map_or_else(|| self.text.clone(), |reason| format!("{} ({reason})", self.text).into());
        let disabled = self.run.is_none();
        let item = CommandItem::new().label(label).disabled(disabled).checked(self.checked);
        let (text, reason, key) = (self.text.clone(), self.reason.clone(), self.shortcut.clone());
        let middle_ellipsis = self.middle_ellipsis;
        item.child(move |_, cx| {
            // Command adds 6 px above and below the child; a 20 px child gives a 32 px row.
            // Its left inset is already 12 px (list 4 + row 8).
            let muted = cx.theme().muted_foreground;
            let mut label = div()
                .id("desk-palette-row-text")
                .test_support()
                .flex_1()
                .min_w_0()
                .truncate()
                .when(middle_ellipsis, |label| label.text_ellipsis_middle())
                .child(text.clone());
            if disabled {
                label = label.text_color(muted);
            }
            let mut row = h_flex().h_5().items_center().flex_1().min_w_0().gap_2().child(label);
            if let Some(reason) = &reason {
                row = row.child(
                    div()
                        .id("desk-palette-row-reason")
                        .test_support()
                        .flex_none()
                        .max_w(px(240.))
                        .truncate()
                        .text_right()
                        .text_size(ROW_META_FONT)
                        .text_color(muted)
                        .child(reason.clone()),
                );
            }
            if let Some(key) = &key { row.child(key.clone().flex_none()) } else { row }
        })
    }
}

#[derive(Clone)]
struct Group {
    title: SharedString,
    rows: Vec<Row>,
}

impl Group {
    fn new(title: impl Into<SharedString>) -> Self {
        Self { title: title.into(), rows: Vec::new() }
    }

    fn row(&mut self, label: impl Into<SharedString>, id: &str, run: Option<Run>, shortcut: Option<Kbd>, checked: bool, reason: Option<&'static str>) {
        let text = label.into();
        self.rows.push(Row {
            haystack: format!("{} {text} {id}", self.title).to_lowercase(),
            text,
            reason: reason.map(Into::into),
            run,
            shortcut,
            checked,
            middle_ellipsis: false,
        });
    }

    fn settings_row(&mut self, section: Section, desk: Option<&str>) {
        let title = if section == Section::Commit { "Commit message" } else { section.title() };
        let label = desk.map_or_else(|| format!("Settings: {title}"), |name| format!("Settings: {name} · {title}"));
        self.row(label, "", Some(Run::Settings { section, desk: desk.map(str::to_owned) }), None, false, None);
    }

    fn disabled(title: impl Into<SharedString>, text: &'static str) -> Self {
        let mut group = Self::new(title);
        group.row(text, "", None, None, false, None);
        group
    }
}

fn target_heading(target: &Target) -> String {
    match target {
        Target::Ticket { ticket, .. } => ticket.key.to_string(),
        Target::Attachment { file, .. } => file.name.clone(),
        Target::Branch { name, .. } => name.clone(),
        Target::PullRequest { pr, .. } => format!("Pull request #{}", pr.id),
        Target::PullRequests { prs } => format!("{} selected", prs.len()),
        Target::Agent { terminal } => format!("Agent {}", terminal.agent.as_deref().or(terminal.name.as_deref()).unwrap_or(&terminal.address)),
        Target::Server { terminal } => format!("Server {}", terminal.name.as_deref().unwrap_or(&terminal.address)),
        Target::Worktree { tree, .. } => format!("Worktree {}", tree.path.file_name().unwrap_or(tree.path.as_os_str()).to_string_lossy()),
        Target::Stash { name, .. } => format!("Stash {name}"),
        Target::Tag { name, .. } => format!("Tag {name}"),
        Target::Repo { repo } => format!("Repository {repo}"),
        Target::Remote { name, .. } => format!("Remote {name}"),
        Target::Commit { sha, .. } => format!("Commit {}", sha.get(..7).unwrap_or(sha)),
        Target::Commits { shas, .. } => format!("{} commits", shas.len()),
        Target::File { path, .. } | Target::CommitFile { path, .. } => path.clone(),
        Target::Hunk(hunk) => hunk.path().to_owned(),
        Target::Resolution(file) => file.path().to_owned(),
        Target::Changes { .. } | Target::ReviewScope { .. } => "Changes".into(),
        Target::Review { record } => record.label.clone(),
        Target::Tickets { .. } | Target::Drop { .. } => "Selection".into(),
    }
}

fn shortcut(action: &dyn Action, window: &Window) -> Option<Kbd> {
    Kbd::binding_for_action(action, Some("Desk"), window)
}

fn copy_shortcut(window: &Window) -> Option<Kbd> {
    let actual = shortcut(&CopyBranchName, window)?;
    // macOS reports the shifted character, but show the physical shortcut.
    if cfg!(target_os = "macos")
        && window
            .highest_precedence_binding_for_action_in_context(&CopyBranchName, KeyContext::parse("Desk").ok()?)
            .and_then(|binding| binding.keystrokes().first().map(|key| key.key() == ">" && key.modifiers().platform))
            == Some(true)
    {
        return Some(Kbd::label("⇧⌘."));
    }
    Some(actual)
}

impl HjDesk {
    fn registry_groups(&self, target: Target, copy: Option<Kbd>, only: Option<&str>) -> Vec<Group> {
        let heading = target_heading(&target);
        let mut groups = Vec::<Group>::new();
        if let Some(session) = &self.session {
            let mut items = action::menu(&target, &self.snapshot.env(&session.config));
            if matches!(target, Target::Agent { .. }) {
                // Keep the registry IDs; show just one palette entry per intent.
                let can_reply = items.iter().any(|item| item.id.starts_with("agent.reply:"));
                items.retain(|item| item.id != "herdr.open" && !(can_reply && item.id == "agent.send"));
            }
            // A stash selector can be reused by another stash while this dialog is open.
            let target = if matches!(target, Target::Stash { .. }) {
                let Ok(bound) = BoundTarget::capture(target, &self.snapshot) else {
                    return vec![Group::disabled("Selection", EMPTY_SELECTION)];
                };
                RegistryTarget::Stash(Rc::new(bound))
            } else {
                RegistryTarget::Current(Rc::new(target))
            };
            let mut section = None;
            for item in items.into_iter().filter(|item| only.is_none_or(|id| item.id == id)) {
                let titled = item.title.map(|title| (item.section, title));
                if groups.is_empty() || section != titled {
                    section = titled;
                    groups.push(Group::new(item.title.map_or_else(|| heading.clone(), |title| format!("{heading} — {title}"))));
                }
                let key = (item.id == "copy.name").then(|| copy.clone()).flatten();
                let run = item.disabled.is_none().then(|| Run::Registry { target: target.clone(), id: item.id.clone() });
                let text = match item.submenu {
                    Some(title) if !item.label.starts_with(title) => format!("{title} › {}", item.label),
                    _ => item.label,
                };
                let haystack = format!("{heading} {text} {}", item.id).to_lowercase();
                groups.last_mut().unwrap().rows.push(Row {
                    text: text.into(),
                    reason: item.disabled.map(Into::into),
                    haystack,
                    run,
                    shortcut: key,
                    checked: false,
                    middle_ellipsis: item.id == "commits.cherry-pick",
                });
            }
        }
        if groups.is_empty() && only.is_none() { vec![Group::disabled("Selection", EMPTY_SELECTION)] } else { groups }
    }

    pub(super) fn open_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if window.has_active_dialog(cx) {
            return;
        }
        let mut groups = Vec::new();
        let mut pending_ticket = None;
        let mut active_repo = self.active_repository().map(|repo| repo.id.clone());
        if self.session.is_some() {
            let target = self
                .changes_action_target(window, cx)
                .or_else(|| self.graph_commit_target())
                .or_else(|| self.detail.selected_target(&self.snapshot, window, cx))
                .or_else(|| self.selected_worktree_target())
                .or_else(|| {
                    let Selection::InRepo { repo, kind: SelectionKind::PullRequest, name } = self.ui.selected.as_ref()? else { return None };
                    let pr = self.snapshot.pull_request(repo, name.parse().ok()?)?.clone();
                    Some(Target::PullRequest { repo: repo.clone(), pr })
                });
            let selection = if let Some(target) = target {
                self.registry_groups(target, None, None)
            } else if let Some(target @ Target::Tickets { .. }) = self.selected_ticket_target() {
                self.registry_groups(target, None, None)
            } else if let Some(selection @ Selection::TicketRow { .. }) = self.ui.selected.clone() {
                match self.selected_ticket_actions(window, cx) {
                    TicketActions::None => vec![Group::disabled("Selection", EMPTY_SELECTION)],
                    TicketActions::Loading => {
                        let heading = selection.ticket_ref().expect("the selected row").0.to_string();
                        pending_ticket = Some(selection);
                        vec![Group::disabled(heading, LOADING)]
                    }
                    TicketActions::Ready(target) => self.registry_groups(target, None, None),
                }
            } else if let Some(target) =
                self.work.selected_row().and_then(|row| model::target(row, &self.snapshot)).or_else(|| self.ui.selected.as_ref()?.branch_target(&self.snapshot))
            {
                if matches!(&target, Target::Repo { repo } if active_repo.as_ref() == Some(repo)) {
                    active_repo = None;
                }
                self.registry_groups(target, copy_shortcut(window), None)
            } else {
                vec![Group::disabled("Selection", EMPTY_SELECTION)]
            };
            groups.extend(selection);
            if let Some(target) = self.checked_pr_target() {
                groups.extend(self.registry_groups(target, None, None));
            }
            for image in self.detail.images.targets() {
                groups.extend(self.registry_groups(image, None, None));
            }
            // The work item menu describes the branch; commit acts on its worktree.
            if let Some(target) = self.detail.commit_target() {
                groups.extend(self.registry_groups(target, None, Some(COMMIT)));
            }
        }
        let has_settings = self.config_path.is_some();
        let mut desk = Group::new("Desk");
        for (label, run, action, reason) in [
            ("Refresh", Run::Refresh, &Refresh as &dyn Action, None),
            ("Focus filter", Run::Filter, &FocusFilter, None),
            ("Open Needs You", Run::NeedsYou, &OpenNeedsYou, None),
            ("Toggle activity log", Run::Activity, &ToggleActivity, None),
            ("Open settings", Run::Settings { section: Section::Commit, desk: None }, &OpenSettings, (!has_settings).then_some("settings file not loaded")),
        ] {
            desk.row(label, "", reason.is_none().then_some(run), shortcut(action, window), false, reason);
        }
        groups.push(desk);
        // Keep Refresh first when nothing is selected, without hiding repository commands.
        if let Some(repo) = active_repo {
            groups.extend(self.registry_groups(Target::Repo { repo }, None, None));
        }
        let desks = self.session.as_ref().map_or(&[][..], |session| session.config.desks.as_slice());
        let active_desk = self.desk();
        if let Some(active) = active_desk.and_then(|active| desks.iter().position(|desk| desk.name == active.name)) {
            let mut tabs = Group::new("Desk tab");
            for (index, desk) in desks.iter().enumerate() {
                let key = if index == active {
                    None
                } else if index == (active + 1) % desks.len() {
                    if cfg!(target_os = "macos") { Some(Kbd::label("⇧⌘]")) } else { shortcut(&NextDesk, window) }
                } else if (index + 1) % desks.len() == active {
                    if cfg!(target_os = "macos") { Some(Kbd::label("⇧⌘[")) } else { shortcut(&PreviousDesk, window) }
                } else {
                    None
                };
                tabs.row(desk.name.clone(), "switch", Some(Run::Desk(desk.name.clone())), key, index == active, None);
            }
            groups.push(tabs);
        }
        if has_settings {
            let mut settings = Group::new("Settings");
            for desk in desks {
                settings.settings_row(Section::Connections, Some(&desk.name));
            }
            if let Some(desk) = active_desk {
                for section in [Section::Views, Section::Automation] {
                    settings.settings_row(section, Some(&desk.name));
                }
            }
            for section in Section::ALL.into_iter().filter(|section| !section.scoped()) {
                settings.settings_row(section, None);
            }
            groups.push(settings);
        }
        if let Some(desk) = active_desk {
            let active = self.ticket_view();
            let mut views = Group::new("Ticket view");
            for (index, view) in desk.views.iter().enumerate() {
                views.row(view.name.clone(), "", Some(Run::View(index)), None, active.is_some_and(|active| active.id == view.id), None);
            }
            if !views.rows.is_empty() {
                groups.push(views);
            }
            if let Some(active) = active {
                let mut grouping = Group::new("Group tickets by");
                for (by, _, label) in GROUPS {
                    grouping.row(label, "", Some(Run::Group(by)), None, active.group_by == by, None);
                }
                groups.push(grouping);
            }
        }

        let owner = cx.entity().downgrade();
        let state = cx.new(|cx| CommandState::new(window, cx));
        let view = cx.new(|_| Palette { owner, state: state.clone(), visible: Rc::new(groups.clone()), groups, query: String::new(), reset_highlight: false });
        self.palette = Some(PaletteHandle { view: view.downgrade(), pending_ticket });
        window.open_dialog(cx, move |dialog, _, _| {
            dialog.close_button(false).p_0().w(px(560.)).margin_top(px(96.)).overlay_closable(true).entrance(DialogEntrance::None).child(view.clone())
        });
        state.update(cx, |state, cx| state.focus(window, cx));
    }

    pub(super) fn refresh_palette(&mut self, target: Target, problem: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        if !window.has_active_dialog(cx) {
            self.palette = None;
            return;
        }
        let Some(palette) = self.palette.as_mut() else {
            return;
        };
        if !matches!(&target, Target::Ticket { ticket, .. } if Some(&Selection::from_ticket(ticket)) == palette.pending_ticket.as_ref()) {
            return;
        }
        palette.pending_ticket = None;
        if let Some(view) = palette.view.upgrade() {
            let groups = self.registry_groups(target, None, None);
            view.update(cx, |view, cx| {
                // Replace just the Loading group; Desk actions keep their order.
                view.groups.splice(..1, groups);
                view.filter_visible();
                view.reset_highlight = true;
                cx.notify();
            });
            if let Some(problem) = problem {
                self.action_error(problem, window, cx);
            }
        }
    }
}

struct Palette {
    owner: WeakEntity<HjDesk>,
    state: Entity<CommandState>,
    groups: Vec<Group>,
    visible: Rc<Vec<Group>>,
    query: String,
    reset_highlight: bool,
}

impl Palette {
    fn filter_visible(&mut self) {
        let words: Vec<_> = self.query.split_whitespace().collect();
        // The kit hides empty headings but keeps section indices for action callbacks.
        self.visible = Rc::new(
            self.groups
                .iter()
                .map(|group| Group {
                    title: group.title.clone(),
                    rows: group.rows.iter().filter(|row| words.iter().all(|word| row.haystack.contains(word))).cloned().collect(),
                })
                .collect(),
        );
    }
}

impl Render for Palette {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let visible = self.visible.clone();
        let rendered = visible.clone();
        let owner = self.owner.clone();
        let menu = cx.entity().downgrade();
        let command = Command::new(&self.state)
            .bordered(false)
            .rounded(cx.theme().radius_lg)
            .filterable(false)
            .max_h(px(352.))
            .placeholder("Search actions…")
            .empty(|_, _, cx| {
                div()
                    .id("desk-palette-empty")
                    .test_support()
                    .role(Role::Label)
                    .aria_label(EMPTY)
                    .py_6()
                    .text_center()
                    .text_size(UI_FONT)
                    .text_color(cx.theme().muted_foreground)
                    .child(EMPTY)
            })
            .footer(|_, _, cx| {
                h_flex()
                    .id("desk-palette-hint")
                    .test_support()
                    .h_7()
                    .px_3()
                    .gap_3()
                    .border_t_1()
                    .border_color(cx.theme().border)
                    .text_size(ROW_META_FONT)
                    .text_color(cx.theme().muted_foreground)
                    .children([("↑↓", "move"), ("↵", "run"), ("esc", "close")].map(|(key, word)| h_flex().gap_1().child(Kbd::label(key)).child(word)))
            })
            .on_query({
                let menu = menu.clone();
                move |query, _, cx| {
                    let _ = menu.update(cx, |view, cx| {
                        view.query = query.to_lowercase();
                        view.filter_visible();
                        view.reset_highlight = true;
                        cx.notify();
                    });
                }
            })
            .on_confirm(move |index, window, cx| {
                let Some(view) = menu.upgrade() else { return };
                if !Rc::ptr_eq(&view.read(cx).visible, &rendered) {
                    return;
                }
                let Some(run) = rendered.get(index.section).and_then(|group| group.rows.get(index.row)).and_then(|row| row.run.clone()) else {
                    return;
                };
                window.close_dialog(cx);
                let owner = owner.clone();
                window.defer(cx, move |window, cx| {
                    let _ = owner.update(cx, |desk, cx| run.invoke(desk, window, cx));
                });
            });
        let command = visible
            .iter()
            .fold(command, |command, group| command.group(CommandGroup::new().label(group.title.clone()).items(group.rows.iter().map(Row::item))));
        // Install the filtered model before selecting against its index paths.
        let command = command.render(window, cx).into_any_element();
        if std::mem::take(&mut self.reset_highlight) {
            let first = visible
                .iter()
                .enumerate()
                .find_map(|(section, group)| group.rows.iter().position(|row| row.run.is_some()).map(|row| IndexPath::new(row).section(section)));
            self.state.update(cx, |state, cx| state.set_selected_index(first, window, cx));
        }
        div().id("desk-palette").accessibility_id("desk-palette").test_support().role(Role::Group).aria_label("Command palette").child(command)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::demo::{MAIL, PAY, SHOP};
    use crate::tests::{open_demo, wait_for_first_snapshot};
    use gpui_kit::base::test_support::texts;
    use gpui_kit::test::TestWindowExt as _;
    use gpui_kit::{AnyWindowHandle, App, ScrollDelta, TestAppContext, point};
    use hj_desk_core::config::Config;
    use std::time::Duration;

    fn demo(cx: &mut TestAppContext) -> (AnyWindowHandle, Entity<HjDesk>) {
        let (window, desk) = open_demo(cx);
        wait_for_first_snapshot(cx, &desk);
        (window, desk)
    }

    fn frame<R>(cx: &mut TestAppContext, handle: AnyWindowHandle, f: impl FnOnce(&mut Window, &mut App) -> R) -> R {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            f(window, cx)
        })
        .unwrap()
    }

    fn open(cx: &mut TestAppContext, handle: AnyWindowHandle) {
        frame(cx, handle, |window, cx| window.press("cmd-k", cx));
        frame(cx, handle, |window, _| {
            window.find("desk-palette");
        });
    }

    fn open_on_branch(cx: &mut TestAppContext, handle: AnyWindowHandle) {
        frame(cx, handle, |window, cx| window.click(format!("work-item-shop-{MAIL}"), cx));
        cx.run_until_parked();
        open(cx, handle);
    }

    fn query(cx: &mut TestAppContext, handle: AnyWindowHandle, query: &str) {
        frame(cx, handle, |window, cx| window.input(query, cx));
    }

    fn choose(cx: &mut TestAppContext, handle: AnyWindowHandle, label: &str) {
        frame(cx, handle, |window, cx| {
            let mut palette = window.within("desk-palette");
            let row = palette.find_by_label(label);
            palette.click(row.path().last().unwrap().clone(), cx);
        });
        cx.run_until_parked();
    }

    fn view(desk: &Entity<HjDesk>, cx: &App) -> Entity<Palette> {
        desk.read(cx).palette.as_ref().unwrap().view.upgrade().expect("palette stays open")
    }

    #[gpui_kit::test]
    fn global_actions_opens_the_ticket_for_a_selected_unchecked_pull_request(cx: &mut TestAppContext) {
        let (handle, _) = demo(cx);
        frame(cx, handle, |window, cx| window.click("pr-shop-7", cx));
        cx.run_until_parked();
        frame(cx, handle, |window, cx| {
            assert_eq!(window.find("pr-shop-7").selected(), Some(true));
            assert_eq!(window.find("work-pr-check-shop-7").checked(), Some(false));
            window.click("toolbar-actions", cx);
        });
        query(cx, handle, "View Ticket");
        choose(cx, handle, "View Ticket (ABC-140)");
        frame(cx, handle, |window, _| {
            assert!(window.try_find("desk-palette").is_none());
            assert_eq!(window.find("detail-title").label(), Some("ABC-140"));
            window.find("detail-ticket-title");
        });
    }

    #[gpui_kit::test]
    fn t1_1_registry_rows_and_group_order(cx: &mut TestAppContext) {
        let (handle, desk) = demo(cx);
        open_on_branch(cx, handle);
        let registry = cx.read(|cx| {
            let desk = desk.read(cx);
            let target = model::target(desk.work.selected_row().unwrap(), &desk.snapshot).unwrap();
            action::menu(&target, &desk.snapshot.env(&desk.session.as_ref().unwrap().config))
        });
        frame(cx, handle, |window, cx| {
            let palette = view(&desk, cx);
            let groups = palette.read(cx).groups.clone();
            let titles: Vec<_> = groups.iter().map(|group| group.title.as_ref()).collect();
            assert_eq!(titles[3..], ["Changes", "Desk", "Repository shop", "Desk tab", "Settings", "Ticket view", "Group tickets by"]);
            let selected: Vec<_> = groups[..3]
                .iter()
                .enumerate()
                .flat_map(|(section, group)| group.rows.iter().enumerate().map(move |(row, entry)| (IndexPath::new(row).section(section), entry)))
                .collect();
            assert_eq!(selected.len(), registry.len());
            for ((_, row), item) in selected.iter().zip(&registry) {
                match &row.run {
                    Some(Run::Registry { id, .. }) => assert_eq!(id, &item.id),
                    None => assert!(item.disabled.is_some()),
                    _ => panic!("non-registry command in the selection"),
                }
            }
            let mut seen = vec![false; registry.len()];
            for _ in 0..=registry.len().div_ceil(5) {
                for (ix, ((path, _), item)) in selected.iter().zip(&registry).enumerate() {
                    if let Some(row) = window.within("desk-palette").try_find(*path) {
                        let mut label = match item.submenu {
                            Some("Copy") | None => item.label.clone(),
                            Some(prefix) => format!("{prefix} › {}", item.label),
                        };
                        if let Some(reason) = &item.disabled {
                            label = format!("{label} ({reason})");
                        }
                        assert_eq!(row.label(), Some(label.as_str()));
                        assert_eq!(row.disabled() == Some(true), item.disabled.is_some());
                        seen[ix] = true;
                    }
                }
                if seen.iter().all(|seen| *seen) {
                    break;
                }
                window.scroll("desk-palette", ScrollDelta::Pixels(point(px(0.), px(-160.))), cx);
            }
            assert!(seen.iter().all(|seen| *seen), "not all registry rows rendered as the list scrolled: {seen:?}");
        });
    }

    #[gpui_kit::test]
    fn the_palette_leads_with_agent_and_workspace_for_a_work_item(cx: &mut TestAppContext) {
        let (handle, desk) = demo(cx);
        open_on_branch(cx, handle);
        frame(cx, handle, |window, cx| {
            let palette = view(&desk, cx);
            let groups = &palette.read(cx).groups;
            assert!(groups[0].title.ends_with(" — Agent & Workspace"));
            let expected = ["Go to agent (pi, blocked)", "Ask agent… (blocked: reply in Herdr)", "Start with Agent…"];
            for (index, label) in expected.into_iter().enumerate() {
                let row = window.within("desk-palette").find(IndexPath::new(index));
                assert_eq!(row.label(), Some(label));
                window.within("desk-palette").within(row.path().last().unwrap().clone()).find("desk-palette-row-text");
            }
            let ask = window.within("desk-palette").find(IndexPath::new(1));
            assert_eq!(ask.disabled(), Some(true));
            let mut scope = window.within("desk-palette");
            let row = scope.within(IndexPath::new(1));
            let label = row.find("desk-palette-row-text").bounds();
            let reason = row.find("desk-palette-row-reason").bounds();
            assert!(label.right() < reason.left());
            assert!(reason.size.width <= px(240.));
            let git = groups.iter().position(|group| group.title.ends_with(" — Git")).unwrap();
            assert!(
                !groups[..git].iter().flat_map(|group| &group.rows).any(|row| ["Pull", "Push", "Force push"].iter().any(|prefix| row.text.starts_with(prefix)))
            );
            let destructive = groups.iter().find(|group| group.title.ends_with(" — Destructive")).unwrap();
            assert_eq!(destructive.rows[0].text.as_ref(), "Force push (with lease)");
        });
        query(cx, handle, "reply in herdr");
        frame(cx, handle, |window, _| {
            window.find("desk-palette-empty");
        });
    }

    #[gpui_kit::test]
    fn the_agent_palette_offers_one_action_per_intent(cx: &mut TestAppContext) {
        let (_, desk) = demo(cx);
        cx.read(|cx| {
            let desk = desk.read(cx);
            let mut terminal = desk.snapshot.terminals.iter().find(|terminal| terminal.is_agent()).unwrap().clone();
            for (status, label) in [("blocked", "Reply in one line…"), ("done", "Reply in one line…"), ("working", "Send a message…")] {
                terminal.status = Some(status.into());
                let groups = desk.registry_groups(Target::Agent { terminal: terminal.clone() }, None, None);
                let labels: Vec<_> = groups.iter().flat_map(|group| group.rows.iter().map(|row| row.text.as_ref())).collect();
                assert_eq!(labels[..2], ["Go to agent in Herdr", label]);
                assert!(!labels.contains(&"Open in Herdr"));
                assert_eq!(labels.contains(&"Send a message…"), status == "working");
                assert_eq!(labels.contains(&"Reply in one line…"), status != "working");
            }
        });
    }

    #[gpui_kit::test]
    fn focused_file_and_commit_take_precedence_over_the_work_item(cx: &mut TestAppContext) {
        let (handle, desk) = demo(cx);
        frame(cx, handle, |window, cx| window.click(format!("work-item-shop-{MAIL}"), cx));
        cx.run_until_parked();
        frame(cx, handle, |window, cx| window.click("detail-unstaged-README.md", cx));
        open(cx, handle);
        query(cx, handle, "file.stage");
        frame(cx, handle, |window, cx| {
            assert_eq!(view(&desk, cx).read(cx).groups[0].title.as_ref(), "README.md");
            window.within("desk-palette").find_by_label("Stage file");
            window.press("escape", cx);
            window.press("escape", cx);
        });
        let sha = cx.read(|cx| desk.read(cx).snapshot.item("shop", MAIL).unwrap().local.as_ref().unwrap().sha.clone());
        frame(cx, handle, |window, cx| window.click(format!("detail-commit-{sha}"), cx));
        open(cx, handle);
        frame(cx, handle, |_, cx| {
            let palette = view(&desk, cx);
            let group = &palette.read(cx).groups[0];
            assert_eq!(group.title.as_ref(), format!("Commit {}", &sha[..7]));
            assert!(group.rows.iter().any(|row| matches!(&row.run,
                Some(Run::Registry { target: RegistryTarget::Current(target), .. }) if matches!(&**target, Target::Commit { sha: actual, .. } if actual == &sha))));
        });
    }

    #[gpui_kit::test]
    fn palette_rows_have_the_same_height_with_and_without_shortcuts(cx: &mut TestAppContext) {
        let (handle, _) = demo(cx);
        open_on_branch(cx, handle);
        query(cx, handle, "copy");
        frame(cx, handle, |window, _| {
            let mut palette = window.within("desk-palette");
            let left = palette.find("desk-palette-hint").bounds().left();
            let paths = palette.find_all_by_label("Copy path");
            assert_eq!(paths.len(), 2, "Copy path is offered for both the selection and the Active Repository");
            for row in paths.into_iter().chain([palette.find_by_label("Copy branch name")]) {
                let text = palette.within(row.path().last().unwrap().clone()).find("desk-palette-row-text");
                assert_eq!(row.bounds().size.height, px(32.));
                assert_eq!(text.bounds().left() - left, px(12.));
            }
        });
    }

    #[gpui_kit::test]
    fn t1_2_search_matches_multiple_words_and_shows_the_binding(cx: &mut TestAppContext) {
        let (handle, _) = demo(cx);
        open_on_branch(cx, handle);
        query(cx, handle, "CoPy NaMe");
        frame(cx, handle, |window, _| {
            let palette = window.within("desk-palette");
            let row = palette.find_by_label("Copy branch name");
            assert_eq!(row.selected(), Some(true));
            assert!(palette.try_find_by_label("Refresh").is_none());
            let hint = if cfg!(target_os = "macos") { "⇧⌘." } else { "Win+>" };
            assert!(texts(window).iter().any(|text| text.visible() && text.path().starts_with(row.path()) && text.text() == hint));
        });
    }

    #[gpui_kit::test]
    fn t1_15_filter_highlights_the_first_enabled_row_in_the_new_model(cx: &mut TestAppContext) {
        let (handle, _) = demo(cx);
        open_on_branch(cx, handle);
        // Paste in one edit so the highlight must move to the surviving group
        // instead of holding its old selection index.
        frame(cx, handle, |window, cx| {
            cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string("copy branch".into()));
            window.press("cmd-v", cx);
        });
        frame(cx, handle, |window, _| {
            let rows = window.within("desk-palette").find_all_by_role(Role::ListBoxOption);
            assert!(rows.len() > 1, "the query must leave multiple rows to exercise the index reset");
            let highlighted: Vec<_> = rows.iter().filter(|row| row.selected() == Some(true)).filter_map(|row| row.label()).collect();
            assert_eq!(highlighted, ["Copy branch name"]);
        });
    }

    #[gpui_kit::test]
    fn t1_3_confirm_runs_the_existing_copy_action(cx: &mut TestAppContext) {
        let (handle, desk) = demo(cx);
        open_on_branch(cx, handle);
        query(cx, handle, "copy.name");
        frame(cx, handle, |window, cx| window.press("enter", cx));
        cx.run_until_parked();
        frame(cx, handle, |window, cx| {
            assert!(!window.has_active_dialog(cx));
            assert!(window.try_find("desk-palette").is_none());
            let request = desk.read(cx).menus.last_request.as_ref().unwrap();
            assert_eq!(request.id, "copy.name");
            assert!(matches!(&request.target, Target::Branch { repo, name, .. } if repo == "shop" && name == MAIL));
        });
    }

    #[gpui_kit::test]
    fn t1_4_registry_form_replaces_the_palette(cx: &mut TestAppContext) {
        let (handle, desk) = demo(cx);
        open_on_branch(cx, handle);
        query(cx, handle, "rename");
        choose(cx, handle, "Branch settings › Rename…");
        frame(cx, handle, |window, cx| {
            assert!(window.try_find("desk-palette").is_none());
            assert_eq!(window.find("menu-field-name").value(), Some(MAIL));
            let request = desk.read(cx).menus.last_request.as_ref().unwrap();
            assert_eq!(request.id, "branch.rename");
            assert!(request.answers.is_none());
            window.click("menu-form-cancel", cx);
        });
        frame(cx, handle, |window, cx| assert!(!window.has_active_dialog(cx)));
    }

    #[gpui_kit::test]
    fn palette_shows_active_repository_commands_without_a_repository_selection(cx: &mut TestAppContext) {
        let (handle, desk) = demo(cx);
        let names = |cx: &App| {
            let view = view(&desk, cx);
            let groups = &view.read(cx).groups;
            let group = groups.iter().find(|group| group.title.as_ref() == "Repository shop").expect("Active Repository group");
            assert_eq!(groups.iter().filter(|group| group.title.as_ref() == "Repository shop").count(), 1);
            let desk = desk.read(cx);
            let target = Target::Repo { repo: "shop".into() };
            let menu = action::menu(&target, &desk.snapshot.env(&desk.session.as_ref().unwrap().config));
            assert_eq!(group.rows.len(), menu.len());
            for (row, item) in group.rows.iter().zip(&menu) {
                assert_eq!(row.reason.as_deref(), item.disabled.as_deref());
                if let Some(Run::Registry { target: RegistryTarget::Current(target), id }) = &row.run {
                    assert!(matches!(target.as_ref(), Target::Repo { repo } if repo == "shop"));
                    assert_eq!(id, &item.id);
                } else {
                    assert!(item.disabled.is_some(), "{}", item.id);
                }
            }
        };
        open(cx, handle);
        frame(cx, handle, |window, cx| {
            names(cx);
            window.press("escape", cx);
        });
        frame(cx, handle, |window, cx| window.click("tickets-row-ABC-134", cx));
        cx.run_until_parked();
        open(cx, handle);
        frame(cx, handle, |_, cx| names(cx));
        query(cx, handle, "fetch all remotes");
        frame(cx, handle, |window, _| {
            let palette = window.within("desk-palette");
            assert!(palette.find_by_label("Fetch all remotes").disabled() != Some(true));
        });
    }

    #[gpui_kit::test]
    fn t1_5_without_selection_refresh_is_highlighted(cx: &mut TestAppContext) {
        let (handle, _) = demo(cx);
        open(cx, handle);
        frame(cx, handle, |window, _| {
            let palette = window.within("desk-palette");
            assert_eq!(palette.find_by_label(EMPTY_SELECTION).disabled(), Some(true));
            assert_eq!(palette.find_by_label("Refresh").selected(), Some(true));
        });
    }

    #[gpui_kit::test]
    fn t1_6_an_empty_query_result_cannot_be_confirmed(cx: &mut TestAppContext) {
        let (handle, desk) = demo(cx);
        open(cx, handle);
        query(cx, handle, "zzz");
        frame(cx, handle, |window, cx| {
            assert_eq!(window.find("desk-palette-empty").label(), Some(EMPTY));
            window.press("enter", cx);
        });
        frame(cx, handle, |window, cx| {
            window.find("desk-palette");
            assert!(desk.read(cx).menus.last_request.is_none());
        });
    }

    #[gpui_kit::test]
    fn palette_switches_desk_and_limits_views_to_it(cx: &mut TestAppContext) {
        let (handle, desk) = demo(cx);
        open(cx, handle);
        frame(cx, handle, |_, cx| {
            let view = view(&desk, cx);
            let tabs = view.read(cx).groups.iter().find(|group| group.title.as_ref() == "Desk tab").unwrap();
            assert_eq!(tabs.rows.iter().map(|row| (row.text.as_ref(), row.checked)).collect::<Vec<_>>(), [(SHOP, true), (PAY, false)]);
            assert!(tabs.rows[0].shortcut.is_none());
            assert!(tabs.rows[1].shortcut.is_some());
        });
        query(cx, handle, "pay");
        frame(cx, handle, |window, cx| {
            let row = window.within("desk-palette").find_by_label(PAY);
            assert_eq!(row.selected(), Some(true));
            if cfg!(target_os = "macos") {
                assert!(texts(window).iter().any(|text| text.visible() && text.path().starts_with(row.path()) && text.text() == "⇧⌘]"));
            }
            window.press("enter", cx);
        });
        cx.run_until_parked();
        frame(cx, handle, |window, cx| {
            assert!(window.try_find("desk-palette").is_none());
            assert_eq!(desk.read(cx).desk().unwrap().name, PAY);
            assert_eq!(window.within("desk-tabs").find_by_label(PAY).selected(), Some(true));
            assert_eq!(window.within("tickets-views").find_by_label("Payments").selected(), Some(true));
        });
        open(cx, handle);
        // Sprint remains a grouping option in Pay; it is not a ticket view there.
        query(cx, handle, "ticket view sprint");
        frame(cx, handle, |window, _| assert!(window.within("desk-palette").try_find_by_label("Sprint").is_none()));
    }

    #[gpui_kit::test]
    fn palette_opens_connections_for_another_desk_without_switching_tabs(cx: &mut TestAppContext) {
        let (handle, desk) = demo(cx);
        open(cx, handle);
        query(cx, handle, "connections");
        frame(cx, handle, |window, _| {
            let rows = window.within("desk-palette").find_all_by_role(Role::ListBoxOption);
            assert_eq!(rows.iter().filter_map(|row| row.label()).collect::<Vec<_>>(), ["Settings: Shop · Connections", "Settings: Pay · Connections"]);
        });
        frame(cx, handle, |window, cx| {
            window.press("down", cx);
            assert_eq!(window.within("desk-palette").find_by_label("Settings: Pay · Connections").selected(), Some(true));
            window.press("enter", cx);
        });
        cx.run_until_parked();
        frame(cx, handle, |window, cx| {
            assert!(window.try_find("desk-palette").is_none());
            assert_eq!(window.find("settings-nav-connections").selected(), Some(true));
            assert_eq!(window.find("settings-desk").value(), Some(PAY));
            assert_eq!(desk.read(cx).desk().unwrap().name, SHOP);
        });
    }

    #[gpui_kit::test]
    fn selected_ticket_status_uses_the_registry_choice(cx: &mut TestAppContext) {
        let (handle, _) = demo(cx);
        frame(cx, handle, |window, cx| {
            window.click("tickets-row-ABC-134", cx);
            window.click_with_modifiers("tickets-row-ABC-135", gpui_kit::Modifiers { platform: true, ..Default::default() }, cx);
        });
        open(cx, handle);
        query(cx, handle, "move all to status");
        frame(cx, handle, |window, _| {
            assert_ne!(window.within("desk-palette").find_by_label("Move all to status…").disabled(), Some(true));
        });
    }

    #[gpui_kit::test]
    fn commit_search_distinguishes_the_action_from_settings(cx: &mut TestAppContext) {
        let (handle, desk) = demo(cx);
        open_on_branch(cx, handle);
        query(cx, handle, "commit");
        frame(cx, handle, |window, _| {
            let palette = window.within("desk-palette");
            assert_ne!(palette.find_by_label("Commit…").disabled(), Some(true));
            palette.find_by_label("Settings: Commit message");
            assert!(palette.try_find_by_label("Commit").is_none());
        });
        choose(cx, handle, "Commit…");
        frame(cx, handle, |window, cx| {
            window.find("menu-field-message");
            let request = desk.read(cx).menus.last_request.as_ref().unwrap();
            assert_eq!(request.id, COMMIT);
            assert!(matches!(&request.target, Target::Changes { dir } if dir.ends_with("feature-abc-136-password-reset-mail")));
        });
    }

    #[gpui_kit::test]
    fn t1_7_opens_settings_on_the_automation_section(cx: &mut TestAppContext) {
        let (handle, _) = demo(cx);
        open(cx, handle);
        query(cx, handle, "settings auto");
        choose(cx, handle, "Settings: Shop · Automation");
        frame(cx, handle, |window, _| {
            assert!(window.try_find("desk-palette").is_none());
            window.find("settings-automation-on-start");
        });
    }

    #[gpui_kit::test]
    fn t1_8_switches_views_saves_grouping_and_checks_both(cx: &mut TestAppContext) {
        let (handle, desk) = demo(cx);
        open(cx, handle);
        query(cx, handle, "ticket view sprint");
        choose(cx, handle, "Sprint");
        frame(cx, handle, |window, _| assert_eq!(window.within("tickets-views").find_by_label("Sprint").selected(), Some(true)));
        open(cx, handle);
        query(cx, handle, "group project");
        choose(cx, handle, "Project");
        let path = cx.read(|cx| desk.read(cx).config_path.clone().unwrap());
        assert_eq!(Config::load(&path).unwrap().desk(SHOP).unwrap().views.iter().find(|view| view.id == "sprint").unwrap().group_by, GroupBy::Project);
        cx.executor().advance_clock(Duration::from_secs(1));
        cx.run_until_parked();
        open(cx, handle);
        frame(cx, handle, |_, cx| {
            let view = view(&desk, cx);
            // The kit's `checked` mark is visual only; verify the values passed to it.
            let checked: Vec<_> = view
                .read(cx)
                .groups
                .iter()
                .flat_map(|group| group.rows.iter().filter(|row| row.checked).map(|row| (group.title.as_ref(), row.text.as_ref())))
                .collect();
            assert_eq!(checked, [("Desk tab", SHOP), ("Ticket view", "Sprint"), ("Group tickets by", "Project")]);
        });
    }

    #[gpui_kit::test]
    fn t1_9_escape_clears_then_closes_and_restores_focus(cx: &mut TestAppContext) {
        let (handle, desk) = demo(cx);
        let previous = frame(cx, handle, |window, cx| {
            window.click(format!("work-item-shop-{MAIL}"), cx);
            window.focused(cx).unwrap()
        });
        open(cx, handle);
        query(cx, handle, "zzz");
        frame(cx, handle, |window, cx| window.press("escape", cx));
        frame(cx, handle, |window, cx| {
            window.find("desk-palette");
            let view = view(&desk, cx);
            assert!(view.read(cx).state.read(cx).query(cx).is_empty());
            window.press("escape", cx);
        });
        frame(cx, handle, |window, cx| {
            assert!(window.try_find("desk-palette").is_none());
            assert_eq!(window.focused(cx), Some(previous));
        });
    }

    #[gpui_kit::test]
    fn t1_10_ticket_transitions_replace_loading_without_reopening(cx: &mut TestAppContext) {
        let (handle, desk) = demo(cx);
        frame(cx, handle, |window, cx| {
            window.click("tickets-row-ABC-134", cx);
            window.press("cmd-k", cx);
            window.render_frame(cx);
            assert_eq!(window.within("desk-palette").find_by_label(LOADING).disabled(), Some(true));
        });
        query(cx, handle, "status");
        let before = cx.read(|cx| view(&desk, cx)).downgrade();
        cx.run_until_parked();
        frame(cx, handle, |window, cx| {
            assert!(before.upgrade().is_some_and(|old| old == view(&desk, cx)));
            let view = view(&desk, cx);
            assert_eq!(view.read(cx).state.read(cx).query(cx).as_ref(), "status");
            let palette = window.within("desk-palette");
            assert!(palette.try_find_by_label(LOADING).is_none());
            palette.find_by_label("Status › Move to 진행 중");
        });
    }

    #[gpui_kit::test]
    fn confirming_a_stash_action_rejects_a_reused_selector(cx: &mut TestAppContext) {
        let (handle, desk) = crate::tests::open_demo_with_refs_visible(cx);
        wait_for_first_snapshot(cx, &desk);
        let sha = cx.read(|cx| desk.read(cx).snapshot.repos.iter().find(|repo| repo.id == "shop").unwrap().stashes[0].sha.clone());
        frame(cx, handle, |window, cx| {
            window.scroll("work-list", ScrollDelta::Pixels(point(px(0.), px(-160.))), cx);
            window.render_frame(cx);
            window.click(format!("work-stash-shop-{sha}"), cx);
        });
        cx.run_until_parked();
        open(cx, handle);
        frame(cx, handle, |_, cx| {
            desk.update(cx, |desk, _| {
                let repo = std::sync::Arc::make_mut(&mut desk.snapshot).repos.iter_mut().find(|repo| repo.id == "shop").unwrap();
                repo.stashes[0].sha = "replacement".into();
            })
        });
        query(cx, handle, "apply stash");
        choose(cx, handle, "Apply stash");
        frame(cx, handle, |window, cx| {
            window.find("menu-action-failed");
            let menus = &desk.read(cx).menus;
            assert!(menus.last_request.is_none());
            assert!(menus.message.as_ref().is_some_and(|message| message.text().contains("stash@{0} changed")));
        });
    }

    #[gpui_kit::test]
    fn needs_you_stays_available_from_the_palette(cx: &mut TestAppContext) {
        let (handle, _) = demo(cx);
        open(cx, handle);
        query(cx, handle, "Open Needs You");
        frame(cx, handle, |window, cx| {
            let palette = window.within("desk-palette");
            assert_ne!(palette.find_by_label("Open Needs You").disabled(), Some(true));
            window.press("enter", cx);
        });
        frame(cx, handle, |window, _| assert!(window.try_find("inbox").is_some()));
    }
}
