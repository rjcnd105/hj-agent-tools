use super::{
    DeskButtonLabel, HjDesk, ROW_META_FONT, Session, UI_FONT,
    branch_picker::{BranchNames, BranchPicker},
    chosen_desk, desk_tab, dropdown_trigger, settings,
};
use crate::{
    deploy::{self, Outcome},
    model::{self, Lane, RefreshKind},
};
use anyhow::{Result, anyhow, bail};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, IconName, Selectable as _, Sizable as _, StyledExt as _, WindowExt as _,
    button::{Button, ButtonVariant, ButtonVariants as _},
    checkbox::Checkbox,
    dialog::DialogFooter,
    h_flex,
    input::{Input, InputEvent, InputState, Textarea, TextareaState},
    menu::{DropdownMenu as _, PopupMenu, PopupMenuItem},
    notification::{Notification, NotificationType},
    spinner::Spinner,
    tab::TabBar,
    tag::Tag,
    tooltip::Tooltip,
    v_flex,
};
use gpui_kit::{
    AnyElement, AppContext as _, Context, DismissEvent, Entity, FocusHandle, Focusable as _, InteractiveElement as _, IntoElement, ParentElement as _, Pixels,
    Point, Render, Role, ScrollStrategy, SharedString, StatefulInteractiveElement as _, Styled as _, Subscription, Task, TestSupportExt as _,
    UniformListScrollHandle, WeakEntity, Window, anchored, deferred, div, prelude::FluentBuilder as _, px, relative, uniform_list,
};
use hj_desk_core::action::{self, Answers, FieldKind, MenuItem, RefTarget, Step, Target, ViewOp};
use hj_desk_core::exec::{self, Report};
use hj_desk_core::{
    automation::{self, State, Waiting},
    config::{Config, Desk},
    git,
    herdr::{TeamPreset, team_presets},
    run::Runner,
    ticket::{Comment, StatusCategory, Ticket, TicketKey},
};
use hj_desk_providers::time;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::PathBuf;
use std::sync::Arc;

mod history;
mod sync;

pub(super) type OnDone = Box<dyn FnOnce(&mut HjDesk, &Report, &mut Window, &mut Context<HjDesk>)>;

struct Popup {
    view: Entity<PopupMenu>,
    position: Point<Pixels>,
    _dismiss: Subscription,
}

struct Prepared {
    session: Session,
    item: MenuItem,
    steps: Vec<Step>,
    lane: Lane,
    view_repo: Option<String>,
    qualifies_push: bool,
    desk: Option<String>,
}

struct Pending {
    target: BoundTarget,
    answers: Answers,
    prepared: Prepared,
    on_done: Option<OnDone>,
}

type StartLocalAction = Box<dyn FnOnce(&mut HjDesk, &mut Window, &mut Context<HjDesk>)>;

enum QueuedAction {
    Menu(Box<Pending>),
    Local { lane: Lane, start: StartLocalAction },
}

impl QueuedAction {
    fn lane(&self) -> &Lane {
        match self {
            Self::Menu(job) => &job.prepared.lane,
            Self::Local { lane, .. } => lane,
        }
    }
}

// A stash selector is a reflog position, not an identity. Bind it when the UI opens.
#[derive(Clone)]
pub(super) struct BoundTarget {
    target: Target,
    stash: Option<StashAnchor>,
    inbox_merge: bool,
    start_details: Vec<(Ticket, Vec<Comment>)>,
}

#[derive(Clone, PartialEq, Eq)]
struct StashAnchor {
    path: PathBuf,
    sha: String,
}

impl BoundTarget {
    pub(super) fn capture(target: Target, snapshot: &model::Snapshot) -> Result<Self> {
        let stash = if let Target::Stash { repo, name } = &target {
            Some(Self::stash_anchor(snapshot, repo, name).ok_or_else(|| anyhow!("That stash is no longer available"))?)
        } else {
            None
        };
        Ok(Self { target, stash, inbox_merge: false, start_details: vec![] })
    }

    fn stash_anchor(snapshot: &model::Snapshot, repo: &str, name: &str) -> Option<StashAnchor> {
        let stash = snapshot.repos.iter().find(|entry| entry.id == repo)?.stashes.iter().find(|stash| stash.name == name)?;
        Some(StashAnchor { path: snapshot.repo_env(repo)?.path.clone(), sha: stash.sha.clone() })
    }

    fn validate(&self, snapshot: &model::Snapshot) -> Result<()> {
        if let Target::Stash { repo, name } = &self.target
            && Self::stash_anchor(snapshot, repo, name) != self.stash
        {
            bail!("{name} changed; reopen the action and review it");
        }
        if let Target::PullRequests { prs } = &self.target {
            for (repo, pr) in prs {
                if !snapshot.pull_request(repo, pr.id).is_some_and(|current| {
                    matches!(current.state, hj_desk_core::forge::PrState::Open | hj_desk_core::forge::PrState::Draft)
                        && (&current.url, &current.source, &current.target) == (&pr.url, &pr.source, &pr.target)
                }) {
                    bail!("Pull request #{} in {repo} changed; reopen the review sheet", pr.id);
                }
            }
        }
        Ok(())
    }

    fn validate_live(&self, runner: &dyn Runner) -> Result<()> {
        if let (Target::Stash { name, .. }, Some(expected)) = (&self.target, &self.stash)
            && !git::stashes(runner, &expected.path)?.iter().any(|stash| stash.name == *name && stash.sha == expected.sha)
        {
            bail!("{name} changed; reopen the action and review it");
        }
        Ok(())
    }
}

fn fetch_repository<'a>(target: &'a Target, action: &str) -> Option<&'a str> {
    match target {
        Target::Repo { repo } if action == "repo.fetch" => Some(repo),
        _ => None,
    }
}

struct Running {
    target: Target,
    action: String,
    label: SharedString,
    push_message: Option<SharedString>,
    lane: Lane,
    _task: Task<()>,
}

struct ActivityLine {
    time: SharedString,
    label: SharedString,
    step: SharedString,
    /// The step and everything the tool printed, when the step failed.
    failure: Option<(u64, SharedString)>,
}

pub(super) fn action_toast(kind: NotificationType, message: SharedString) -> Notification {
    Notification::new().with_type(kind).content(move |_, _, _| toast_message(message.clone()))
}

fn toast_message(message: SharedString) -> AnyElement {
    div().id("action-toast-message").test_support().role(Role::Label).aria_label(message.clone()).text_size(UI_FONT).child(message).into_any_element()
}

enum FailureLink {
    Branch(String, String),
    Sync(sync::Recovery),
}

/// What the status bar says about the last thing the desk did.
pub(super) enum Status {
    Note(SharedString),
    Failed(SharedString),
}

impl Status {
    pub(super) fn text(&self) -> &SharedString {
        match self {
            Self::Note(text) | Self::Failed(text) => text,
        }
    }
}

/// The line of an error worth a status bar. Git prints progress before its `fatal:` or `error:` line
/// and hints and blank lines after it; the rest stays in the activity log's tooltip.
pub(super) fn headline(error: &str) -> &str {
    let mut lines = error.lines().map(str::trim).filter(|line| !line.is_empty());
    let first = lines.clone().next().unwrap_or(error);
    lines.find(|line| line.starts_with("fatal:") || line.starts_with("error:")).unwrap_or(first)
}

struct AutomationLine {
    row: deploy::Row,
    time: SharedString,
}

struct WaitingLine {
    waiting: Waiting,
    time: SharedString,
    rule: SharedString,
    from: SharedString,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum LogTab {
    #[default]
    Activity,
    Git,
    Automation,
    Reviews,
}

impl LogTab {
    const ORDER: [Self; 4] = [Self::Activity, Self::Git, Self::Automation, Self::Reviews];

    fn index(self) -> usize {
        Self::ORDER.iter().position(|tab| *tab == self).expect("every drawer tab is in ORDER")
    }
}

#[derive(Default)]
pub(super) struct Menus {
    pub(super) message: Option<Status>,
    popup: Option<Popup>,
    sequence: u64,
    pending: VecDeque<QueuedAction>,
    running: BTreeMap<u64, Running>,
    queued_fetches: VecDeque<String>,
    show_activity: bool,
    log_focus: Option<FocusHandle>,
    log_tab: LogTab,
    activity: VecDeque<ActivityLine>,
    activity_scroll: UniformListScrollHandle,
    automation: VecDeque<AutomationLine>,
    automation_in_desk: Vec<usize>,
    automation_scroll: UniformListScrollHandle,
    deploy_rules: Vec<(usize, SharedString)>,
    #[cfg(test)]
    deploy_rule_builds: usize,
    waiting: BTreeMap<String, Vec<WaitingLine>>,
    waiting_keys: BTreeSet<TicketKey>,
    #[cfg(test)]
    pub(super) waiting_queries: usize,
    reveal_after_snapshot: Option<(String, ViewOp)>,
    save_start_defaults: Option<Task<()>>,
    #[cfg(test)]
    pub(super) last_request: Option<ActionRequest>,
}

#[cfg(test)]
pub(super) struct ActionRequest {
    pub(super) target: Target,
    pub(super) id: String,
    pub(super) answers: Option<Answers>,
}

impl Menus {
    pub(super) fn new() -> Self {
        Self::default()
    }

    fn fetch_capacity(&self) -> usize {
        const FETCH_LIMIT: usize = 4;
        let running = self.running.values().filter(|job| job.action == "repo.fetch").count();
        let pending = self.pending.iter().filter(|job| matches!(job, QueuedAction::Menu(job) if job.prepared.item.id == "repo.fetch")).count();
        FETCH_LIMIT.saturating_sub(running + pending)
    }

    fn next_ready(&self) -> Option<usize> {
        let mut waiting_shared = false;
        self.pending.iter().position(|job| match job.lane() {
            Lane::Free => true,
            Lane::Shared => {
                waiting_shared = true;
                self.running.values().all(|action| action.lane == Lane::Free)
            }
            Lane::Repo(_) => !waiting_shared && self.running.values().all(|action| action.lane != Lane::Shared && &action.lane != job.lane()),
        })
    }

    pub(super) fn set_deploy_rules(&mut self, desk: Option<&Desk>) {
        self.deploy_rules.clear();
        if let Some(desk) = desk {
            let rules = desk.projects.iter().flat_map(|project| project.deploys.iter().map(|rule| (&project.key, rule)));
            self.deploy_rules.extend(rules.enumerate().filter(|(_, (_, rule))| rule.enabled).map(|(ix, (key, rule))| {
                let sentence = settings::deploy_sentence(true, key, rule.repo.as_deref(), &rule.branch, &rule.channel, &rule.contains, &rule.status);
                (ix, sentence.into())
            }));
        }
        self.index_deploy_history(desk);
        #[cfg(test)]
        {
            self.deploy_rule_builds += 1;
        }
    }

    fn index_deploy_history(&mut self, desk: Option<&Desk>) {
        self.automation_in_desk.clear();
        if let Some(desk) = desk {
            self.automation_in_desk
                .extend(self.automation.iter().enumerate().filter_map(|(ix, line)| desk.project(line.row.key.project()).is_some().then_some(ix)));
        }
    }

    fn waiting_for(&self, desk: &str) -> &[WaitingLine] {
        self.waiting.get(desk).map_or(&[], Vec::as_slice)
    }

    pub(super) fn waits(&self, key: &TicketKey) -> bool {
        self.waiting_keys.contains(key)
    }

