//! Agent attention is derived on Herdr and Snapshot events, not while drawing.

#[cfg(test)]
mod tests;

use super::{CHIP_H, DeskButtonLabel, HjDesk, ROW_META_FONT, TicketKey, tabular_numbers};
use crate::model::{RepoData, Snapshot, TicketView};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Sizable as _, StyledExt as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{Input, InputEvent, InputState},
    popover::Popover,
    v_flex,
};
use gpui_kit::{
    Anchor, AnyElement, App, AppContext as _, ClickEvent, Context, Entity, FocusHandle, Focusable as _, InteractiveElement as _, IntoElement, ListAlignment,
    ListSizingBehavior, ListState, ParentElement as _, Role, SharedString, StatefulInteractiveElement as _, Styled as _, Subscription, Task,
    TestSupportExt as _, WeakEntity, Window, div, list, prelude::FluentBuilder as _, px,
};
use hj_desk_core::{
    action::{Answers, Target},
    config::Config,
    forge::{BuildState, PrState, PullRequest},
    git::Worktree,
    herdr::{self, Terminal},
    store,
    ticket::TrackerSource,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
    sync::{Arc, Weak},
};

const SEEN_FILE: &str = "needs-you";
const SEEN_VERSION: u32 = 1;
const CARD_HEIGHT_HINT: f32 = 185.;
const VIEWPORT_HEIGHT: f32 = 512.;

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
struct AgentTurn {
    address: String,
    turn: Option<u64>,
}

impl From<&Terminal> for AgentTurn {
    fn from(agent: &Terminal) -> Self {
        Self { address: agent.address.clone(), turn: agent.turn }
    }
}

#[derive(Clone, Copy, Debug, PartialOrd, Ord, PartialEq, Eq)]
enum Attention {
    Blocked,
    Done,
}

