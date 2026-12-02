//! Existing Herdr destinations, classified from the installed Snapshot.

use super::{HjDesk, ROW_META_FONT, compact_tag};
use crate::model::Snapshot;
use gpui_kit::component::{
    ActiveTheme as _, h_flex,
    menu::{PopupMenu, PopupMenuItem},
    tag::Tag,
    v_flex,
};
use gpui_kit::{App, IntoElement, ParentElement as _, Styled, Window, div, px};
use hj_desk_core::{
    action,
    config::{Config, Desk},
    herdr::Terminal,
    ticket::{TicketKey, TrackerSource},
    workitem::WorkItem,
};
use std::{collections::BTreeSet, rc::Rc};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Tier {
    Linked,
    Project,
    Other,
}

impl Tier {
    fn label(self) -> &'static str {
        match self {
            Self::Linked => "Linked",
            Self::Project => "This project",
            Self::Other => "Other Herdr",
        }
    }
}

#[derive(Clone)]
pub(super) struct RunningAgent {
    pub(super) terminal: Terminal,
    pub(super) tier: Tier,
}

pub(super) fn name(terminal: &Terminal) -> &str {
    terminal.name.as_deref().filter(|name| !name.is_empty()).or(terminal.agent.as_deref()).unwrap_or(&terminal.address)
}

fn status(terminal: &Terminal) -> (&'static str, Tag) {
    match terminal.status.as_deref() {
        Some("idle") => ("Idle", Tag::secondary()),
        Some("done") => ("Done", Tag::success()),
        Some("working") => ("Working", Tag::info()),
        Some("blocked") => ("Blocked", Tag::warning()),
        _ => ("Unavailable", Tag::danger()),
    }
}

impl RunningAgent {
    pub(super) fn can_send(&self) -> bool {
        action::can_send_to_running_agent(&self.terminal)
    }

    pub(super) fn label(&self) -> String {
        format!("{} · {}", name(&self.terminal), status(&self.terminal).0)
    }

    fn row_label(&self) -> String {
        let t = &self.terminal;
        let folder = t.cwd.as_deref().map_or_else(|| "Unknown folder".into(), |cwd| cwd.to_string_lossy());
        format!("{} · {} · {} · {}", self.label(), t.agent.as_deref().unwrap_or("Agent"), self.tier.label(), folder)
    }

    fn row(&self, cx: &App) -> impl IntoElement + use<> {
        let t = &self.terminal;
        let (state, tag) = status(t);
        let folder = t.cwd.as_ref().map_or_else(
            || "Unknown folder".into(),
            |cwd| {
                let suffix = cwd.components().rev().take(2).collect::<Vec<_>>();
                suffix.into_iter().rev().collect::<std::path::PathBuf>().to_string_lossy().into_owned()
            },
        );
        let folder = div().min_w_0().truncate().text_ellipsis_middle().child(folder);
        let folder = if t.cwd.is_some() { folder.font_family(cx.theme().mono_font_family.clone()) } else { folder };
        h_flex()
            .flex_1()
            .min_w_0()
            .gap_2()
            .child(
                v_flex().flex_1().min_w_0().child(div().truncate().text_ellipsis_middle().child(name(t).to_owned())).child(
                    h_flex()
                        .min_w_0()
                        .gap_1()
                        .text_size(ROW_META_FONT)
                        .text_color(cx.theme().muted_foreground)
                        .child(div().flex_none().child(format!("{} ·", t.agent.as_deref().unwrap_or("Agent"))))
                        .child(folder),
                ),
            )
            .child(compact_tag(tag.outline().child(state)).flex_none())
    }
}

pub(super) fn append_menu(
    mut menu: PopupMenu,
    agents: &[RunningAgent],
    selected: Option<&str>,
    on_select: impl Fn(&str, &mut Window, &mut App) + 'static,
) -> PopupMenu {
    let on_select = Rc::new(on_select);
    menu = menu.min_w(px(300.)).max_w(px(420.)).max_h(px(248.)).scrollable(true);
    let mut last = None;
    for agent in agents {
        if last != Some(agent.tier) {
            menu = menu.label(agent.tier.label());
            last = Some(agent.tier);
        }
        let address = agent.terminal.address.clone();
        let checked = selected == Some(&address);
        let label = agent.row_label();
        let enabled = agent.can_send();
        let agent = agent.clone();
        let on_select = on_select.clone();
        menu = menu.item(
            PopupMenuItem::element(move |_, cx| agent.row(cx))
                .accessibility_label(label)
                .checked(checked)
                .disabled(!enabled)
                .on_click(move |_, window, cx| on_select(&address, window, cx)),
        );
    }
    menu
}