    /// A queued action does not disable a control or a menu item.
    #[allow(dead_code, reason = "Used by inline controls in later pane slices")]
    pub(super) fn is_running(&self, target: &Target, id: &str) -> bool {
        self.running.values().any(|job| job.action == id && same_target(&job.target, target))
    }
}

fn same_target(a: &Target, b: &Target) -> bool {
    match (a, b) {
        (Target::Repo { repo: a }, Target::Repo { repo: b }) => a == b,
        (Target::Branch { repo: ar, name: an, kind: ak, .. }, Target::Branch { repo: br, name: bn, kind: bk, .. }) => (ar, an, ak) == (br, bn, bk),
        (Target::Commits { repo: ar, shas: a }, Target::Commits { repo: br, shas: b }) => ar == br && (Arc::ptr_eq(a, b) || a.as_ref() == b.as_ref()),
        (Target::Worktree { repo: ar, tree: a }, Target::Worktree { repo: br, tree: b }) => (ar, &a.path) == (br, &b.path),
        (Target::Changes { dir: a }, Target::Changes { dir: b }) => a == b,
        (Target::Hunk(a), Target::Hunk(b)) => a.dir() == b.dir() && a.path() == b.path(),
        (Target::Resolution(a), Target::Resolution(b)) => a.dir() == b.dir() && a.path() == b.path(),
        (Target::File { dir: ad, path: ap, .. }, Target::File { dir: bd, path: bp, .. }) => (ad, ap) == (bd, bp),
        (Target::Ticket { ticket: a, .. }, Target::Ticket { ticket: b, .. }) => a.key == b.key && a.source == b.source,
        (Target::Agent { terminal: a }, Target::Agent { terminal: b }) | (Target::Server { terminal: a }, Target::Server { terminal: b }) => {
            a.address == b.address
        }
        _ => false,
    }
}

fn view_repo(target: &Target, lane: &Lane, snapshot: &model::Snapshot) -> Option<String> {
    if let Lane::Repo(repo) = lane {
        return Some(repo.clone());
    }
    match target {
        Target::Repo { repo }
        | Target::Branch { repo, .. }
        | Target::Commit { repo, .. }
        | Target::Commits { repo, .. }
        | Target::Tag { repo, .. }
        | Target::Stash { repo, .. }
        | Target::Worktree { repo, .. }
        | Target::PullRequest { repo, .. }
        | Target::Remote { repo, .. }
        | Target::CommitFile { repo, .. }
        | Target::Drop { repo, .. } => Some(repo.clone()),
        Target::File { dir, .. } | Target::Changes { dir } => snapshot.repo_at(dir).map(str::to_owned),
        _ => None,
    }
}

fn danger(item: &MenuItem) -> bool {
    item.confirm.is_some() && !item.id.starts_with("pr.merge:")
}

fn verb(label: &str) -> String {
    label.split_whitespace().next().unwrap_or("Run").trim_end_matches('…').to_owned()
}

fn ref_label(reference: &RefTarget) -> &str {
    match reference {
        RefTarget::Branch { name, .. } => name,
        RefTarget::Commit { sha } => sha.get(..7).unwrap_or(sha),
    }
}

fn registry_popup(
    popup: PopupMenu,
    items: &[MenuItem],
    target: &Arc<BoundTarget>,
    desk: &WeakEntity<HjDesk>,
    window: &mut Window,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    let popup = match &target.target {
        Target::Drop { dragged, onto, .. } if !items.is_empty() => popup.label(format!("{} → {}", ref_label(dragged), ref_label(onto))),
        Target::Commits { shas, .. } if !items.is_empty() => popup.label(format!("{} commits", shas.len())),
        _ => popup,
    };
    popup_items(registry_menu_geometry(popup, window), items, target, desk, window, cx)
}

fn registry_menu_geometry(popup: PopupMenu, window: &Window) -> PopupMenu {
    popup.min_w(px(180.)).max_w(px(320.)).scrollable(true).max_h(window.bounds().size.height - px(16.))
}

fn popup_items(
    mut popup: PopupMenu,
    items: &[MenuItem],
    target: &Arc<BoundTarget>,
    desk: &WeakEntity<HjDesk>,
    window: &mut Window,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    let mut tail = items;
    let mut section = None;
    while let [item, rest @ ..] = tail {
        if section != Some(item.section) {
            popup = match item.title {
                Some(title) => popup.label(title),
                None if section.is_some() => popup.separator(),
                None => popup,
            };
            section = Some(item.section);
        }
        if let Some(submenu) = item.submenu {
            let n = tail.iter().take_while(|i| i.section == item.section && i.submenu == Some(submenu)).count();
            let items = tail[..n].to_vec();
            let (target, desk) = (target.clone(), desk.clone());
            popup = popup.submenu(submenu, window, cx, move |popup, window, _| {
                items.iter().fold(registry_menu_geometry(popup, window), |popup, item| popup.item(popup_item(item, &target, &desk)))
            });
            tail = &tail[n..];
        } else {
            popup = popup.item(popup_item(item, target, desk));
            tail = rest;
        }
    }
    popup
}

fn branch_label_parts<'a>(label: &'a str, target: &Target) -> Option<(&'a str, &'a str, &'a str)> {
    let Target::Branch { name, .. } = target else { return None };
    // Match the full operand, not an occurrence inside a verb or ref such as `mainline`.
    label.rmatch_indices(name).find_map(|(start, branch)| {
        let before = &label[..start];
        let after = &label[start + branch.len()..];
        (before.ends_with(' ') && (after.is_empty() || after.starts_with(' '))).then_some((before, branch, after))
    })
}

fn popup_item(item: &MenuItem, target: &Arc<BoundTarget>, desk: &WeakEntity<HjDesk>) -> PopupMenuItem {
    let multi_pick = item.id == "commits.cherry-pick";
    let branch = if multi_pick {
        item.label.split_once(" onto ").and_then(|(verb, tail)| tail.strip_suffix('…').map(|head| (&item.label[..verb.len() + " onto ".len()], head, "…")))
    } else {
        branch_label_parts(&item.label, &target.target)
    };
    let mut popup = if item.disabled.is_some() || (branch.is_some() && (!danger(item) || multi_pick)) {
        let label = SharedString::from(item.label.clone());
        let parts = branch.map(|(before, branch, after)| (SharedString::from(before), SharedString::from(branch), SharedString::from(after)));
        let reason = item.disabled.clone().map(SharedString::from);
        let accessible = reason.as_ref().map_or_else(|| label.clone(), |help| format!("{label}: {help}").into());
        PopupMenuItem::element({
            let reason = reason.clone();
            move |_, _| {
                let row = h_flex().flex_1().min_w_0().overflow_hidden();
                let row = match &parts {
                    // Leave space for the selected branch even when another ref in the verb is long.
                    Some((before, branch, after)) => row
                        .child(div().flex_shrink_0().when(!multi_pick, |before| before.max_w(relative(0.65)).truncate()).child(before.clone()))
                        .child(div().min_w_0().truncate().text_ellipsis_middle().child(branch.clone()))
                        .child(div().flex_shrink_0().max_w(relative(0.35)).truncate().child(after.clone())),
                    None => row.child(div().flex_1().min_w_0().truncate().child(label.clone())),
                };
                row.id("registry-action-label")
                    .test_support()
                    .when_some(reason.clone(), |row, help| row.tooltip(move |window, cx| Tooltip::new(help.clone()).build(window, cx)))
            }
        })
        .accessibility_label(accessible)
        .disabled(reason.is_some())
    } else {
        PopupMenuItem::new(item.label.clone())
    };
    if danger(item) {
        popup = popup.danger();
    }
    let target = target.clone();
    let desk = desk.clone();
    let id = item.id.clone();
    popup.on_click(move |_, window, cx| {
        let (desk, target, id) = (desk.clone(), target.clone(), id.clone());
        // Dismiss the popup and return focus to its trigger before mounting a dialog.
        window.defer(cx, move |window, cx| {
            let _ = desk.update(cx, |desk, cx| desk.invoke_bound((*target).clone(), &id, window, cx));
        });
    })
}

impl HjDesk {
    fn action_item(&self, target: &Target, id: &str) -> Result<MenuItem> {
        let session = self.session.as_ref().ok_or_else(|| anyhow!("Settings are not loaded"))?;
        if id == action::START_AUTO {
            return action::auto_work_item(target).ok_or_else(|| anyhow!("Select at least one ticket"));
        }
        let item = action::menu(target, &self.snapshot.env(&session.config))
            .into_iter()
            .find(|i| i.id == id)
            .ok_or_else(|| anyhow!("Action is no longer available"))?;
        if let Some(reason) = &item.disabled {
            if (matches!(id, "repo.push" | "branch.push" | "branch.pull") || id.starts_with("repo.pull:"))
                && let Some(hint) = sync::tracking_hint(reason)
            {
                bail!("{}: {hint}", item.label);
            }
            bail!("{}: {reason}", item.label);
        }
        Ok(item)
    }

    fn prepare_action(&self, bound: &BoundTarget, id: &str, answers: &Answers) -> Result<Prepared> {
        bound.validate(&self.snapshot)?;
        // Inbox only offers eligible approved PRs. Re-resolve the bound PR when
        // opening confirmation, confirming, and dequeuing; ordinary PR menus
        // keep their existing policy.
        let current;
        let target = if bound.inbox_merge {
            let Target::PullRequest { repo, pr } = &bound.target else { bail!("Invalid inbox merge target") };
            let latest = self
                .eligible_inbox_pr(repo, pr.id)
                .filter(|latest| latest.url == pr.url && latest.source == pr.source)
                .ok_or_else(|| anyhow!("Pull request #{} is no longer eligible to merge from Needs You", pr.id))?;
            current = Target::PullRequest { repo: repo.clone(), pr: latest.clone() };
            &current
        } else {
            &bound.target
        };
        let item = self.action_item(target, id)?;
        let session = self.session.clone().expect("action lookup requires a session");
        let mut steps = action::plan(id, target, answers, &self.snapshot.env(&session.config))?;
        for step in &mut steps {
            // Sync advice reads Git's messages, not its exit code alone. Keep filename encoding intact.
            if let Step::Run(cmd) = step
                && sync::command(cmd).is_some()
            {
                cmd.env.push(("LANGUAGE".into(), "C".into()));
            }
            if let Step::StartInHerdr(start) = step {
                for (detail, comments) in &bound.start_details {
                    if let Some(ticket) = start.tickets.iter_mut().find(|ticket| ticket.key == detail.key && ticket.source == detail.source) {
                        ticket.description.clone_from(&detail.description);
                        start.comments.insert(ticket.key.clone(), comments.clone());
                    }
                }
            }
        }
        let lane = model::lane(target, &steps, &self.snapshot);
        let view_repo = view_repo(target, &lane, &self.snapshot);
        let qualifies_push = id == "repo.push" && self.desk().is_some_and(|desk| desk.repos.len() > 1);
        Ok(Prepared { session, item, steps, lane, view_repo, qualifies_push, desk: self.desk().map(|desk| desk.name.clone()) })
    }

    pub(super) fn fetch_repositories(&mut self, repos: Vec<String>, window: &mut Window, cx: &mut Context<Self>) {
        self.menus.queued_fetches.extend(repos);
        self.start_queued_fetches(window, cx);
    }

    fn start_queued_fetches(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.menus.queued_fetches.is_empty() {
            return;
        }
        for _ in 0..self.menus.fetch_capacity() {
            let Some(repo) = self.menus.queued_fetches.pop_front() else { return };
            // Each invocation still uses the Repository lane and ordinary error/Activity handling.
            self.invoke(Target::Repo { repo }, "repo.fetch", window, cx);
        }
        if !self.menus.queued_fetches.is_empty() && self.menus.fetch_capacity() != 0 {
            // A Repository can be rejected before a worker is submitted (for example,
            // if it has no remote). Try the unused slots without waiting for a completion.
            let desk = cx.weak_entity();
            window.defer(cx, move |window, cx| {
                let _ = desk.update(cx, |desk, cx| desk.start_queued_fetches(window, cx));
            });
        }
    }

    /// Look up the action for this target, then walk through form, confirmation, and execution.
    pub(super) fn invoke(&mut self, target: Target, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        match BoundTarget::capture(target, &self.snapshot) {
            Ok(target) => self.invoke_bound(target, id, window, cx),
            Err(err) => self.action_error(err, window, cx),
        }
    }

    pub(super) fn invoke_bound(&mut self, target: BoundTarget, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        match target.validate(&self.snapshot).and_then(|()| self.action_item(&target.target, id)) {
            Ok(item) if !item.form.is_empty() => {
                #[cfg(test)]
                self.record_request(&target.target, id, None);
                self.open_action_form(target, item, window, cx);
            }
            Ok(_) => {
                if let Target::Agent { terminal } = &target.target
                    && id.starts_with("agent.focus:")
                    && let Some(name) = self.desk_for_agent(&terminal.address)
                {
                    self.switch_desk(&name, window, cx);
                }
                self.invoke_bound_with(target, id, Answers::new(), None, window, cx);
            }
            Err(err) => self.action_error_for(err, fetch_repository(&target.target, id), window, cx),
        }
    }

    /// Inline controls supply answers, but still go through the same lookup and confirmation.
    pub(super) fn invoke_with(&mut self, target: Target, id: &str, answers: Answers, on_done: Option<OnDone>, window: &mut Window, cx: &mut Context<Self>) {
        match BoundTarget::capture(target, &self.snapshot) {
            Ok(target) => self.invoke_bound_with(target, id, answers, on_done, window, cx),
            Err(err) => self.action_error(err, window, cx),
        }
    }