impl Attention {
    fn of(terminal: &Terminal) -> Option<Self> {
        if terminal.state != "live" || terminal.address.contains('/') {
            return None;
        }
        match terminal.status.as_deref() {
            Some("blocked") => Some(Self::Blocked),
            Some("done") => Some(Self::Done),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Counts {
    blocked: usize,
    done: usize,
}

impl Counts {
    fn add(&mut self, attention: Attention) {
        match attention {
            Attention::Blocked => self.blocked += 1,
            Attention::Done => self.done += 1,
        }
    }

    pub(super) fn total(self) -> usize {
        self.blocked + self.done
    }

    pub(super) fn has_blocked(self) -> bool {
        self.blocked > 0
    }

    pub(super) fn label(self, separator: &str) -> String {
        match (self.blocked, self.done) {
            (0, 0) => "nothing waiting".into(),
            (blocked, 0) => format!("{blocked} blocked"),
            (0, done) => format!("{done} done"),
            (blocked, done) => format!("{blocked} blocked{separator}{done} done"),
        }
    }
}

struct Observation {
    turn: Option<u64>,
    kind: Attention,
    entered: u64,
    name: String,
}

struct CardDesk {
    ordinal: usize,
    name: String,
    tracker: Option<TrackerSource>,
}

/// Own the display projection: reconnecting may install a different Snapshot
/// while the inbox is still showing the last successful Herdr observation.
struct Card {
    repo: String,
    branch: String,
    desks: Vec<CardDesk>,
    displayed_desk: usize,
    title: String,
    ticket: Option<TicketKey>,
    worktree: Option<Worktree>,
    merge: Option<u64>,
    kind: Attention,
    agents: Vec<AgentTurn>,
    entered: u64,
}

impl Card {
    fn desk(&self) -> &CardDesk {
        &self.desks[self.displayed_desk]
    }
}

#[derive(Default)]
struct TerminalCard {
    preview: Option<Result<Vec<String>, String>>,
    revision: u64,
    read: Option<Task<()>>,
    sending: bool,
    reply: Option<(Entity<InputState>, Subscription)>,
}

#[derive(Default)]
pub(super) struct NeedsYou {
    pub(super) initialized: bool,
    open: bool,
    focus: Option<FocusHandle>,
    list: Option<ListState>,
    selected: usize,
    active_desk: Option<String>,
    ticket_view: Weak<TicketView>,
    ticket_titles: BTreeMap<TrackerSource, BTreeMap<TicketKey, SharedString>>,
    mergeable_prs: BTreeMap<String, BTreeSet<u64>>,
    #[cfg(test)]
    built_rows: std::cell::Cell<usize>,
    terminal_cards: BTreeMap<AgentTurn, TerminalCard>,
    read_clock: u64,
    read_limit: Option<Arc<smol::lock::Semaphore>>,
    seen_dir: Option<PathBuf>,
    seen: Option<BTreeSet<AgentTurn>>,
    load_seen: Option<Task<()>>,
    save_seen: Option<Task<()>>,
    observation_clock: u64,
    observed: BTreeMap<String, Observation>,
    cards: Vec<Card>,
    counts_by_desk: BTreeMap<String, Counts>,
    counts: Counts,
    outside: Vec<String>,
}

impl NeedsYou {
    pub(super) fn counts(&self) -> Counts {
        self.counts
    }

    pub(super) fn desk_counts(&self, name: &str) -> Counts {
        self.counts_by_desk.get(name).copied().unwrap_or_default()
    }

    /// Only a successful Herdr listing is evidence that a done turn ended.
    fn observe(&mut self, terminals: &[Terminal]) -> bool {
        let mut prior = std::mem::take(&mut self.observed);
        for terminal in terminals {
            let Some(kind) = Attention::of(terminal) else { continue };
            let entered = prior.remove(&terminal.address).filter(|previous| previous.kind == kind && previous.turn == terminal.turn).map_or_else(
                || {
                    self.observation_clock += 1;
                    self.observation_clock
                },
                |previous| previous.entered,
            );
            let name = terminal.agent.as_ref().or(terminal.name.as_ref()).unwrap_or(&terminal.address).clone();
            self.observed.insert(terminal.address.clone(), Observation { turn: terminal.turn, kind, entered, name });
        }
        let seen = self.seen.as_mut().expect("attention starts after loading its seen set");
        let before = seen.len();
        seen.retain(|key| self.observed.get(&key.address).is_some_and(|state| state.kind == Attention::Done && state.turn == key.turn));
        seen.len() != before
    }

    fn derive(&mut self, config: &Config, snapshot: &Snapshot) {
        let Some(seen) = &self.seen else { return };
        let mut desks_by_repo = BTreeMap::<&str, Vec<usize>>::new();
        for (ix, desk) in config.desks.iter().enumerate() {
            for repo in &desk.repos {
                desks_by_repo.entry(repo).or_default().push(ix);
            }
        }
        let mut matched = BTreeSet::new();
        let mut cards = Vec::new();
        for item in &snapshot.items {
            let Some(desks) = desks_by_repo.get(item.repo.as_str()) else { continue };
            let mut blocked = Vec::new();
            let mut done = Vec::new();
            for agent in &item.agents {
                let Some(attention) = self.observed.get(&agent.address) else { continue };
                matched.insert(agent.address.as_str());
                let key = AgentTurn::from(agent);
                match attention.kind {
                    Attention::Blocked => blocked.push((attention.entered, key)),
                    Attention::Done if !seen.contains(&key) => done.push((attention.entered, key)),
                    Attention::Done => {}
                }
            }
            let (kind, mut agents) = if blocked.is_empty() { (Attention::Done, done) } else { (Attention::Blocked, blocked) };
            if agents.is_empty() {
                continue;
            }
            agents.sort_unstable_by_key(|(entered, _)| *entered);
            let ticket = item.tickets.first();
            let title = ticket.map_or_else(
                || item.title(),
                |key| {
                    if item.tickets.len() > 1 { format!("{key} +{}", item.tickets.len() - 1) } else { key.to_string() }
                },
            );
            cards.push(Card {
                repo: item.repo.clone(),
                branch: item.branch.clone(),
                desks: desks
                    .iter()
                    .map(|&ordinal| {
                        let desk = &config.desks[ordinal];
                        let tracker = ticket.and_then(|key| desk.project(key.project())).map(|project| TrackerSource::new(&desk.name, &project.tracker));
                        CardDesk { ordinal, name: desk.name.clone(), tracker }
                    })
                    .collect(),
                displayed_desk: 0,
                title,
                ticket: ticket.cloned(),
                worktree: item.worktree.clone(),
                merge: (kind == Attention::Done).then(|| item.prs.iter().find(|pr| merge_candidate(pr))).flatten().map(|pr| pr.id),
                kind,
                entered: agents[0].0,
                agents: agents.into_iter().map(|(_, agent)| agent).collect(),
            });
        }
        let mut outside: Vec<_> =
            self.observed.iter().filter(|(address, observation)| observation.kind == Attention::Blocked && !matched.contains(address.as_str())).collect();
        outside.sort_unstable_by_key(|(_, observation)| observation.entered);
        self.outside = outside.into_iter().map(|(address, _)| address.clone()).collect();
        sort_cards(&mut cards, self.active_desk.as_deref());
        let order_changed = !self.cards.iter().map(card_key).eq(cards.iter().map(card_key));
        self.cards = cards;
        if order_changed {
            self.reset_list();
        }
        self.recount();
    }

    fn recount(&mut self) {
        self.counts = Counts::default();
        self.counts_by_desk.clear();
        for card in &self.cards {
            self.counts.add(card.kind);
            for desk in &card.desks {
                self.counts_by_desk.entry(desk.name.clone()).or_default().add(card.kind);
            }
        }
    }

    fn reset_list(&mut self) {
        self.selected = self.selected.min(self.cards.len().saturating_sub(1));
        let list = self.list.get_or_insert_with(|| ListState::new(0, ListAlignment::Top, px(CARD_HEIGHT_HINT)));
        list.reset_with_uniform_height(self.cards.len(), px(CARD_HEIGHT_HINT));
        if self.selected != 0 {
            list.scroll_to_reveal_item(self.selected);
        }
    }

    fn set_active_desk(&mut self, next: Option<&str>) {
        if self.active_desk.as_deref() != next {
            self.active_desk = next.map(str::to_owned);
            if !self.cards.is_empty() {
                self.selected = 0;
                sort_cards(&mut self.cards, next);
                self.reset_list();
            }
        }
    }

    pub(super) fn set_ticket_view(&mut self, view: Option<&Arc<TicketView>>) {
        let next = view.map(Arc::downgrade).unwrap_or_default();
        if self.ticket_view.ptr_eq(&next) {
            return;
        }
        self.ticket_view = next;
        self.ticket_titles.clear();
        for ticket in view.into_iter().flat_map(|view| &view.tickets) {
            if let Some(source) = &ticket.source {
                self.ticket_titles.entry(source.clone()).or_default().entry(ticket.key.clone()).or_insert_with(|| ticket.title.clone().into());
            }
        }
    }
}

fn card_key(card: &Card) -> (&str, &str) {
    (&card.repo, &card.branch)
}

fn sort_cards(cards: &mut [Card], active: Option<&str>) {
    for card in &mut *cards {
        card.displayed_desk = card.desks.iter().position(|desk| Some(desk.name.as_str()) == active).unwrap_or(0);
    }
    cards.sort_unstable_by(|a, b| {
        let order = |card: &Card| (card.kind, Some(card.desk().name.as_str()) != active, card.desk().ordinal, card.entered);
        order(a).cmp(&order(b)).then_with(|| card_key(a).cmp(&card_key(b)))
    });
}

fn merge_candidate(pr: &PullRequest) -> bool {
    pr.state == PrState::Open && pr.approvals > 0 && pr.build != Some(BuildState::Failed)
}

fn mergeable_prs(repo: &RepoData) -> impl Iterator<Item = &PullRequest> {
    // A failed PR refresh can retain cached rows, but cannot authorize a merge.
    repo.prs.iter().filter(|pr| repo.pr_error.is_none() && merge_candidate(pr))
}

impl HjDesk {
    pub(super) fn sync_inbox_desk(&mut self) {
        let active = self.desk().map(|desk| desk.name.clone());
        self.inbox.set_active_desk(active.as_deref());
    }

    /// Repo updates can revoke a merge while Herdr is offline. Update the
    /// display index independently of the preserved terminal cards.
    pub(super) fn sync_inbox_merge_eligibility(&mut self) {
        self.inbox.mergeable_prs = self.snapshot.repos.iter().map(|repo| (repo.id.clone(), mergeable_prs(repo).map(|pr| pr.id).collect())).collect();
    }

    pub(super) fn eligible_inbox_pr(&self, repo: &str, id: u64) -> Option<&PullRequest> {
        let session = self.session.as_ref()?;
        if session.backend.forge_write_problem(repo).is_some() {
            return None;
        }
        mergeable_prs(self.snapshot.repos.iter().find(|data| data.id == repo)?).find(|pr| pr.id == id)
    }

    /// A connection error preserves the last known attention until a successful event.
    pub(super) fn sync_needs_you(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(session) = &self.session else { return };
        if self.inbox.seen.is_none() {
            if self.inbox.load_seen.is_none() {
                let dir = session.backend.state_dir.clone();
                self.inbox.seen_dir = Some(dir.clone());
                self.inbox.load_seen = Some(cx.spawn_in(window, async move |desk, cx| {
                    let seen =
                        cx.background_spawn(async move { store::load(&dir, SEEN_FILE, SEEN_VERSION).map_or_else(BTreeSet::new, |file| file.data) }).await;
                    let _ = desk.update_in(cx, |desk, window, cx| {
                        desk.inbox.seen = Some(seen);
                        desk.inbox.load_seen = None;
                        desk.sync_needs_you(window, cx);
                        cx.notify();
                    });
                }));
            }
            return;
        }
        if !self.inbox.initialized || self.snapshot.herdr_error.is_some() {
            return;
        }
        let active = super::chosen_desk(&session.config, self.desk.as_deref()).map(|desk| desk.name.as_str());
        self.inbox.set_active_desk(active);
        let changed = self.inbox.observe(&self.snapshot.terminals);
        self.inbox.derive(&session.config, &self.snapshot);
        if changed {
            self.save_seen_agents(cx);
        }
        self.sync_inbox_terminal_cards(window, cx);
        cx.notify();
    }

    fn save_seen_agents(&mut self, cx: &mut Context<Self>) {
        let (Some(dir), Some(seen)) = (self.inbox.seen_dir.clone(), self.inbox.seen.clone()) else { return };
        let previous = self.inbox.save_seen.take();
        self.inbox.save_seen = Some(cx.spawn(async move |_, cx| {
            if let Some(previous) = previous {
                previous.await;
            }
            cx.background_spawn(async move {
                if let Err(error) = store::save(&dir, SEEN_FILE, SEEN_VERSION, &seen) {
                    eprintln!("Could not save seen Agents: {error}");
                }
            })
            .await;
        }));
    }

    fn mark_agents_seen(&mut self, agents: impl IntoIterator<Item = AgentTurn>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(seen) = &mut self.inbox.seen else { return };
        let mut changed = false;
        for agent in agents {
            if self.inbox.observed.get(&agent.address).is_some_and(|state| state.kind == Attention::Done && state.turn == agent.turn) {
                changed |= seen.insert(agent);
            }
        }
        if !changed {
            return;
        }
        // Mark seen is local and continues to work while Herdr is offline.
        if self.snapshot.herdr_error.is_some() {
            self.inbox.cards.retain_mut(|card| {
                if card.kind == Attention::Done {
                    card.agents.retain(|key| !seen.contains(key));
                }
                !card.agents.is_empty()
            });
            self.inbox.reset_list();
            self.inbox.recount();
        } else {
            self.sync_needs_you(window, cx);
        }
        self.save_seen_agents(cx);
        cx.notify();
    }

    pub(super) fn mark_needs_you_agents_seen(&mut self, terminals: &[Terminal], window: &mut Window, cx: &mut Context<Self>) {
        self.mark_agents_seen(terminals.iter().map(AgentTurn::from), window, cx);
    }

    pub(super) fn mark_inbox_work_seen(&mut self, repo: &str, branch: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(card) = self.inbox.cards.iter().find(|card| card.repo == repo && card.branch == branch && card.kind == Attention::Done) {
            self.mark_agents_seen(card.agents.clone(), window, cx);
        }
    }

    fn sync_inbox_terminal_cards(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let current: BTreeMap<_, _> = self.inbox.cards.iter().map(|card| (card.agents[0].clone(), card.kind)).collect();
        self.inbox.terminal_cards.retain(|key, _| current.contains_key(key));
        for (key, kind) in current {
            let new = !self.inbox.terminal_cards.contains_key(&key);
            let state = self.inbox.terminal_cards.entry(key.clone()).or_default();
            if kind == Attention::Blocked && state.reply.is_none() {
                let placeholder = format!("Reply to {}…", self.inbox_agent_name(&key));
                let input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
                let address = key.clone();
                let subscription = cx.subscribe_in(&input, window, move |desk, _, event: &InputEvent, window, cx| match event {
                    InputEvent::PressEnter { .. } => desk.verify_inbox_reply(&address, window, cx),
                    InputEvent::Change => cx.notify(),
                    _ => {}
                });
                self.inbox.terminal_cards.get_mut(&key).expect("just initialized").reply = Some((input, subscription));
            } else if kind != Attention::Blocked {
                state.reply = None;
                state.sending = false;
            }
            if new {
                self.read_inbox_terminal(key, None, window, cx);
            }
        }
    }

    pub(super) fn refresh_inbox_terminal(&mut self, address: &str, status_event: bool, window: &Window, cx: &mut Context<Self>) {
        let key = self.inbox.terminal_cards.keys().find(|key| key.address == address).cloned();
        if let Some(key) = key {
            if status_event && let Some(state) = self.inbox.terminal_cards.get_mut(&key) {
                state.sending = false;
            }
            self.read_inbox_terminal(key, None, window, cx);
        }
    }

    pub(super) fn pause_inbox_reads(&mut self) {
        for state in self.inbox.terminal_cards.values_mut() {
            state.read = None;
            state.sending = false;
        }
    }

    pub(super) fn refresh_inbox_screens(&mut self, window: &Window, cx: &mut Context<Self>) {
        let keys: Vec<_> = self.inbox.terminal_cards.keys().cloned().collect();
        for key in keys {
            self.read_inbox_terminal(key, None, window, cx);
        }
    }

    fn inbox_agent_name<'a>(&'a self, key: &'a AgentTurn) -> &'a str {
        self.inbox.observed.get(&key.address).map_or(key.address.as_str(), |agent| agent.name.as_str())
    }

    fn verify_inbox_reply(&mut self, key: &AgentTurn, window: &Window, cx: &mut Context<Self>) {
        if self.snapshot.herdr_error.is_some() {
            return;
        }
        let Some(card) = self.inbox.terminal_cards.get(key) else { return };
        if card.sending || card.read.is_some() || !self.inbox.cards.iter().any(|card| card.kind == Attention::Blocked && card.agents[0] == *key) {
            return;
        }
        let (Some(Ok(lines)), Some((input, _))) = (&card.preview, &card.reply) else { return };
        let text = reply_text(input.read(cx).value().as_ref());
        if !lines.is_empty() && !text.is_empty() {
            self.read_inbox_terminal(key.clone(), Some((lines.clone(), text)), window, cx);
        }
    }

    fn read_inbox_terminal(&mut self, key: AgentTurn, verify: Option<(Vec<String>, String)>, window: &Window, cx: &mut Context<Self>) {
        let Some(session) = &self.session else { return };
        if self.snapshot.herdr_error.is_some() {
            return;
        }
        let Some(state) = self.inbox.terminal_cards.get_mut(&key) else { return };
        self.inbox.read_clock += 1;
        let revision = self.inbox.read_clock;
        state.revision = revision;
        let runner = session.backend.runner.clone();
        let permits = self.inbox.read_limit.get_or_insert_with(|| Arc::new(smol::lock::Semaphore::new(4))).clone();
        state.read = Some(cx.spawn_in(window, async move |desk, cx| {
            let address = key.address.clone();
            let result = cx
                .background_spawn(async move {
                    let _permit = permits.acquire().await;
                    herdr::terminal_tail(runner.as_ref(), &address, 5).map_err(|error| error.to_string())
                })
                .await;
            let _ = desk.update_in(cx, |desk, window, cx| {
                let Some(state) = desk.inbox.terminal_cards.get_mut(&key).filter(|state| state.revision == revision) else { return };
                state.read = None;
                if desk.snapshot.herdr_error.is_some() {
                    cx.notify();
                    return;
                }
                let verified = verify.and_then(|(shown, text)| (result.as_ref().ok() == Some(&shown)).then_some(text));
                state.preview = Some(result);
                if let Some(text) = verified {
                    desk.send_inbox_reply(key, text, window, cx);
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn send_inbox_reply(&mut self, key: AgentTurn, text: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(agent) = self
            .snapshot
            .terminals
            .iter()
            .find(|agent| agent.address == key.address && agent.turn == key.turn && Attention::of(agent) == Some(Attention::Blocked))
            .cloned()
        else {
            return;
        };
        let Some(state) = self.inbox.terminal_cards.get_mut(&key) else { return };
        state.sending = true;
        let id = format!("agent.reply:{}", agent.address);
        let answers = Answers::from([("text".into(), text.clone())]);
        self.invoke_with(
            Target::Agent { terminal: agent },
            &id,
            answers,
            Some(Box::new(move |desk, report, window, cx| {
                let Some(state) = desk.inbox.terminal_cards.get_mut(&key) else { return };
                if report.failed.is_some() {
                    state.sending = false;
                } else if let Some((input, _)) = &state.reply
                    && reply_text(input.read(cx).value().as_ref()) == text
                {
                    input.update(cx, |input, cx| input.set_value("", window, cx));
                }
                cx.notify();
            })),
            window,
            cx,
        );
    }

    pub(super) fn toggle_needs_you(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.set_needs_you_open(!self.inbox.open, window, cx);
    }

    pub(super) fn set_needs_you_open(&mut self, open: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.inbox.open == open {
            return;
        }
        self.inbox.open = open;
        if open {
            self.inbox.focus.get_or_insert_with(|| cx.focus_handle());
            self.inbox.selected = 0;
            if let Some(list) = &self.inbox.list {
                list.scroll_to_reveal_item(0);
            }
            self.refresh_inbox_screens(window, cx);
        }
        cx.notify();
    }

    fn go_to_inbox_agent(&mut self, address: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.snapshot.herdr_error.is_some() {
            return;
        }
        if let Some(terminal) = self.snapshot.terminals.iter().find(|terminal| terminal.address == address && terminal.is_agent()).cloned() {
            self.set_needs_you_open(false, window, cx);
            self.invoke(Target::Agent { terminal }, &format!("agent.focus:{address}"), window, cx);
        }
    }

    pub(super) fn render_needs_you_bell(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let counts = self.inbox.counts();
        let bell = Button::new("titlebar-bell")
            .accessibility_id("titlebar-bell")
            .small()
            .ghost()
            .icon(gpui_kit::component::IconName::Bell)
            .tooltip("Needs you (⌘J)")
            .accessibility_label(format!("Needs you, {}", counts.label(", ")))
            .when(counts.total() > 0, |button| button.child(count_badge("titlebar-bell-badge".into(), counts, cx)))
            .on_click(cx.listener(|desk, event: &ClickEvent, window, cx| {
                if matches!(event, ClickEvent::Keyboard(_)) {
                    desk.toggle_needs_you(window, cx);
                }
            }));
        let owner = cx.weak_entity();
        Popover::new("needs-you-popover")
            .anchor(Anchor::TopRight)
            .open(self.inbox.open)
            .p_0()
            .trigger(bell)
            .on_open_change(move |open, window, cx| {
                let _ = owner.update(cx, |desk, cx| desk.set_needs_you_open(*open, window, cx));
            })
            .when_some(self.inbox.focus.as_ref(), |popover, focus| popover.track_focus(focus))
            .when(self.inbox.open, |popover| popover.child(self.render_inbox(cx)))
    }

    fn move_inbox_selection(&mut self, delta: isize, cx: &mut Context<Self>) {
        let Some(last) = self.inbox.cards.len().checked_sub(1) else { return };
        self.inbox.selected = self.inbox.selected.saturating_add_signed(delta).min(last);
        if let Some(list) = &self.inbox.list {
            list.scroll_to_reveal_item(self.inbox.selected);
        }
        cx.notify();
    }

    fn activate_inbox_selection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(card) = self.inbox.cards.get(self.inbox.selected) else { return };
        let key = &card.agents[0];
        if card.kind == Attention::Blocked {
            if let Some((input, _)) = self.inbox.terminal_cards.get(key).and_then(|card| card.reply.as_ref()) {
                input.read(cx).focus_handle(cx).focus(window, cx);
            }
        } else if let Some(id) = self.inbox_merge_id(card) {
            self.open_inbox_merge(card.repo.clone(), id, window, cx);
        } else {
            let address = key.address.clone();
            self.go_to_inbox_agent(&address, window, cx);
        }
    }

    fn render_inbox(&self, cx: &Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let owner = cx.weak_entity();
        let count = self.inbox.counts();
        let offline = self.snapshot.herdr_error.is_some();
        let outside = &self.inbox.outside;
        v_flex()
            .id("inbox")
            .accessibility_id("inbox")
            .test_support()
            .role(Role::Group)
            .aria_label("Needs you")
            .key_context("DeskNeedsYou")
            .on_action(cx.listener(|desk, _: &super::PreviousInboxCard, _, cx| desk.move_inbox_selection(-1, cx)))
            .on_action(cx.listener(|desk, _: &super::NextInboxCard, _, cx| desk.move_inbox_selection(1, cx)))
            .on_action(cx.listener(|desk, _: &super::ActivateInboxCard, window, cx| desk.activate_inbox_selection(window, cx)))
            .when_some(self.inbox.focus.as_ref(), |panel, focus| panel.track_focus(focus))
            .w(px(420.))
            .child(
                h_flex()
                    .id("inbox-header")
                    .test_support()
                    .h_10()
                    .px_3()
                    .gap_2()
                    .child(div().font_semibold().child("Needs you"))
                    .when(count.total() > 0, |header| {
                        let label = count.label(" · ");
                        header.child(
                            div()
                                .id("inbox-count")
                                .accessibility_id("inbox-count")
                                .test_support()
                                .role(Role::Label)
                                .aria_label(label.clone())
                                .text_size(ROW_META_FONT)
                                .text_color(theme.muted_foreground)
                                .child(label),
                        )
                    })
                    .when(count.done >= 2, |header| {
                        header.child(div().flex_1()).child(
                            Button::new("inbox-seen-all").accessibility_id("inbox-seen-all").ghost().small().desk_label("Mark all seen").on_click(cx.listener(
                                |desk, _, window, cx| {
                                    let seen: Vec<_> =
                                        desk.inbox.cards.iter().filter(|card| card.kind == Attention::Done).flat_map(|card| card.agents.clone()).collect();
                                    desk.mark_agents_seen(seen, window, cx);
                                },
                            )),
                        )
                    }),
            )
            .when(offline, |panel| {
                panel.child(
                    div()
                        .id("inbox-offline")
                        .test_support()
                        .h_6()
                        .px_3()
                        .text_color(theme.muted_foreground)
                        .child("Herdr is not connected. This is the last known state."),
                )
            })
            .child(v_flex().id("inbox-list").accessibility_id("inbox-list").test_support().role(Role::List).aria_label("Agents needing attention").when_else(
                self.inbox.cards.is_empty(),
                |body| body.child(h_flex().id("inbox-empty").test_support().h_8().px_3().text_color(theme.muted_foreground).child("Nothing needs you")),
                |body| {
                    body.children(self.inbox.list.iter().map(|state| {
                        let owner = owner.clone();
                        list(state.clone(), move |ix, _, cx| {
                            let Some(entity) = owner.upgrade() else { return div().into_any_element() };
                            let desk = entity.read(cx);
                            desk.inbox
                                .cards
                                .get(ix)
                                .and_then(|card| desk.render_inbox_card(card, ix == desk.inbox.selected, &owner, cx))
                                .unwrap_or_else(|| div().into_any_element())
                        })
                        .with_sizing_behavior(ListSizingBehavior::Infer)
                        .w_full()
                        .max_h(px(VIEWPORT_HEIGHT))
                    }))
                },
            ))
            .when_some(outside.first(), |panel, first| {
                let first = first.clone();
                panel.child(
                    h_flex().h_8().px_3().child(
                        Button::new("inbox-outside")
                            .accessibility_id("inbox-outside")
                            .small()
                            .ghost()
                            .disabled(offline)
                            .text_color(theme.muted_foreground)
                            .desk_label(format!("{} blocked outside your repositories", outside.len()))
                            .on_click(cx.listener(move |desk, _, window, cx| desk.go_to_inbox_agent(&first, window, cx))),
                    ),
                )
            })
            .child(h_flex().h_8().px_3().border_t_1().border_color(theme.border).child(
                Button::new("inbox-open-log").accessibility_id("inbox-open-log").small().ghost().desk_label("Activity log").on_click(cx.listener(
                    |desk, _, window, cx| {
                        desk.set_needs_you_open(false, window, cx);
                        desk.show_activity(cx);
                    },
                )),
            ))
    }

    fn render_inbox_card(&self, card: &Card, selected: bool, owner: &WeakEntity<Self>, cx: &App) -> Option<AnyElement> {
        #[cfg(test)]
        self.inbox.built_rows.set(self.inbox.built_rows.get() + 1);
        let display = card.desk();
        let desk_name = &display.name;
        let offline = self.snapshot.herdr_error.is_some();
        let theme = cx.theme();
        let id = format!("inbox-card-{}-{}", card.repo, card.branch);
        let part = |suffix| SharedString::from(format!("{id}-{suffix}"));
        let state = match card.kind {
            Attention::Blocked => "blocked",
            Attention::Done => "done",
        };
        let key = &card.agents[0];
        let mut agent = self.inbox_agent_name(key).to_owned();
        if card.agents.len() > 1 {
            agent.push_str(&format!(" +{} agent{}", card.agents.len() - 1, if card.agents.len() == 2 { "" } else { "s" }));
        }
        let summary = display.tracker.as_ref().zip(card.ticket.as_ref()).and_then(|(source, ticket)| self.inbox.ticket_titles.get(source)?.get(ticket));
        let title = summary.map_or_else(|| card.title.clone(), |summary| format!("{} {summary}", card.title));
        let card_state = self.inbox.terminal_cards.get(key);
        let lines = match card_state.and_then(|terminal| terminal.preview.as_ref()) {
            Some(Ok(lines)) => lines.clone(),
            Some(Err(error)) => vec![format!("Could not read the terminal: {error}")],
            None => vec!["Reading the terminal…".into()],
        };
        let tail = v_flex()
            .id(part("lines"))
            .test_support()
            .role(Role::Label)
            .aria_label(lines.join("\n"))
            .border_1()
            .border_color(theme.border)
            .rounded(theme.radius)
            .p_2()
            .font_family(theme.mono_font_family.clone())
            .text_size(ROW_META_FONT)
            .children(lines.into_iter().map(|line| div().h_4().truncate().child(line)));
        let address = key.address.clone();
        let go = Button::new(part("go"))
            .accessibility_id(part("go"))
            .small()
            .ghost()
            .desk_label("Go to agent")
            .disabled(offline)
            .when(offline, |button| button.tooltip("Herdr is not connected"))
            .on_click(inbox_listener(owner, move |desk, _, window, cx| desk.go_to_inbox_agent(&address, window, cx)));
        let actions = h_flex().gap_2().h_6().justify_end();
        let actions = if card.kind == Attention::Blocked {
            let card_state = card_state?;
            let (input, _) = card_state.reply.as_ref()?;
            let disabled = offline
                || card_state.sending
                || card_state.read.is_some()
                || !card_state.preview.as_ref().is_some_and(|result| result.as_ref().is_ok_and(|lines| !lines.is_empty()));
            let empty = reply_text(input.read(cx).value().as_ref()).is_empty();
            let key = key.clone();
            actions
                .child(div().flex_1().min_w_0().child(
                    Input::new(input).id(part("reply")).accessibility_id(part("reply")).small().disabled(disabled).aria_label(format!("Reply to {agent}")),
                ))
                .child(
                    Button::new(part("send"))
                        .accessibility_id(part("send"))
                        .small()
                        .primary()
                        .desk_label("Send")
                        .disabled(disabled || empty)
                        .when(offline, |button| button.tooltip("Herdr is not connected"))
                        .on_click(inbox_listener(owner, move |desk, _, window, cx| desk.verify_inbox_reply(&key, window, cx))),
                )
                .child(go)
        } else {
            let agents = card.agents.clone();
            let seen = Button::new(part("seen")).accessibility_id(part("seen")).small().ghost().desk_label("Mark seen").on_click(inbox_listener(
                owner,
                move |desk, _, window, cx| {
                    desk.mark_agents_seen(agents.clone(), window, cx);
                },
            ));
            if let Some(id) = self.inbox_merge_id(card) {
                let repo = card.repo.clone();
                actions.child(seen).child(go).child(
                    Button::new(part("merge"))
                        .accessibility_id(part("merge"))
                        .small()
                        .primary()
                        .desk_label("Merge pull request…")
                        .on_click(inbox_listener(owner, move |desk, _, window, cx| desk.open_inbox_merge(repo.clone(), id, window, cx))),
                )
            } else {
                actions.child(seen).child(go.primary())
            }
        };
        let folder = card.worktree.as_ref().map(|tree| tree.path.clone());
        let target = card.worktree.clone().map(|tree| Target::Worktree { repo: card.repo.clone(), tree });
        Some(
            v_flex()
                .id(SharedString::from(id.clone()))
                .accessibility_id(id.clone())
                .w_full()
                .test_support()
                .role(Role::Group)
                .aria_label(format!("{desk_name} · {title}"))
                .border_t_1()
                .border_color(theme.border)
                .p_3()
                .gap_2()
                .hover(|card| card.bg(theme.list_hover))
                .when(selected, |card| card.bg(theme.list_active))
                .on_click(inbox_listener(owner, move |desk, _, window, cx| {
                    if let Some(folder) = &folder {
                        desk.select_work_item_by_folder(folder, window, cx);
                    }
                }))
                .when_some(target, |card, target| {
                    card.on_mouse_down(
                        gpui_kit::MouseButton::Right,
                        inbox_listener(owner, move |desk, event: &gpui_kit::MouseDownEvent, window, cx| {
                            desk.open_menu(target.clone(), event.position, window, cx);
                        }),
                    )
                })
                .child(
                    h_flex()
                        .h_6()
                        .gap_2()
                        .min_w_0()
                        .child(
                            div()
                                .id(part("state"))
                                .test_support()
                                .role(Role::Label)
                                .aria_label(state)
                                .rounded(theme.radius)
                                .px_1()
                                .text_size(ROW_META_FONT)
                                .when(card.kind == Attention::Blocked, |chip| chip.bg(theme.warning).text_color(theme.warning_foreground))
                                .when(card.kind == Attention::Done, |chip| chip.border_1().border_color(theme.border).text_color(theme.muted_foreground))
                                .child(state),
                        )
                        .child(
                            div()
                                .id(part("desk"))
                                .test_support()
                                .role(Role::Label)
                                .aria_label(desk_name.to_owned())
                                .text_size(ROW_META_FONT)
                                .text_color(theme.muted_foreground)
                                .child(desk_name.to_owned()),
                        )
                        .child(
                            div()
                                .id(part("title"))
                                .test_support()
                                .role(Role::Label)
                                .aria_label(title.clone())
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_ellipsis_middle()
                                .child(title),
                        )
                        .child(
                            div()
                                .id(part("agent"))
                                .test_support()
                                .role(Role::Label)
                                .aria_label(agent.clone())
                                .text_size(ROW_META_FONT)
                                .text_color(theme.muted_foreground)
                                .child(agent),
                        ),
                )
                .child(tail)
                .child(actions)
                .into_any_element(),
        )
    }

    fn inbox_merge_id(&self, card: &Card) -> Option<u64> {
        let session = self.session.as_ref()?;
        let id = card.merge?;
        (session.backend.forge_write_problem(&card.repo).is_none() && self.inbox.mergeable_prs.get(&card.repo)?.contains(&id)).then_some(id)
    }
}

fn inbox_listener<E>(
    owner: &WeakEntity<HjDesk>,
    f: impl Fn(&mut HjDesk, &E, &mut Window, &mut Context<HjDesk>) + 'static,
) -> impl Fn(&E, &mut Window, &mut App) + 'static {
    let owner = owner.clone();
    move |event, window, cx| {
        let _ = owner.update(cx, |desk, cx| f(desk, event, window, cx));
    }
}

fn reply_text(text: &str) -> String {
    text.lines().flat_map(str::chars).take(500).collect::<String>().trim().to_owned()
}

pub(super) fn count_badge(id: SharedString, count: Counts, cx: &Context<HjDesk>) -> impl IntoElement {
    let theme = cx.theme();
    h_flex()
        .id(id)
        .test_support()
        .h(CHIP_H)
        .min_w(CHIP_H)
        .px_1()
        .justify_center()
        .rounded_full()
        .text_size(ROW_META_FONT)
        .font_semibold()
        .font_features(tabular_numbers())
        .when(count.has_blocked(), |badge| badge.bg(theme.warning).text_color(theme.warning_foreground))
        .when(!count.has_blocked(), |badge| badge.bg(theme.secondary).text_color(theme.foreground))
        .child(if count.total() > 9 { "9+".into() } else { count.total().to_string() })
}