fn classify(snapshot: &Snapshot, desk: &Desk, preferred_repo: impl Fn(&str) -> bool, links: impl Fn(&WorkItem) -> bool) -> Vec<RunningAgent> {
    let linked: BTreeSet<_> = snapshot
        .items
        .iter()
        .filter(|item| desk.repos.contains(&item.repo) && links(item))
        .flat_map(|item| item.agents.iter().map(|agent| agent.address.as_str()))
        .collect();
    let repos: Vec<_> = desk.repos.iter().filter_map(|id| snapshot.repo_env(id)).collect();
    let in_project = repos.iter().any(|repo| preferred_repo(&repo.id));
    let mut seen = BTreeSet::new();
    let mut agents: Vec<_> = snapshot
        .terminals
        .iter()
        .filter(|t| t.is_handoff_agent() && seen.insert(t.address.as_str()))
        .map(|terminal| {
            let tier = if linked.contains(terminal.address.as_str()) {
                Tier::Linked
            } else if repos.iter().any(|repo| {
                (!in_project || preferred_repo(&repo.id))
                    && (terminal.is_in(&repo.path) || repo.worktrees.iter().any(|tree| !tree.prunable && terminal.is_in(&tree.path)))
            }) {
                Tier::Project
            } else {
                Tier::Other
            };
            RunningAgent { terminal: terminal.clone(), tier }
        })
        .collect();
    agents.sort_by_key(|agent| agent.tier);
    agents
}

/// Branches carry keys, not Tracker sources. Do not link across a known source mismatch.
pub(super) fn may_link_ticket(desk: &Desk, key: &TicketKey, source: Option<&TrackerSource>) -> bool {
    source.is_none_or(|source| source.desk == desk.name && desk.project(key.project()).is_none_or(|project| project.tracker == source.id))
}

pub(super) fn for_tickets<'a>(
    snapshot: &Snapshot,
    config: &Config,
    desk: &Desk,
    tickets: impl IntoIterator<Item = (&'a TicketKey, Option<&'a TrackerSource>)>,
) -> Vec<RunningAgent> {
    let keys: BTreeSet<_> = tickets.into_iter().filter_map(|(key, source)| may_link_ticket(desk, key, source).then_some(key)).collect();
    classify(
        snapshot,
        desk,
        |id| config.repo(id).is_some_and(|repo| keys.iter().any(|key| repo.in_project(key.project()))),
        |item| item.tickets.iter().any(|key| keys.contains(key)),
    )
}

pub(super) fn for_pr(snapshot: &Snapshot, desk: &Desk, repo: &str, id: u64, branch: &str) -> Vec<RunningAgent> {
    classify(
        snapshot,
        desk,
        |candidate| candidate == repo,
        |item| item.repo == repo && (item.prs.iter().any(|pr| pr.id == id) || (!branch.is_empty() && item.branch == branch)),
    )
}

pub(super) fn current_target<'a>(snapshot: &'a Snapshot, selected: &Terminal) -> Option<&'a Terminal> {
    snapshot
        .terminals
        .iter()
        .find(|terminal| terminal.address == selected.address && terminal.cwd == selected.cwd && action::can_send_to_running_agent(terminal))
}

impl HjDesk {
    pub(super) fn has_sendable_running_agent(&self) -> bool {
        self.snapshot.terminals.iter().any(action::can_send_to_running_agent)
    }
}

#[cfg(test)]
pub(super) fn fixture_main_agent(desk: &mut HjDesk) -> String {
    let path = desk.snapshot.repo_env("shop").unwrap().path.clone();
    let terminal: Terminal = serde_json::from_value(serde_json::json!({
        "address": "demo-main-agent", "agent": "pi", "cwd": path,
        "state": "live", "status": "idle", "name": "Main checkout agent"
    }))
    .unwrap();
    let label = format!("Main checkout agent · Idle · pi · This project · {}", path.display());
    std::sync::Arc::make_mut(&mut desk.snapshot).terminals.push(terminal);
    label
}

#[cfg(test)]
mod tests;