    fn invoke_bound_with(&mut self, target: BoundTarget, id: &str, answers: Answers, on_done: Option<OnDone>, window: &mut Window, cx: &mut Context<Self>) {
        #[cfg(test)]
        self.record_request(&target.target, id, Some(&answers));
        match self.prepare_action(&target, id, &answers) {
            Ok(prepared) => self.confirm_or_run(target, answers, prepared, on_done, window, cx),
            Err(err) => self.action_error_for(err, fetch_repository(&target.target, id), window, cx),
        }
    }

    #[cfg(test)]
    fn record_request(&mut self, target: &Target, id: &str, answers: Option<&Answers>) {
        self.menus.last_request = Some(ActionRequest { target: target.clone(), id: id.to_owned(), answers: answers.cloned() });
    }

    pub(super) fn action_error(&mut self, error: impl std::fmt::Display, window: &mut Window, cx: &mut Context<Self>) {
        self.action_error_for(error, None, window, cx);
    }

    fn action_error_for(&mut self, error: impl std::fmt::Display, fetch_repo: Option<&str>, window: &mut Window, cx: &mut Context<Self>) {
        let error = error.to_string();
        let line = headline(&error);
        let message: SharedString = fetch_repo.map_or_else(|| line.to_owned(), |repo| format!("{line} · {repo}")).into();
        let seq = self.menus.sequence;
        self.menus.sequence += 1;
        self.menus.activity.push_front(ActivityLine {
            time: time::local_clock(time::now()).into(),
            label: "Action unavailable".into(),
            step: message.clone(),
            failure: Some((seq, error.into())),
        });
        self.menus.activity.truncate(500);
        self.menus.message = Some(Status::Failed(message.clone()));
        self.push_action_failure(seq, message, fetch_repo, None, window, cx);
        cx.notify();
    }

    fn push_action_failure(
        &self,
        seq: u64,
        message: SharedString,
        fetch_repo: Option<&str>,
        link: Option<FailureLink>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Each failed Repository fetch gets its own Activity link. Other action errors
        // still share one slot, and repeat failures in a slot replace its link.
        struct LatestActionFailure;
        let toast = action_toast(NotificationType::Error, message.clone());
        let toast = match fetch_repo {
            Some(repo) => toast.id1::<LatestActionFailure>(repo.to_owned()),
            None => toast.id::<LatestActionFailure>(),
        };
        let owner = cx.entity().downgrade();
        let (toast, existing) = match link {
            Some(FailureLink::Sync(recovery)) => (recovery.toast(toast, message, owner.clone()), None),
            Some(FailureLink::Branch(repo, branch)) => (toast, Some((repo, branch))),
            None => (toast, None),
        };
        window.push_notification(
            toast.action(move |_, _, cx| {
                let owner = owner.clone();
                if let Some((repo, branch)) = existing.clone() {
                    return Button::new("action-toast-branch").ghost().desk_label("Select branch").on_click(cx.listener(move |_, _, window, cx| {
                        let _ = owner.update(cx, |desk, cx| desk.reveal_branch(&repo, branch.clone(), window, cx));
                    }));
                }
                Button::new("action-toast-activity").ghost().desk_label("Activity").on_click(cx.listener(move |_, _, _, cx| {
                    let _ = owner.update(cx, |desk, cx| {
                        desk.show_activity(cx);
                        if let Some(ix) = desk.menus.activity.iter().position(|line| line.failure.as_ref().is_some_and(|(id, _)| *id == seq)) {
                            desk.menus.activity_scroll.scroll_to_item(ix, ScrollStrategy::Top);
                        }
                    });
                }))
            }),
            cx,
        );
    }

    /// Adapter for the kit's row context menus and button dropdowns.
    pub(super) fn build_menu(popup: PopupMenu, target: Target, desk: &WeakEntity<Self>, window: &mut Window, cx: &mut Context<PopupMenu>) -> PopupMenu {
        let Some(owner) = desk.upgrade() else {
            return popup;
        };
        let owner = owner.read(cx);
        let Some(session) = &owner.session else {
            return popup;
        };
        let items = action::menu(&target, &owner.snapshot.env(&session.config));
        let Ok(target) = BoundTarget::capture(target, &owner.snapshot) else {
            return popup;
        };
        registry_popup(popup, &items, &Arc::new(target), desk, window, cx)
    }

    /// Promote the registry's one Start Work form.
    pub(super) fn start_work_button(&self, id: &'static str, label: impl Into<SharedString>, target: &Target, cx: &Context<Self>) -> Option<AnyElement> {
        let session = self.session.as_ref()?;
        let start = action::start_work_item(target, &self.snapshot.env(&session.config))?;
        let button = Button::new(id)
            .accessibility_id(id)
            .small()
            .primary()
            .icon(Icon::new(IconName::Bot).size_3p5())
            .desk_label(label.into())
            .disabled(start.disabled.is_some());
        let target = target.clone();
        Some(button.on_click(cx.listener(move |desk, _, window, cx| desk.invoke(target.clone(), &start.id, window, cx))).into_any_element())
    }

    /// Open a registry menu at a point (keyboard and drops), or do nothing if it has no actions.
    pub(super) fn open_menu(&mut self, target: Target, position: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(session) = &self.session else { return };
        let items = action::menu(&target, &self.snapshot.env(&session.config));
        if items.is_empty() {
            return;
        }
        let Ok(target) = BoundTarget::capture(target, &self.snapshot) else {
            return;
        };
        let target = Arc::new(target);
        let desk = cx.entity().downgrade();
        self.show_popup(position, window, cx, |popup, window, cx| registry_popup(popup, &items, &target, &desk, window, cx));
    }

    fn show_popup(
        &mut self,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
        build: impl FnOnce(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu,
    ) {
        let previous_focus = window.focused(cx);
        let view = PopupMenu::build(window, cx, |mut popup, window, cx| {
            if let Some(focus) = previous_focus {
                popup = popup.action_context(focus);
            }
            build(popup, window, cx)
        });
        let dismiss = cx.subscribe(&view, |desk, _, _: &DismissEvent, cx| {
            desk.menus.popup = None;
            cx.notify();
        });
        view.read(cx).focus_handle(cx).focus(window, cx);
        self.menus.popup = Some(Popup { view, position, _dismiss: dismiss });
        cx.notify();
    }

    fn desk_for_agent(&self, address: &str) -> Option<String> {
        let config = &self.session.as_ref()?.config;
        let item = self.snapshot.items.iter().find(|item| item.agents.iter().any(|agent| agent.address == address))?;
        let repo = config.repo(&item.repo)?;
        if self.desk().is_some_and(|desk| repo.in_desk(desk)) {
            return None;
        }
        config.desks.iter().find(|desk| repo.in_desk(desk)).map(|desk| desk.name.clone())
    }

    pub(super) fn open_inbox_merge(&mut self, repo: String, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(pr) = self.eligible_inbox_pr(&repo, id).cloned() else { return };
        let Some(session) = &self.session else { return };
        let target = Target::PullRequest { repo, pr };
        let items: Vec<_> = action::menu(&target, &self.snapshot.env(&session.config)).into_iter().filter(|item| item.id.starts_with("pr.merge:")).collect();
        if items.is_empty() {
            return;
        }
        let Ok(mut target) = BoundTarget::capture(target, &self.snapshot) else { return };
        target.inbox_merge = true;
        let target = Arc::new(target);
        let desk = cx.entity().downgrade();
        self.show_popup(window.mouse_position(), window, cx, |popup, window, _| {
            items.iter().fold(registry_menu_geometry(popup, window), |popup, item| popup.item(popup_item(item, &target, &desk)))
        });
    }

    pub(super) fn render_action_popup(&self) -> Option<AnyElement> {
        self.menus.popup.as_ref().map(|popup| {
            deferred(anchored().position(popup.position).snap_to_window_with_margin(px(8.)).child(popup.view.clone()))
                .with_priority(gpui_kit::base::POPUP_PRIORITY)
                .into_any_element()
        })
    }

    fn confirm_or_run(
        &mut self,
        target: BoundTarget,
        answers: Answers,
        prepared: Prepared,
        on_done: Option<OnDone>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(question) = prepared.item.confirm.clone() else {
            self.run_action(Pending { target, answers, prepared, on_done }, window, cx);
            return;
        };
        let label = prepared.item.label.clone();
        let ok_text = verb(&label);
        let variant = if danger(&prepared.item) { ButtonVariant::Danger } else { ButtonVariant::Primary };
        let id = prepared.item.id;
        let expected_steps = Arc::new(prepared.steps);
        let desk = cx.entity().downgrade();
        // The builder can run many times; the user's confirmation only consumes the callback once.
        let on_done = std::rc::Rc::new(std::cell::RefCell::new(on_done));
        window.open_alert_dialog(cx, move |alert, _, _| {
            let (desk, target, id, answers, question_for_ok, on_done) =
                (desk.clone(), target.clone(), id.clone(), answers.clone(), question.clone(), on_done.clone());
            let expected_steps = expected_steps.clone();
            alert.title(label.clone()).description(question.clone()).confirm().ok_text(ok_text.clone()).ok_variant(variant).on_ok(move |_, window, cx| {
                let _ = desk.update(cx, |desk, cx| match desk.prepare_action(&target, &id, &answers) {
                    Ok(prepared) if prepared.item.confirm.as_deref() == Some(&question_for_ok) && prepared.steps == *expected_steps => {
                        desk.run_action(
                            Pending { target: target.clone(), answers: answers.clone(), prepared, on_done: on_done.borrow_mut().take() },
                            window,
                            cx,
                        );
                    }
                    Ok(_) => desk.action_error("Confirmation changed; reopen the action and review it", window, cx),
                    Err(err) => desk.action_error(err, window, cx),
                });
                true
            })
        });
    }

    fn run_action(&mut self, mut job: Pending, window: &mut Window, cx: &mut Context<Self>) {
        if job.prepared.steps.iter().all(|step| matches!(step, Step::View(_))) {
            let mut report = Report::default();
            let success_toast = action::success_class(&job.prepared.item.id, &job.prepared.steps).is_some_and(action::SuccessClass::shows_toast);
            for step in job.prepared.steps {
                report.done.push(exec::describe(&step));
                if let Step::View(op) = step {
                    match &op {
                        ViewOp::CopyImage(file) => self.write_ticket_image(file.clone(), false, success_toast, window, cx),
                        ViewOp::SaveImage(file) => self.write_ticket_image(file.clone(), true, success_toast, window, cx),
                        ViewOp::EditorDiff(diff) => {
                            if let Some(repo) = job.prepared.view_repo.as_deref() {
                                self.open_editor_diff(repo, *diff.clone(), window, cx);
                            }
                        }
                        ViewOp::Review(intent) => self.apply_review_action(intent.clone(), window, cx),
                        ViewOp::StartWithAgent(start) => self.open_branch_start_work(start.clone(), window, cx),
                        _ => self.apply_view_op(job.prepared.view_repo.as_deref(), op.clone(), window, cx),
                    }
                    report.views.push(op);
                }
            }
            if let Some(done) = job.on_done.take() {
                done(self, &report, window, cx);
            }
            return;
        }
        self.menus.pending.push_back(QueuedAction::Menu(Box::new(job)));
        self.start_ready_actions(window, cx);
        cx.notify();
    }

    /// Put a dialog-owned worker in the action queue. Prepare against the
    /// current snapshot when dequeued, before any background I/O.
    pub(super) fn enqueue_local_task<T, Work>(
        &mut self,
        (target, lane): (Target, Lane),
        (id, label): (&'static str, &'static str),
        prepare: impl FnOnce(&Self) -> Result<Work> + 'static,
        complete: impl FnOnce(&mut Self, Result<T>, &mut Window, &mut Context<Self>) + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) where
        T: Send + 'static,
        Work: FnOnce() -> Result<T> + Send + 'static,
    {
        self.menus.pending.push_back(QueuedAction::Local {
            lane: lane.clone(),
            start: Box::new(move |desk, window, cx| {
                let worker = prepare(desk);
                let seq = desk.menus.sequence;
                desk.menus.sequence += 1;
                let task = cx.spawn_in(window, async move |desk, cx| {
                    let result = match worker {
                        Ok(run) => cx.background_spawn(async move { run() }).await,
                        Err(error) => Err(error),
                    };
                    let _ = desk.update_in(cx, |desk, window, cx| {
                        desk.menus.running.remove(&seq);
                        complete(desk, result, window, cx);
                        desk.start_ready_actions(window, cx);
                        desk.start_queued_fetches(window, cx);
                        cx.notify();
                    });
                });
                desk.menus.running.insert(seq, Running { target, action: id.into(), label: label.into(), push_message: None, lane, _task: task });
            }),
        });
        self.start_ready_actions(window, cx);
        cx.notify();
    }

    pub(super) fn reserve_git_action(&mut self) -> Option<(String, u64)> {
        let name = self.desk()?.name.clone();
        let seq = self.menus.sequence;
        self.menus.sequence += 1;
        Some((name, seq))
    }

    pub(super) fn standalone_git_action(&mut self) -> Option<model::git_runner::GitRunner> {
        let (name, seq) = self.reserve_git_action()?;
        Some(self.session.as_ref()?.backend.git.for_action(name, seq))
    }

    fn start_ready_actions(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        while let Some(ix) = self.menus.next_ready() {
            let job = match self.menus.pending.remove(ix).expect("ready index is valid") {
                QueuedAction::Menu(job) => *job,
                QueuedAction::Local { start, .. } => {
                    start(self, window, cx);
                    continue;
                }
            };
            let fetch_repo = fetch_repository(&job.target.target, &job.prepared.item.id);
            let current = self.prepare_action(&job.target, &job.prepared.item.id, &job.answers);
            let Prepared { session, item, steps, lane, view_repo, .. } = match current {
                Ok(current)
                    if current.lane == job.prepared.lane && current.steps == job.prepared.steps && current.item.confirm == job.prepared.item.confirm =>
                {
                    current
                }
                Ok(_) => {
                    self.action_error_for("The queued action changed; reopen it and review it", fetch_repo, window, cx);
                    continue;
                }
                Err(err) => {
                    self.action_error_for(err, fetch_repo, window, cx);
                    continue;
                }
            };
            let seq = self.menus.sequence;
            self.menus.sequence += 1;
            let label: SharedString = fetch_repo.map_or_else(|| item.label.clone(), |repo| format!("{} · {repo}", item.label)).into();
            // Qualify by the Desk that asked for the Push, not the one open when it finishes.
            let push_message = match &job.target.target {
                Target::Repo { repo } if job.prepared.qualifies_push => self.snapshot.repo_env(repo).and_then(|env| match &env.tracking {
                    action::Tracking::Untracked(branch) | action::Tracking::Tracking { branch, .. } => Some(format!("Pushed {branch} · {repo}").into()),
                    _ => None,
                }),
                _ => None,
            };
            let fetch_forge = steps.iter().any(|step| matches!(step, Step::Forge { .. }));
            let success_toast = action::success_class(&item.id, &steps).is_some_and(action::SuccessClass::shows_toast);
            let audit_label = label.clone();
            let seen_after = self.agents_seen_after_action(&item.id, &steps);
            let checked = job.target.clone();
            let origin = job.prepared.desk;
            let git = origin.clone().map(|name| session.backend.git.for_action(name, seq));
            let operation = sync::Operation::capture(&item.id, &checked.target, &self.snapshot);
            let repo = view_repo.clone();
            let task = cx.spawn_in(window, async move |desk, cx| {
                let (report, sync) = cx
                    .background_spawn(async move {
                        let mut report = match checked.validate_live(session.backend.runner.as_ref()) {
                            Ok(()) => {
                                let runner = git.as_ref().map_or(session.backend.runner.as_ref(), |git| git as &dyn Runner);
                                exec::run(&steps, &session.backend.services_with(runner))
                            }
                            Err(error) => Report { failed: Some(("Check stash identity".into(), format!("{error:#}"))), ..Report::default() },
                        };
                        let sync = operation.and_then(|op| op.failure(&mut report, &steps, &session, origin.as_deref(), seq, repo.as_deref()));
                        let mut result = report.done.join("; ");
                        if let Some((step, error)) = &report.failed {
                            if !result.is_empty() {
                                result.push_str("; ");
                            }
                            result.push_str(&format!("Failed: {step}: {error}"));
                        }
                        session.backend.audit.record("action", &audit_label, &result);
                        (report, sync)
                    })
                    .await;
                let completion = ActionCompletion { fetch_forge, view_repo, success_toast, sync, on_done: job.on_done };
                let _ = desk.update_in(cx, |desk, window, cx| {
                    if report.failed.is_none() {
                        desk.mark_needs_you_agents_seen(&seen_after, window, cx);
                        if let Some(running) = desk.menus.running.get(&seq)
                            && running.action.starts_with("pr.merge:")
                            && let Target::PullRequest { repo, pr } = &running.target
                        {
                            let (repo, branch) = (repo.clone(), pr.source.clone());
                            desk.mark_inbox_work_seen(&repo, &branch, window, cx);
                        }
                    }
                    desk.finish_action(seq, report, completion, window, cx);
                });
            });
            self.menus.running.insert(seq, Running { target: job.target.target, action: item.id, label, push_message, lane, _task: task });
        }
    }

    fn agents_seen_after_action(&self, id: &str, steps: &[Step]) -> Vec<hj_desk_core::herdr::Terminal> {
        let (action, parameter) = id.split_once(':').unwrap_or((id, ""));
        let addresses = match action {
            "agent.focus" | "agent.ask" | "agent.reply" => vec![parameter],
            "herdr.open" => steps
                .iter()
                .find_map(|step| match step {
                    Step::Run(cmd) if cmd.program == "herdr-app" => match cmd.args.as_slice() {
                        [verb, focus, flag, address] if verb == "do" && matches!(focus.as_str(), "agent.focus" | "pane.focus") && flag == "--terminal" => {
                            Some(vec![address.as_str()])
                        }
                        [verb, action, flag, tab] if verb == "do" && action == "tab.select" && flag == "--id" => self
                            .snapshot
                            .herdr_spaces
                            .iter()
                            .flat_map(|desk| &desk.tabs)
                            .find(|candidate| &candidate.id == tab)
                            .map(|tab| tab.terminals.iter().map(|terminal| terminal.terminal.as_str()).collect()),
                        _ => None,
                    },
                    _ => None,
                })
                .unwrap_or_default(),
            _ => return Vec::new(),
        };
        self.snapshot
            .terminals
            .iter()
            .filter(|terminal| terminal.status.as_deref() == Some("done") && addresses.contains(&terminal.address.as_str()))
            .cloned()
            .collect()
    }

    /// The Repository whose local `branch` an action ran into: its own Repository first, then the Desk's.
    fn repository_with_branch(&self, running: &Running, branch: &str) -> Option<String> {
        let own = match &running.lane {
            Lane::Repo(repo) => Some(repo.as_str()),
            Lane::Free | Lane::Shared => None,
        };
        let desk = self.desk().into_iter().flat_map(|desk| desk.repos.iter().map(String::as_str));
        let has = |id: &&str| {
            self.snapshot.repos.iter().any(|repo| repo.id == *id && repo.branches.iter().any(|ours| ours.kind == git::RefKind::Local && ours.name == branch))
        };
        own.into_iter().chain(desk).find(has).or(own).map(str::to_owned)
    }

    fn finish_action(&mut self, seq: u64, report: Report, completion: ActionCompletion, window: &mut Window, cx: &mut Context<Self>) {
        let ActionCompletion { fetch_forge, view_repo, success_toast, sync, on_done } = completion;
        let Some(running) = self.menus.running.remove(&seq) else {
            return;
        };
        let at: SharedString = time::local_clock(time::now()).into();
        let mut log = |step: SharedString, failure| {
            self.menus.activity.push_front(ActivityLine { time: at.clone(), label: running.label.clone(), step, failure });
        };
        for step in &report.done {
            log(step.clone().into(), None);
        }
        for warning in &report.warnings {
            log(format!("Warning: {warning}").into(), None);
        }
        let message = if let Some((step, error)) = &report.failed {
            let line = sync.as_ref().map_or_else(|| headline(error), |failure| failure.message.as_str());
            log(line.to_owned().into(), Some((seq, format!("{step}\n\n{error}").into())));
            let message: SharedString = if sync.is_some() {
                line.to_owned()
            } else if report.created.is_empty() {
                format!("{} failed: {line}", running.label)
            } else {
                let numbers = report.created.iter().map(|pr| format!("#{}", pr.id)).collect::<Vec<_>>().join(", ");
                let subject = if report.created.len() == 1 { "Pull request" } else { "Pull requests" };
                format!("{subject} {numbers} created; could not {step}: {line}")
            }
            .into();
            let link = match sync {
                Some(failure) => failure.recovery.map(FailureLink::Sync),
                None => {
                    git::existing_branch(error).and_then(|branch| Some(FailureLink::Branch(self.repository_with_branch(&running, branch)?, branch.to_owned())))
                }
            };
            self.push_action_failure(seq, message.clone(), fetch_repository(&running.target, &running.action), link, window, cx);
            Status::Failed(message)
        } else if let Some(warning) = report.warnings.first() {
            let message: SharedString = format!("{} — {}", running.label, headline(warning)).into();
            if success_toast {
                window.push_notification(action_toast(NotificationType::Warning, message.clone()), cx);
            }
            Status::Note(message)
        } else {
            let message: SharedString = if let (Some(plan), Target::Repo { repo }) = (&report.history, &running.target) {
                format!("{} · {repo} · {}", running.label, plan.effect()).into()
            } else if let Some(message) = running.push_message {
                message
            } else if running.action == "tickets.status" {
                format!("{} — {} tickets moved", running.label, report.done.len()).into()
            } else {
                format!("{} — done", running.label).into()
            };
            if success_toast {
                let toast = if let (Some(plan), Target::Repo { repo }) = (&report.history, &running.target) {
                    history::toast(message.clone(), repo.clone(), &running.action, plan, cx.weak_entity())
                } else {
                    action_toast(NotificationType::Success, message.clone())
                };
                window.push_notification(toast, cx);
            }
            Status::Note(message)
        };
        self.menus.activity.truncate(500);
        self.menus.message = Some(message);
        if let Some(repo) = view_repo {
            // In a mixed plan Reveal may refer to a newly created ref. Rebuild only after the snapshot lands.
            for op in &report.views {
                if matches!(op, ViewOp::Reveal(_)) {
                    self.menus.reveal_after_snapshot = Some((repo.clone(), op.clone()));
                } else {
                    self.ui.apply(&repo, op.clone());
                }
            }
        }
        if let Some(done) = on_done {
            done(self, &report, window, cx);
        }
        self.invalidate_ticket_views(&report.written_trackers, window, cx);
        if report.ok() {
            use crate::model::feed::FeedOrigin;
            match (running.action.as_str(), &running.target) {
                ("ticket.comment", _) => {
                    for tracker in &report.written_trackers {
                        self.summary_request_origin(FeedOrigin::Tracker(tracker.clone()));
                    }
                }
                ("pr.comment" | "pr.approve" | "pr.merge" | "pr.decline", Target::PullRequest { repo, .. }) => {
                    self.summary_request_origin(FeedOrigin::Repo(repo.clone()));
                }
                _ => {}
            }
        }
        if running.lane != Lane::Free {
            self.refresh_edited_checkout(&running.target, window, cx);
        }
        self.refresh_with_detail(if fetch_forge { RefreshKind::Fetch } else { RefreshKind::Keep }, window, cx);
        self.start_ready_actions(window, cx);
        self.start_queued_fetches(window, cx);
        cx.notify();
    }

    pub(super) fn apply_pending_reveal(&mut self) {
        if let Some((repo, op)) = self.menus.reveal_after_snapshot.take() {
            self.ui.apply(&repo, op);
        }
    }

    pub(super) fn append_deploy_rows(&mut self, rows: Vec<deploy::Row>) {
        if rows.is_empty() {
            return;
        }
        for row in rows {
            let time = i64::try_from(row.at).ok().map_or_else(|| "—".to_owned(), time::local_clock).into();
            self.menus.automation.push_front(AutomationLine { row, time });
        }
        self.menus.automation.truncate(500);
        // Keep the global history limit; update the visible indices on append or desk change, not on paint.
        let desk = self.session.as_ref().and_then(|session| chosen_desk(&session.config, self.desk.as_deref()));
        self.menus.index_deploy_history(desk);
    }

    pub(super) fn rebuild_deploy_waiting(&mut self, state: &State) {
        self.menus.waiting.clear();
        self.menus.waiting_keys.clear();
        let Some(session) = &self.session else { return };
        let loaded = self.tickets.all();
        if loaded.is_empty() || !session.config.deploys().any(|(_, _, rule)| rule.enabled) {
            return;
        }
        let tickets: BTreeMap<_, _> = loaded.iter().map(|ticket| (&ticket.key, &ticket.status)).collect();
        let prs: Vec<_> = self.snapshot.repos.iter().flat_map(|repo| repo.prs.iter().map(|pr| (repo.id.clone(), pr.clone()))).collect();
        for (desk, project, rule) in session.config.deploys() {
            #[cfg(test)]
            {
                self.menus.waiting_queries += 1;
            }
            for waiting in automation::waiting(&project.key, rule, &prs, state) {
                let Some(status) = tickets.get(&waiting.key) else {
                    continue;
                };
                // Match apply's cheap status checks. Whether a transition is available
                // is only known once the poll reads the provider.
                if status.category == StatusCategory::Done || status.name.eq_ignore_ascii_case(&waiting.status) {
                    continue;
                }
                let time = waiting.merged_at.map_or_else(|| "—".to_owned(), time::local_day_clock).into();
                self.menus.waiting_keys.insert(waiting.key.clone());
                self.menus.waiting.entry(desk.name.clone()).or_default().push(WaitingLine {
                    waiting,
                    time,
                    rule: format!("Deploy to {}", rule.branch).into(),
                    from: status.name.clone().into(),
                });
            }
        }
        for lines in self.menus.waiting.values_mut() {
            lines.sort_by_key(|line| (line.waiting.merged_at.is_none(), line.waiting.merged_at));
        }
    }

    pub(super) fn toggle_activity(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.menus.show_activity && self.menus.log_focus.as_ref().is_some_and(|focus| focus.contains_focused(window, cx)) {
            if self.git_tab_visible()
                && self.git_action_footer().1.is_some()
                && let Some(focus) = &self.git_log_view.footer
            {
                focus.focus(window, cx);
            } else {
                self.work.focus.focus(window, cx);
            }
        }
        self.menus.show_activity = !self.menus.show_activity;
        cx.notify();
    }

    pub(super) fn show_activity(&mut self, cx: &mut Context<Self>) {
        self.menus.show_activity = true;
        self.menus.log_tab = LogTab::Activity;
        cx.notify();
    }

    pub(super) fn show_reviews_log(&mut self, cx: &mut Context<Self>) {
        self.menus.show_activity = true;
        self.menus.log_tab = LogTab::Reviews;
        cx.notify();
    }

    pub(super) fn render_activity_toggle(&self, cx: &Context<Self>) -> Button {
        Button::new("menu-activity-toggle")
            .accessibility_id("menu-activity-toggle")
            .ghost()
            .small()
            .icon(IconName::PanelBottom)
            .selected(self.menus.show_activity)
            .tooltip("Activity log (⌘L)")
            .accessibility_label("Activity log")
            .on_click(cx.listener(|desk, _, window, cx| desk.toggle_activity(window, cx)))
    }

    pub(super) fn git_tab_visible(&self) -> bool {
        self.menus.show_activity && self.menus.log_tab == LogTab::Git
    }

    pub(super) fn git_action_footer(&self) -> (usize, Option<model::git_logs::RunId>) {
        self.session
            .as_ref()
            .zip(self.desk())
            .map_or((0, None), |(session, desk)| session.backend.git.logs.action_footer(&desk.name, self.menus.running.first_key_value().map(|(&id, _)| id)))
    }

    pub(super) fn render_action_status(&mut self, cx: &Context<Self>) -> Option<AnyElement> {
        let (_, job) = self.menus.running.first_key_value()?;
        let remaining = self.menus.running.len() + self.menus.pending.len() - 1;
        let row = h_flex()
            .gap_2()
            .min_w_0()
            .child(Spinner::new().small())
            .child(div().truncate().child(job.label.clone()))
            .when(remaining > 0, |row| row.child(div().text_color(cx.theme().muted_foreground).child(format!("+{remaining}"))));
        let Some(run) = self.git_action_footer().1 else { return Some(row.into_any_element()) };
        let aria = match &job.lane {
            Lane::Repo(repo) if !job.label.ends_with(&format!(" · {repo}")) => format!("Show Git logs for {} in {repo}", job.label.trim_end_matches('…')),
            _ => format!("Show Git logs for {}", job.label.trim_end_matches('…')),
        };
        let focus = self.git_log_view.footer.get_or_insert_with(|| cx.focus_handle());
        Some(
            Button::new("footer-open-git-log")
                .accessibility_id("footer-open-git-log")
                .accessibility_label(aria.clone())
                .ghost()
                .compact()
                .small()
                .h(super::FOOTER_ICON_BUTTON_H)
                .max_w_full()
                .track_focus(focus)
                .tooltip(aria)
                .child(row)
                .on_click(cx.listener(move |desk, _, window, cx| {
                    if let Some(name) = desk.desk().map(|desk| desk.name.clone()) {
                        desk.menus.show_activity = true;
                        desk.menus.log_tab = LogTab::Git;
                        desk.git_log_view.open(&name, run, window, cx);
                        cx.notify();
                    }
                }))
                .into_any_element(),
        )
    }

    pub(super) fn render_activity(&mut self, cx: &Context<Self>) -> Option<AnyElement> {
        if !self.menus.show_activity {
            return None;
        }
        let focus = self.menus.log_focus.get_or_insert_with(|| cx.focus_handle()).clone();
        let name = self.desk().map(|desk| desk.name.as_str());
        let waiting = name.map_or(0, |name| self.menus.waiting_for(name).len());
        let git_running = self.git_action_footer().0;
        let git = if git_running == 0 { "Git logs".into() } else { format!("Git logs · {git_running} running") };
        let label = if waiting == 0 { "Automation".into() } else { format!("Automation · {waiting} waiting") };
        let running = self.review_running_count();
        let reviews = if running == 0 { "Reviews".into() } else { format!("Reviews · {running} running") };
        let tabs = TabBar::new("log-tabs")
            .underline()
            .small()
            .size_full()
            .selected_index(self.menus.log_tab.index())
            .children(LogTab::ORDER.map(|tab| match tab {
                LogTab::Activity => desk_tab("Activity").accessibility_id("log-tab-activity"),
                LogTab::Git => desk_tab(git.clone()).accessibility_id("log-tab-git"),
                LogTab::Automation => desk_tab(label.clone()).accessibility_id("log-tab-automation"),
                LogTab::Reviews => desk_tab(reviews.clone()).accessibility_id("log-tab-reviews"),
            }))
            .on_click(cx.listener(|desk, index: &usize, _, cx| {
                if let Some(tab) = LogTab::ORDER.get(*index) {
                    desk.menus.log_tab = *tab;
                    cx.notify();
                }
            }));
        let content = match self.menus.log_tab {
            LogTab::Activity => self.render_activity_lines(cx),
            LogTab::Git => self.render_git_logs(cx),
            LogTab::Automation => self.render_automation(name, cx),
            LogTab::Reviews => self.render_reviews(cx),
        };
        Some(
            v_flex()
                .id("desk-activity")
                .accessibility_id("desk-activity")
                .test_support()
                .role(Role::Group)
                .aria_label("Activity, Git logs, Automation and Reviews")
                .track_focus(&focus)
                .w_full()
                .h_48()
                .flex_shrink_0()
                .border_t_1()
                .border_color(cx.theme().border)
                .child(div().id("log-tab-strip").test_support().w_full().h_7().flex_none().px_3().child(tabs))
                .child(content)
                .into_any_element(),
        )
    }

    fn render_activity_lines(&self, cx: &Context<Self>) -> AnyElement {
        let owner = cx.entity().downgrade();
        let list = uniform_list("menu-activity-rows", self.menus.activity.len(), move |range, _, cx| {
            let Some(owner) = owner.upgrade() else {
                return Vec::new();
            };
            let theme = cx.theme();
            let log = &owner.read(cx).menus.activity;
            range
                .filter_map(|ix| log.get(ix).map(|line| (ix, line)))
                .map(|(ix, line)| {
                    let failure = line.failure.clone();
                    h_flex()
                        .id(ix)
                        .h_6()
                        .px_3()
                        .gap_2()
                        .text_size(ROW_META_FONT)
                        .text_color(theme.muted_foreground)
                        .child(div().id("activity-time").test_support().flex_shrink_0().font_family(theme.mono_font_family.clone()).child(line.time.clone()))
                        .child(div().child("·"))
                        .child(div().flex_shrink_0().child(line.label.clone()))
                        .child(div().child("·"))
                        .child(
                            div()
                                .id("activity-step")
                                .test_support()
                                .min_w_0()
                                .truncate()
                                .role(Role::Label)
                                .aria_label(line.step.clone())
                                .when(failure.is_some(), |line| line.text_color(theme.danger))
                                .child(line.step.clone()),
                        )
                        .when_some(failure, |row, (_, detail)| row.tooltip(move |window, cx| Tooltip::new(detail.clone()).build(window, cx)))
                        .into_any_element()
                })
                .collect()
        })
        .size_full()
        .track_scroll(&self.menus.activity_scroll);
        div()
            .id("menu-activity-log")
            .test_support()
            .w_full()
            .flex_1()
            .min_h_0()
            .when(self.menus.activity.is_empty(), |panel| {
                panel.child(div().px_3().py_2().text_size(ROW_META_FONT).text_color(cx.theme().muted_foreground).child("No activity yet"))
            })
            .when(!self.menus.activity.is_empty(), |panel| panel.child(list))
            .into_any_element()
    }

    fn open_deploy_automation(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_settings(settings::Section::Automation, window, cx);
    }

    fn render_automation(&self, name: Option<&str>, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let rules = &self.menus.deploy_rules;
        let rows = name.map_or(0, |name| self.menus.waiting_for(name).len() + self.menus.automation_in_desk.len());
        let no_rules: SharedString = name.map_or_else(|| "No deploy rule is on".to_owned(), |name| format!("No deploy rule is on in {name}")).into();
        let list_name = name.map(str::to_owned);
        let owner = cx.entity().downgrade();
        let list = uniform_list("menu-automation-rows", rows, move |range, _, cx| {
            let Some((owner, name)) = owner.upgrade().zip(list_name.as_deref()) else {
                return Vec::new();
            };
            let log = &owner.read(cx).menus;
            let waiting_lines = log.waiting_for(name);
            let finished = &log.automation_in_desk;
            let theme = cx.theme();
            range
                .filter_map(|ix| {
                    let (time, key, rule, (repo, pr), from, to, result, tag, note, error) = if let Some(line) = waiting_lines.get(ix) {
                        let waiting = &line.waiting;
                        (
                            &line.time,
                            &waiting.key,
                            line.rule.clone(),
                            (waiting.repo.as_str(), waiting.pr),
                            Some(line.from.as_ref()),
                            waiting.status.as_str(),
                            "waiting",
                            Tag::info().outline(),
                            Some(format!("for the deploy message · #{}", waiting.pr)),
                            false,
                        )
                    } else {
                        let line = &log.automation[*finished.get(ix - waiting_lines.len())?];
                        let row = &line.row;
                        let (result, tag, note, error) = match &row.outcome {
                            Outcome::Moved => ("moved", Tag::success(), None, false),
                            Outcome::Skipped(reason) => ("skipped", Tag::secondary(), Some(reason.clone()), false),
                            Outcome::Failed(reason) => ("failed", Tag::danger(), Some(reason.clone()), true),
                        };
                        (
                            &line.time,
                            &row.key,
                            format!("Deploy to {}", row.branch).into(),
                            (row.repo.as_str(), row.pr),
                            row.from.as_deref(),
                            row.to.as_str(),
                            result,
                            tag,
                            note,
                            error,
                        )
                    };
                    let key: SharedString = key.to_string().into();
                    let rule_details: SharedString = format!("{rule} · {repo}#{pr}").into();
                    Some(
                        h_flex()
                            .id(SharedString::from(format!("automation-row-{ix}")))
                            .test_support()
                            .h_6()
                            .px_3()
                            .gap_2()
                            .text_size(ROW_META_FONT)
                            .child(
                                div()
                                    .id(SharedString::from(format!("automation-time-{ix}")))
                                    .test_support()
                                    .aria_label(time.clone())
                                    .w(px(96.))
                                    .flex_shrink_0()
                                    .font_family(theme.mono_font_family.clone())
                                    .text_color(theme.muted_foreground)
                                    .child(time.clone()),
                            )
                            .child(
                                div()
                                    .id(SharedString::from(format!("automation-ticket-{ix}")))
                                    .test_support()
                                    .aria_label(key.clone())
                                    .w(px(88.))
                                    .flex_shrink_0()
                                    .truncate()
                                    .font_family(theme.mono_font_family.clone())
                                    .child(key),
                            )
                            .child(
                                div()
                                    .id(SharedString::from(format!("automation-row-rule-{ix}")))
                                    .w(px(168.))
                                    .flex_shrink_0()
                                    .truncate()
                                    .tooltip(move |window, cx| Tooltip::new(rule_details.clone()).build(window, cx))
                                    .child(rule),
                            )
                            .child(
                                h_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .gap_1()
                                    .overflow_hidden()
                                    .when_some(from, |text, from| {
                                        text.child(div().min_w_0().truncate().text_color(theme.muted_foreground).child(from.to_owned()))
                                    })
                                    .child(div().flex_shrink_0().text_color(theme.muted_foreground).child("→"))
                                    .child(div().min_w_0().truncate().child(to.to_owned())),
                            )
                            .child(
                                div()
                                    .id(SharedString::from(format!("automation-result-{ix}")))
                                    .test_support()
                                    .aria_label(result)
                                    .child(tag.small().child(result)),
                            )
                            .when_some(note, |row, note| {
                                let note: SharedString = note.into();
                                row.child(
                                    div()
                                        .id(SharedString::from(format!("automation-note-{ix}")))
                                        .max_w_48()
                                        .min_w_0()
                                        .truncate()
                                        .text_color(if error { theme.danger } else { theme.muted_foreground })
                                        .when(error, |text| {
                                            text.tooltip({
                                                let note = note.clone();
                                                move |window, cx| Tooltip::new(note.clone()).build(window, cx)
                                            })
                                        })
                                        .child(note),
                                )
                            })
                            .into_any_element(),
                    )
                })
                .collect()
        })
        .flex_1()
        .min_h_0()
        .track_scroll(&self.menus.automation_scroll);
        v_flex()
            .id("menu-automation-log")
            .test_support()
            .w_full()
            .flex_1()
            .min_h_0()
            .pt_2()
            .when_some(self.deploy_problem.clone(), |panel, problem| {
                panel.child(
                    h_flex()
                        .h_6()
                        .flex_shrink_0()
                        .px_3()
                        .gap_2()
                        .text_size(ROW_META_FONT)
                        .text_color(theme.warning)
                        .child(Icon::new(IconName::TriangleAlert).small())
                        .child(div().min_w_0().truncate().child(format!("Slack: {problem}"))),
                )
            })
            .children(rules.iter().take(2).enumerate().map(|(row, (ix, sentence))| {
                let tooltip = sentence.clone();
                h_flex()
                    .h_6()
                    .flex_shrink_0()
                    .px_3()
                    .gap_2()
                    .text_size(ROW_META_FONT)
                    .text_color(theme.muted_foreground)
                    .child(
                        div()
                            .id(SharedString::from(format!("automation-rule-{ix}")))
                            .test_support()
                            .role(Role::Label)
                            .aria_label(sentence.clone())
                            .h_6()
                            .line_height(px(24.))
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .tooltip(move |window, cx| Tooltip::new(tooltip.clone()).build(window, cx))
                            .child(sentence.clone()),
                    )
                    .when(row == 1 && rules.len() > 2, |line| {
                        let more = Button::new("automation-rules-more")
                            .ghost()
                            .xsmall()
                            .desk_label(format!("+{} more", rules.len() - 2))
                            .flex_none()
                            .on_click(cx.listener(|desk, _, window, cx| desk.open_deploy_automation(window, cx)));
                        line.child(more)
                    })
            }))
            .when(rules.is_empty(), |panel| {
                panel.child(
                    h_flex()
                        .h_7()
                        .flex_shrink_0()
                        .px_3()
                        .gap_2()
                        .text_size(ROW_META_FONT)
                        .text_color(theme.muted_foreground)
                        .child(div().id("automation-no-rules").test_support().role(Role::Label).aria_label(no_rules.clone()).child(no_rules.clone()))
                        .child(Button::new("log-open-settings").ghost().small().desk_label("Open settings").on_click(cx.listener(|desk, _, window, cx| {
                            desk.open_deploy_automation(window, cx);
                        }))),
                )
            })
            .when(!rules.is_empty() && rows == 0, |panel| {
                panel.child(
                    div()
                        .id("automation-empty")
                        .test_support()
                        .role(Role::Label)
                        .aria_label("Nothing moved yet")
                        .px_3()
                        .py_2()
                        .text_size(ROW_META_FONT)
                        .text_color(theme.muted_foreground)
                        .child("Nothing moved yet"),
                )
            })
            .when(rows != 0, |panel| panel.child(list))
            .into_any_element()
    }
}

struct ActionCompletion {
    sync: Option<sync::Failure>,
    fetch_forge: bool,
    view_repo: Option<String>,
    success_toast: bool,
    on_done: Option<OnDone>,
}

struct ActionForm {
    desk: WeakEntity<HjDesk>,
    target: BoundTarget,
    action: String,
    fields: Vec<FormField>,
    repositories: Option<StartRepositories>,
    team_presets: Option<Vec<TeamPreset>>,
    error: Option<String>,
    submitted: bool,
    _subscriptions: Vec<Subscription>,
}

struct FormField {
    key: String,
    label: String,
    value: FormValue,
}

enum FormValue {
    Text(Entity<InputState>),
    Branch(BranchPicker),
    Multiline(Entity<TextareaState>),
    Check { checked: bool, disabled: bool },
    Choice { options: Vec<String>, selected: String },
}

impl FormField {
    fn checked(&self) -> bool {
        matches!(self.value, FormValue::Check { checked: true, disabled: false })
    }

    fn set_checked(&mut self, value: bool) {
        if let FormValue::Check { checked, disabled: false } = &mut self.value {
            *checked = value;
        }
    }
}

const BASE_COLUMN: Pixels = px(88.);
const WT_COLUMN: Pixels = px(28.);
const SERVER_COLUMN: Pixels = px(40.);
const AGENT_COLUMN: Pixels = px(36.);
const TEAM_REPOSITORY_WARNING: &str = "Select Agent for only one repository.";

struct StartRepositories {
    desk_repo_count: usize,
    rows: Vec<StartRepoRow>,
    by_project: BTreeMap<String, Vec<usize>>,
}

struct StartRepoRow {
    id: String,
    desk_ordinal: usize,
    selection: usize,
    cells: StartRepoCells,
}

enum StartRepoCells {
    Available { base: usize, worktree: usize, server: Option<usize>, agent: usize },
    AlreadyStarted { branches: String },
}

impl StartRepositories {
    fn new(desk: &HjDesk, target: &Target, fields: &mut [FormField]) -> Option<Self> {
        let configured = desk.desk()?;
        let config = &desk.session.as_ref()?.config;
        let tickets = match target {
            Target::Ticket { ticket, .. } => std::slice::from_ref(ticket),
            Target::Tickets { tickets } => tickets.as_slice(),
            _ => return None,
        };
        let keys = tickets.iter().map(|ticket| &ticket.key).collect::<BTreeSet<_>>();
        let mut started = BTreeMap::<_, BTreeSet<_>>::new();
        for item in desk.snapshot.items.iter().filter(|item| item.tickets.iter().any(|key| keys.contains(key))) {
            started.entry(item.repo.as_str()).or_default().insert(item.branch.as_str());
        }
        let index = fields.iter().enumerate().map(|(ix, field)| (field.key.as_str(), ix)).collect::<BTreeMap<_, _>>();
        let rows: Vec<_> = configured
            .repos
            .iter()
            .enumerate()
            .filter_map(|(desk_ordinal, id)| {
                let selection = *index.get(format!("{}{id}", action::START_REPO_PREFIX).as_str())?;
                // MR-5's form owns which controls exist and what they default to.
                let cell = |label: &str| index.get(format!("{label}:{id}").as_str()).copied();
                let cells = if let (Some(base), Some(worktree), Some(agent)) = (cell("base"), cell("worktree"), cell("agent")) {
                    StartRepoCells::Available { base, worktree, server: cell("server"), agent }
                } else {
                    let branches = started.get(id.as_str()).into_iter().flatten().copied().collect::<Vec<_>>().join("\n");
                    StartRepoCells::AlreadyStarted { branches }
                };
                Some(StartRepoRow { id: id.clone(), desk_ordinal, selection, cells })
            })
            .collect();
        let by_project = tickets
            .iter()
            .map(|ticket| ticket.key.project())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .map(|project| {
                let mapped =
                    rows.iter().enumerate().filter(|(_, row)| config.repo(&row.id).is_some_and(|repo| repo.in_project(project))).map(|(ix, _)| ix).collect();
                (project.to_owned(), mapped)
            })
            .collect();
        let repos = Self { desk_repo_count: configured.repos.len(), rows, by_project };
        repos.apply_defaults(config, fields);
        Some(repos)
    }

    fn apply_defaults(&self, config: &Config, fields: &mut [FormField]) {
        let mut selected = BTreeSet::new();
        for (project, mapped) in &self.by_project {
            let available = || mapped.iter().copied().filter(|ix| matches!(self.rows[*ix].cells, StartRepoCells::Available { .. }));
            let remembered = config.last_start_repos.get(project);
            let mut saved = available().filter(|ix| remembered.is_some_and(|ids| ids.contains(&self.rows[*ix].id))).peekable();
            if saved.peek().is_some() {
                selected.extend(saved);
            } else {
                selected.extend(available());
            }
        }
        // Keep a remembered preset usable even when its previous Repository is no longer available.
        let preset =
            fields.iter().any(|field| field.key == "agent" && matches!(&field.value, FormValue::Choice { selected, .. } if selected.starts_with("preset:")));
        for (ix, row) in self.rows.iter().enumerate() {
            fields[row.selection].set_checked(selected.contains(&ix));
            if preset && let StartRepoCells::Available { agent, .. } = row.cells {
                fields[agent].set_checked(selected.first() == Some(&ix));
            }
        }
    }

    fn remembered(&self, fields: &[FormField]) -> BTreeMap<String, Vec<String>> {
        self.by_project
            .iter()
            .map(|(project, mapped)| {
                let ids = mapped.iter().map(|ix| &self.rows[*ix]).filter(|row| fields[row.selection].checked()).map(|row| row.id.clone()).collect();
                (project.clone(), ids)
            })
            .collect()
    }

    fn agent_count(&self, fields: &[FormField]) -> usize {
        self.rows
            .iter()
            .filter(|row| fields[row.selection].checked() && matches!(row.cells, StartRepoCells::Available { agent, .. } if fields[agent].checked()))
            .count()
    }
}

impl HjDesk {
    fn remember_start_defaults(&mut self, agent: String, repos: BTreeMap<String, Vec<String>>, path: PathBuf, window: &Window, cx: &mut Context<Self>) {
        let previous = self.menus.save_start_defaults.take();
        self.menus.save_start_defaults = Some(cx.spawn_in(window, async move |desk, cx| {
            if let Some(previous) = previous {
                previous.await;
            }
            let config_path = path.clone();
            let (saved_agent, saved_repos) = (agent.clone(), repos.clone());
            let result = cx
                .background_spawn(async move {
                    let before = Config::load(&path)?;
                    let mut draft = before.clone();
                    draft.last_start_agent = Some(saved_agent);
                    draft.last_start_repos.extend(saved_repos);
                    if draft != before && !settings::persist_settings(&path, &before, &before, &draft)? {
                        bail!("the settings file changed");
                    }
                    Ok::<_, anyhow::Error>(())
                })
                .await;
            let _ = desk.update_in(cx, |desk, window, cx| match result {
                Ok(()) => {
                    if let Some(session) = desk.session.as_mut().filter(|session| session.backend.config_path == config_path) {
                        let config = Arc::make_mut(&mut session.config);
                        config.last_start_agent = Some(agent);
                        config.last_start_repos.extend(repos);
                    }
                }
                Err(error) => desk.action_error(format!("Could not remember Start Work defaults: {error:#}"), window, cx),
            });
        }));
    }

    fn start_details(&self, target: &Target) -> Vec<(Ticket, Vec<Comment>)> {
        let Some(session) = &self.session else { return vec![] };
        let tickets = match target {
            Target::Ticket { ticket, .. } => std::slice::from_ref(ticket),
            Target::Tickets { tickets } => tickets.as_slice(),
            _ => return vec![],
        };
        let visible = self.start_ticket_detail(target);
        tickets
            .iter()
            .filter_map(|ticket| {
                if let Some((detail, comments)) = visible.as_ref().filter(|(detail, _)| detail.key == ticket.key && detail.source == ticket.source) {
                    return Some((detail.clone(), comments.clone()));
                }
                let source = session.backend.trackers.source_for_ticket(&ticket.key, ticket.source.as_ref()).ok()?;
                let connection = model::TicketConnection::from_source(&session.config, source)?;
                let mut detail = self.snapshot.ticket_detail(&ticket.key, &connection)?;
                if detail.ticket.updated != ticket.updated {
                    return None;
                }
                detail.ticket.source.clone_from(&ticket.source);
                Some((detail.ticket, detail.comments))
            })
            .collect()
    }

    fn open_action_form(&mut self, target: BoundTarget, mut item: MenuItem, window: &mut Window, cx: &mut Context<Self>) {
        let commit_title = self.session.as_ref().and_then(|session| {
            let env = self.snapshot.env(&session.config);
            let prefill = action::PrTitle::for_action(&item.id, &target.target, &env)?;
            let field = item.form.iter_mut().find(|field| field.key == "title")?;
            if let Some(title) = prefill.ticket_title(|key| match &target.target {
                Target::Ticket { ticket, .. } if ticket.key == *key => Some(ticket.title.as_str()),
                _ => self.snapshot.cached_ticket_title(key, &session.config),
            }) {
                field.initial = title;
                return None;
            }
            let repo = self.snapshot.repo_env(&prefill.repo)?;
            let range = format!("{}..{}", repo.base, prefill.revision);
            Some((prefill, session.backend.runner.clone(), repo.path.clone(), range, field.initial.clone()))
        });
        let desk = cx.entity().downgrade();
        let multi = item.id == action::START_WORK;
        let start_work = action::is_start_work(&item.id);
        let title = item.label.trim_end_matches('…').to_owned();
        let batch = matches!(&target.target, Target::PullRequests { .. }) && item.id == action::REVIEW_PULL_REQUESTS;
        let ok_text = match &target.target {
            Target::PullRequests { prs } if batch && prs.len() == 1 => "Start 1 review".into(),
            Target::PullRequests { prs } if batch => format!("Start {} reviews", prs.len()),
            _ => verb(&title),
        };
        let form = cx.new(|cx: &mut Context<ActionForm>| {
            let mut subscriptions = Vec::new();
            let mut fields: Vec<_> = item
                .form
                .into_iter()
                .map(|field| {
                    let value = match field.kind {
                        FieldKind::Text => {
                            let input = cx.new(|cx| InputState::new(window, cx).default_value(field.initial));
                            subscriptions.push(cx.subscribe_in(&input, window, |form, _, event: &InputEvent, window, cx| {
                                if matches!(event, InputEvent::PressEnter { .. }) {
                                    cx.stop_propagation();
                                    if form.submit(window, cx) {
                                        window.close_dialog(cx);
                                    }
                                }
                            }));
                            FormValue::Text(input)
                        }
                        FieldKind::Branch { repo, scope } => {
                            let data = self.snapshot.repos.iter().find(|data| data.id == repo);
                            let branches = data.map_or(&[][..], |data| data.branches.as_slice());
                            let names = if field.key == "target" { BranchNames::PullRequest } else { BranchNames::Refs(scope) };
                            FormValue::Branch(BranchPicker::for_field(branches, names, &field.initial, window, cx))
                        }
                        FieldKind::Multiline => {
                            let input = cx.new(|cx| {
                                let state = TextareaState::new(window, cx).auto_grow(2, 6).default_value(field.initial);
                                if field.key == "task" { state.placeholder("Optional · Ticket context is included") } else { state }
                            });
                            subscriptions.push(cx.subscribe_in(&input, window, |form, _, event: &InputEvent, window, cx| {
                                if matches!(event, InputEvent::PressEnter { secondary: true, .. }) {
                                    cx.stop_propagation();
                                    if form.submit(window, cx) {
                                        window.close_dialog(cx);
                                    }
                                }
                            }));
                            FormValue::Multiline(input)
                        }
                        kind @ (FieldKind::Check | FieldKind::ReadOnlyCheck) => {
                            FormValue::Check { checked: field.initial == "true", disabled: kind == FieldKind::ReadOnlyCheck }
                        }
                        FieldKind::Choice(options) => FormValue::Choice { options, selected: field.initial },
                    };
                    FormField { key: field.key, label: field.label, value }
                })
                .collect();
            let repositories = multi.then(|| StartRepositories::new(self, &target.target, &mut fields)).flatten();
            ActionForm { desk, target, action: item.id, fields, repositories, team_presets: None, error: None, submitted: false, _subscriptions: subscriptions }
        });
        let preset_loader = || {
            if !start_work {
                return None;
            }
            let form = form.read(cx);
            let repo = form
                .action
                .split_once(':')
                .map(|(_, repo)| repo)
                .or_else(|| form.repositories.as_ref()?.rows.iter().find(|row| form.fields[row.selection].checked()).map(|row| row.id.as_str()))?;
            let runner = self.session.as_ref()?.backend.runner.clone();
            let path = self.snapshot.repo_env(repo)?.path.clone();
            Some((runner, path))
        };
        if let Some((runner, path)) = preset_loader() {
            form.update(cx, |_, cx| {
                cx.spawn(async move |form, cx| {
                    let presets = cx.background_spawn(async move { team_presets(runner.as_ref(), &path) }).await.unwrap_or_default();
                    let _ = form.update(cx, |form, cx| {
                        form.set_team_presets(presets);
                        cx.notify();
                    });
                })
                .detach();
            });
        } else if start_work {
            form.update(cx, |form, _| form.set_team_presets(Vec::new()));
        }
        if let Some((prefill, runner, path, range, initial)) = commit_title {
            form.update(cx, |_, cx| {
                cx.spawn_in(window, async move |form, cx| {
                    let title = cx
                        .background_spawn(async move {
                            let commits = git::log(runner.as_ref(), &path, &["--end-of-options", &range], 1).ok()?;
                            prefill.commit_title(&commits.first()?.subject)
                        })
                        .await;
                    let Some(title) = title else { return };
                    let _ = form.update_in(cx, |form, window, cx| {
                        let Some(FormValue::Text(input)) = form.fields.iter().find(|field| field.key == "title").map(|field| &field.value) else { return };
                        if !form.submitted && input.read(cx).value() == initial {
                            input.update(cx, |input, cx| input.set_value(title, window, cx));
                        }
                    });
                })
                .detach();
            });
        }
        let initial_focus = form.read(cx).fields.first().and_then(|field| match &field.value {
            FormValue::Text(input) => Some(input.read(cx).focus_handle(cx)),
            FormValue::Branch(picker) => Some(picker.focus_handle(cx)),
            FormValue::Multiline(input) => Some(input.read(cx).focus_handle(cx)),
            _ => None,
        });
        window.open_dialog(cx, move |dialog, _, cx| {
            let submit_disabled = (start_work || batch) && !form.read(cx).can_submit();
            let preset_blocked = form.read(cx).preset_blocked();
            let submit = form.clone();
            let confirm = form.clone();
            dialog
                .title(title.clone())
                .w(px(if multi {
                    520.
                } else if batch {
                    420.
                } else {
                    480.
                }))
                .child(form.clone())
                .footer(
                    DialogFooter::new()
                        .child(
                            Button::new("menu-form-cancel")
                                .accessibility_id("menu-form-cancel")
                                .desk_label("Cancel")
                                .outline()
                                .on_click(|_, window, cx| window.close_dialog(cx)),
                        )
                        .child(
                            Button::new("menu-form-submit")
                                .accessibility_id("menu-form-submit")
                                .desk_label(ok_text.clone())
                                .primary()
                                .disabled(submit_disabled)
                                .when(preset_blocked, |button| button.tooltip(TEAM_REPOSITORY_WARNING))
                                .on_click(move |_, window, cx| {
                                    if submit.update(cx, |form, cx| form.submit(window, cx)) {
                                        window.close_dialog(cx);
                                    }
                                }),
                        ),
                )
                .on_ok(move |_, window, cx| confirm.update(cx, |form, cx| form.submit(window, cx)))
        });
        if let Some(focus) = initial_focus {
            focus.focus(window, cx);
        }
    }
}

impl ActionForm {
    fn agent_choice(&self) -> Option<(&[String], &String)> {
        self.fields.iter().find_map(|field| match (field.key.as_str(), &field.value) {
            ("agent", FormValue::Choice { options, selected }) => Some((options.as_slice(), selected)),
            _ => None,
        })
    }

    fn has_team(presets: &[TeamPreset], choice: &str) -> bool {
        choice.strip_prefix("preset:").is_some_and(|id| presets.iter().any(|preset| preset.id == id))
    }

    fn set_team_presets(&mut self, presets: Vec<TeamPreset>) {
        if let Some(FormValue::Choice { options, selected }) = self.fields.iter_mut().find(|field| field.key == "agent").map(|field| &mut field.value)
            && !options.contains(selected)
            && !Self::has_team(&presets, selected)
            && let Some(default) = options.iter().find(|choice| *choice == "claude").or_else(|| options.first())
        {
            selected.clone_from(default);
        }
        self.team_presets = Some(presets);
    }

    fn preset_blocked(&self) -> bool {
        self.agent_choice().is_some_and(|(_, selected)| selected.starts_with("preset:"))
            && self.repositories.as_ref().is_some_and(|repos| repos.agent_count(&self.fields) != 1)
    }

    fn can_submit(&self) -> bool {
        !self.submitted
            && self.agent_choice().is_none_or(|(options, selected)| {
                options.contains(selected) || self.team_presets.as_deref().is_some_and(|presets| Self::has_team(presets, selected))
            })
            && !self.preset_blocked()
            && self.repositories.as_ref().is_none_or(|repos| repos.rows.iter().any(|row| self.fields[row.selection].checked()))
    }

    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.can_submit() {
            return false;
        }
        let answers: Answers = self
            .fields
            .iter()
            .map(|field| {
                let text = match &field.value {
                    FormValue::Text(input) => input.read(cx).value().to_string(),
                    FormValue::Branch(picker) => picker.value(cx).to_owned(),
                    FormValue::Multiline(input) => input.read(cx).value().to_string(),
                    FormValue::Check { checked, .. } => checked.to_string(),
                    FormValue::Choice { selected, .. } => selected.clone(),
                };
                (field.key.to_owned(), text)
            })
            .collect();
        let Some(desk) = self.desk.upgrade() else {
            return true;
        };
        let mut target = self.target.clone();
        if action::is_start_work(&self.action) {
            target.start_details = desk.read(cx).start_details(&target.target);
        }
        match desk.read(cx).prepare_action(&target, &self.action, &answers) {
            Ok(prepared) => {
                self.submitted = true;
                let repos = self.repositories.as_ref().map_or_else(BTreeMap::new, |repos| repos.remembered(&self.fields));
                window.defer(cx, move |window, cx| {
                    desk.update(cx, |desk, cx| {
                        #[cfg(test)]
                        desk.record_request(&target.target, &prepared.item.id, Some(&answers));
                        let on_done = if action::is_start_work(&prepared.item.id) {
                            if let Some(agent) = answers.get("agent") {
                                desk.remember_start_defaults(agent.clone(), repos, prepared.session.backend.config_path.clone(), window, cx);
                            }
                            desk.clear_ticket_selection_after_start(&target.target)
                        } else {
                            None
                        };
                        desk.confirm_or_run(target, answers, prepared, on_done, window, cx);
                    });
                });
                true
            }
            Err(error) => {
                self.error = Some(format!("{error:#}"));
                cx.notify();
                false
            }
        }
    }
}

fn form_field_id(key: &str) -> SharedString {
    format!("menu-field-{key}").into()
}

fn start_repo_column(width: Pixels) -> gpui_kit::Div {
    h_flex().w(width).flex_none()
}

impl ActionForm {
    fn batch_review_list(&self, cx: &Context<Self>) -> Option<impl IntoElement> {
        let Target::PullRequests { prs } = &self.target.target else { return None };
        let muted = cx.theme().muted_foreground;
        let note = format!(
            "Runs {} at a time. Each one needs a local worktree of its branch. Results stay on this Mac; nothing is posted to the pull requests.",
            hj_desk_core::review::MAX_RUNNING
        );
        Some(
            v_flex()
                .gap_3()
                .text_size(px(12.))
                .child(
                    v_flex()
                        .id("menu-form-list")
                        .accessibility_id("menu-form-list")
                        .test_support()
                        .role(Role::List)
                        .aria_label("Pull requests to review")
                        .max_h(px(8. * 24.))
                        .overflow_y_scroll()
                        .children(prs.iter().map(|(repo, pr)| {
                            let title = format!("#{} {}", pr.id, pr.title);
                            let target = format!("→ {}", pr.target);
                            let label = format!("{title} {target} · {repo}");
                            h_flex()
                                .id(SharedString::from(format!("menu-review-pr-{repo}-{}", pr.id)))
                                .test_support()
                                .h_6()
                                .flex_none()
                                .gap_2()
                                .role(Role::ListItem)
                                .aria_label(label.clone())
                                .tooltip(move |window, cx| Tooltip::new(label.clone()).build(window, cx))
                                .child(div().min_w_0().truncate().child(title))
                                .child(div().min_w_0().max_w(px(88.)).truncate().text_ellipsis_middle().child(target))
                                .child(div().flex_1())
                                .child(div().min_w_0().max_w(px(88.)).truncate().text_ellipsis_middle().text_color(muted).child(repo.clone()))
                        })),
                )
                .child(div().id("menu-form-note").test_support().role(Role::Label).aria_label(note.clone()).text_color(muted).child(note)),
        )
    }

    fn repository_checkbox(&self, ix: usize, disabled: bool, cx: &Context<Self>) -> Checkbox {
        let field = &self.fields[ix];
        Checkbox::new(form_field_id(&field.key)).small().checked(field.checked()).disabled(disabled).accessibility_label(field.label.clone()).on_click(
            cx.listener(move |form, value: &bool, _, cx| {
                form.fields[ix].set_checked(*value);
                cx.notify();
            }),
        )
    }

    fn team_picker(&self, field: usize, selected: &str, cx: &Context<Self>) -> impl IntoElement {
        const WIDTH: Pixels = px(208.);
        let active = selected.strip_prefix("preset:");
        let enabled = self.team_presets.as_ref().is_some_and(|presets| !presets.is_empty());
        let text = active.unwrap_or(match self.team_presets.as_deref() {
            None => "Loading teams…",
            Some([]) => "No teams available",
            Some(_) => "Select a team…",
        });
        let button = dropdown_trigger("menu-field-team")
            .small()
            .w(WIDTH)
            .dropdown_caret(true)
            .toggled(active.is_some())
            .accessibility_label(format!("Team: {text}"))
            .child(div().min_w_0().truncate().text_ellipsis_middle().child(text.to_owned()));
        let button = if active.is_some() { button.primary() } else { button.outline() };
        let control = if enabled {
            let owner = cx.entity().downgrade();
            button
                .dropdown_menu(move |mut popup, _, cx| {
                    let Some(form) = owner.upgrade() else { return popup };
                    let form = form.read(cx);
                    let active = form.agent_choice().and_then(|(_, selected)| selected.strip_prefix("preset:"));
                    popup = popup.min_w(WIDTH).max_w(WIDTH).max_h(px(200.)).scrollable(true);
                    for preset in form.team_presets.iter().flatten() {
                        let id = preset.id.clone();
                        let label = id.clone();
                        let label_id = SharedString::from(format!("team-preset-label-{id}"));
                        let help = preset.name.clone().filter(|name| *name != id).map_or_else(|| id.clone(), |name| format!("{id} · {name}"));
                        let value = format!("preset:{id}");
                        let owner = owner.clone();
                        popup = popup.item(
                            PopupMenuItem::element(move |_, _| {
                                let help = help.clone();
                                div()
                                    .id(label_id.clone())
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_ellipsis_middle()
                                    .child(label.clone())
                                    .tooltip(move |window, cx| Tooltip::new(help.clone()).build(window, cx))
                            })
                            .accessibility_label(id.clone())
                            .checked(active == Some(id.as_str()))
                            .on_click(move |_, _, cx| {
                                let _ = owner.update(cx, |form, cx| {
                                    if let FormValue::Choice { selected, .. } = &mut form.fields[field].value {
                                        selected.clone_from(&value);
                                    }
                                    cx.notify();
                                });
                            }),
                        );
                    }
                    popup
                })
                .into_any_element()
        } else {
            button.disabled(true).into_any_element()
        };
        h_flex().gap_2().child(div().text_size(ROW_META_FONT).font_medium().text_color(cx.theme().muted_foreground).child("Team:")).child(control)
    }

    fn repository_table(&self, repos: &StartRepositories, cx: &Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let is_dark = cx.theme().mode.is_dark();
        let heading = h_flex()
            .h_5()
            .gap_1()
            .text_size(ROW_META_FONT)
            .font_semibold()
            .text_color(muted)
            .child(div().flex_1().child("Repository"))
            .child(start_repo_column(BASE_COLUMN).child("Base"))
            .child(start_repo_column(WT_COLUMN).justify_center().child("WT"))
            .child(start_repo_column(SERVER_COLUMN).justify_center().child("Server"))
            .child(start_repo_column(AGENT_COLUMN).justify_center().child("Agent"));
        v_flex()
            .id("start-repositories")
            .accessibility_id("start-repositories")
            .test_support()
            .role(Role::Group)
            .aria_label("Repositories")
            .gap_1()
            .child(heading)
            .children(repos.rows.iter().map(|row| {
                let mark = super::repo_mark_color_at(repos.desk_repo_count, row.desk_ordinal, is_dark);
                self.repository_row(row, mark, cx)
            }))
            .when(self.preset_blocked(), |table| {
                table.child(
                    div()
                        .id("start-repositories-warning")
                        .accessibility_id("start-repositories-warning")
                        .test_support()
                        .role(Role::Status)
                        .aria_label(TEAM_REPOSITORY_WARNING)
                        .text_size(ROW_META_FONT)
                        .text_color(cx.theme().warning)
                        .child(TEAM_REPOSITORY_WARNING),
                )
            })
    }

    fn repository_row(&self, row: &StartRepoRow, mark: Option<gpui_kit::Hsla>, cx: &Context<Self>) -> impl IntoElement {
        let started = matches!(row.cells, StartRepoCells::AlreadyStarted { .. });
        let disabled = !self.fields[row.selection].checked();
        let lead = h_flex().flex_1().min_w_0().gap_2().child(self.repository_checkbox(row.selection, started, cx)).child(
            h_flex()
                .min_w_0()
                .gap_2()
                .when(started, |lead| lead.opacity(0.5))
                .when_some(mark, |lead, mark| lead.child(super::repo_mark_dot(mark)))
                .child(div().min_w_0().text_size(px(12.)).truncate().text_ellipsis_middle().child(row.id.clone())),
        );
        let columns = match &row.cells {
            StartRepoCells::Available { base, worktree, server, agent } => {
                let base = &self.fields[*base];
                let FormValue::Branch(picker) = &base.value else { unreachable!("Start Work Base field selects a branch") };
                let server = server.map_or_else(
                    || {
                        Checkbox::new(form_field_id(&format!("server:{}", row.id)))
                            .small()
                            .disabled(true)
                            .accessibility_label(format!("{} — No dev server", row.id))
                    },
                    |ix| self.repository_checkbox(ix, disabled, cx),
                );
                h_flex()
                    .flex_none()
                    .gap_1()
                    .child(start_repo_column(BASE_COLUMN).h_6().child(picker.control(form_field_id(&base.key), base.label.clone(), disabled, cx)))
                    .child(start_repo_column(WT_COLUMN).justify_center().child(self.repository_checkbox(*worktree, disabled, cx)))
                    .child(start_repo_column(SERVER_COLUMN).justify_center().child(server))
                    .child(start_repo_column(AGENT_COLUMN).justify_center().child(self.repository_checkbox(*agent, disabled, cx)))
                    .into_any_element()
            }
            StartRepoCells::AlreadyStarted { branches } => {
                let branches = branches.clone();
                div()
                    .id("already-started")
                    .test_support()
                    .w(BASE_COLUMN + WT_COLUMN + SERVER_COLUMN + AGENT_COLUMN + px(12.))
                    .flex_none()
                    .text_right()
                    .text_size(ROW_META_FONT)
                    .text_color(cx.theme().muted_foreground.opacity(0.5))
                    .aria_label(format!("Already started: {branches}"))
                    .child("Already started")
                    .tooltip(move |window, cx| {
                        let branches = branches.clone();
                        Tooltip::element(move |_, _| {
                            v_flex()
                                .id("start-repo-existing-branches")
                                .test_support()
                                .aria_label(branches.clone())
                                .children(branches.lines().map(|branch| div().child(branch.to_owned())))
                        })
                        .build(window, cx)
                    })
                    .into_any_element()
            }
        };
        let id = SharedString::from(format!("start-repository-{}", row.id));
        h_flex().id(id.clone()).accessibility_id(id).test_support().role(Role::Group).aria_label(row.id.clone()).h_7().gap_1().child(lead).child(columns)
    }
}

impl Render for ActionForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let danger = cx.theme().danger;
        let multi = self.repositories.is_some();
        let no_agent = self.agent_choice().is_some_and(|(_, selected)| selected == "none")
            || self.repositories.as_ref().is_some_and(|repos| repos.agent_count(&self.fields) == 0);
        v_flex()
            .id("menu-form")
            .accessibility_id("menu-form")
            .test_support()
            .role(Role::Group)
            .aria_label("Action form")
            .gap_3()
            .children(self.fields.iter().enumerate().filter(|(_, field)| !multi || !field.key.contains(':')).flat_map(|(ix, field)| {
                let id = form_field_id(&field.key);
                let label = || div().text_size(ROW_META_FONT).font_medium().text_color(muted).child(field.label.clone());
                let control = match &field.value {
                    FormValue::Text(input) => v_flex()
                        .gap_1()
                        .child(label())
                        .child(
                            Input::new(input)
                                .text_size(UI_FONT)
                                .id(id.clone())
                                .accessibility_id(id)
                                .aria_label(field.label.clone())
                                .when(multi, |input| input.small().text_size(px(12.)).font_family(cx.theme().mono_font_family.clone())),
                        )
                        .into_any_element(),
                    FormValue::Branch(picker) => {
                        v_flex().gap_1().child(label()).child(div().h_6().w_full().child(picker.control(id, field.label.clone(), false, cx))).into_any_element()
                    }
                    FormValue::Multiline(input) => v_flex()
                        .gap_1()
                        .child(label())
                        .child(
                            div().id(id.clone()).test_support().child(
                                Textarea::new(input)
                                    .accessibility_id(id)
                                    .disabled(field.key == "task" && no_agent)
                                    .text_size(if multi { gpui_kit::rems(12. / super::BASE_REM) } else { UI_FONT })
                                    .aria_label(field.label.clone()),
                            ),
                        )
                        .into_any_element(),
                    FormValue::Check { checked, disabled } => Checkbox::new(id.clone())
                        .accessibility_id(id)
                        .small()
                        .text_size(px(12.))
                        .label(field.label.clone())
                        .checked(*checked)
                        .disabled(*disabled)
                        .on_click(cx.listener(move |form, value: &bool, _, cx| {
                            form.fields[ix].set_checked(*value);
                            cx.notify();
                        }))
                        .into_any_element(),
                    FormValue::Choice { options, selected } if self.action == action::REVIEW_PULL_REQUESTS && options.len() == 1 => v_flex()
                        .gap_1()
                        .child(label())
                        .child(
                            div()
                                .id(id.clone())
                                .accessibility_id(id)
                                .test_support()
                                .role(Role::Label)
                                .aria_label(format!("Agent: {selected}"))
                                .text_size(px(12.))
                                .child(selected.clone()),
                        )
                        .into_any_element(),
                    FormValue::Choice { options, selected } => v_flex()
                        .gap_1()
                        .child(label())
                        .child(
                            h_flex()
                                .id(id.clone())
                                .accessibility_id(id.clone())
                                .test_support()
                                .role(Role::Group)
                                .aria_label(field.label.clone())
                                .gap_1()
                                .flex_wrap()
                                .children(options.iter().enumerate().map(|(option, text)| {
                                    let value = text.clone();
                                    let selected = text == selected;
                                    let option_id = SharedString::from(format!("{id}-{option}"));
                                    let button = Button::new(option_id.clone()).accessibility_id(option_id).small().toggled(selected);
                                    let button = if field.key == "agent" && selected { button.primary() } else { button.outline().selected(selected) };
                                    button.desk_label(text.clone()).on_click(cx.listener(move |form, _, _, cx| {
                                        if let FormValue::Choice { selected, .. } = &mut form.fields[ix].value {
                                            selected.clone_from(&value);
                                        }
                                        cx.notify();
                                    }))
                                })),
                        )
                        .when(field.key == "agent" && action::is_start_work(&self.action), |field| field.child(self.team_picker(ix, selected, cx)))
                        .into_any_element(),
                };
                let table = self.repositories.as_ref().filter(|_| field.key == "branch").map(|repos| self.repository_table(repos, cx).into_any_element());
                std::iter::once(control).chain(table)
            }))
            .children(self.batch_review_list(cx))
            .when_some(self.error.clone(), |form, error| {
                form.child(div().id("menu-form-error").test_support().text_size(UI_FONT).text_color(danger).child(error))
            })
    }
}

#[cfg(test)]
#[path = "menus_tests.rs"]
mod tests;
