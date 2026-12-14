use super::{
    CHIP_H, DeskButtonLabel as _, HjDesk, PANE_HEADER_H, ROW_FONT, ROW_META_FONT, UI_FONT, body,
    comment_herdr::{self, CommentRow, Thread},
    compact_tag,
    menus::OnDone,
    repo_mark, repo_mark_dot, tabular_numbers,
    tickets::{AgentState, LinkedPr},
    work::worktree_indicator,
};
use crate::model::{self, Backend, DragRef, Row, Selection, SelectionKind, Snapshot, TicketDetail, UiState, WorkDetail};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, IconName, Sizable as _, Size, StyledExt as _,
    button::{Button, ButtonVariants as _},
    checkbox::Checkbox,
    h_flex,
    input::{InlineToken, Input, InputEvent, InputState, Textarea, TextareaState},
    list::ListItem,
    menu::{ContextMenuExt as _, DropdownMenu as _, PopupMenuItem},
    resizable::{ResizableState, resizable_panel, v_resizable},
    scroll::Scrollbar,
    spinner::Spinner,
    tag::Tag,
    tooltip::Tooltip,
    v_flex,
};
use gpui_kit::{
    AnyElement, App, AppContext as _, AvailableSpace, Bounds, Context, Display, Div, Element, ElementId, Entity, FlexDirection, FocusHandle, Focusable as _,
    GlobalElementId, InspectorElementId, InteractiveElement as _, IntoElement, KeyBinding, LayoutId, Length, ListAlignment, ListOffset, ListState,
    ParentElement as _, PathPromptOptions, Pixels, Render, Role, ScrollStrategy, SharedString, Stateful, StatefulInteractiveElement, Style, Styled,
    Subscription, Task, TestSupportExt as _, UniformListScrollHandle, WeakEntity, Window, deferred, div, list, point, prelude::FluentBuilder as _, px,
    relative, size, uniform_list,
};
use hj_desk_core::{
    action::{self, Answers, RefTarget, Target, ViewOp},
    diff::StageSide,
    forge::{PrComment, PrState, PullRequest, ReviewState},
    git::{self, Change, Commit, FileStatus},
    ticket::{
        Attachment, COMMENT_ATTACHMENT_COUNT, Comment, CommentExtras, CommentMention, MentionUser, StatusCategory, Ticket, TicketBody, TicketKey,
        TrackerSource, Transition, comment_attachment,
    },
};
use hj_desk_providers::time;
use std::{
    collections::{BTreeSet, VecDeque},
    ops::Range,
    path::{Path, PathBuf},
    sync::{Arc, Weak},
    time::Duration,
};

mod agent;
mod parent;
#[cfg(test)]
mod polish_tests;

const LIMIT: usize = 200;
const FILE_ROW_HEIGHT: Pixels = px(24.);
const DETAIL_FLIGHT_LIMIT: usize = 2;
const DETAIL_CACHE_LIMIT: usize = 24;
const COMMENT: &str = "ticket.comment";
const MENTION_DEBOUNCE: Duration = Duration::from_millis(200);
const PR_COMMENT_UNAVAILABLE: &str = "The selected pull request comment is unavailable";
const PR_COMMENT_RETRY: &str = "Could not load the selected pull request comment. Click the Summary card to retry.";
pub(super) const COMMIT: &str = "changes.commit";
const GENERATE: &str = "changes.generate-message";
const NO_MESSAGE: &str = "Enter a commit summary";
const NO_STAGED: &str = "Stage at least one file";

gpui_kit::actions!(desk_detail, [Up, Down, Home, End, Toggle, Open, MentionPrevious, MentionNext, MentionPick, MentionDismiss]);

pub(super) fn init(cx: &mut App) {
    let mention_context = Some("DeskCommentMention > Input");
    cx.bind_keys([
        KeyBinding::new("up", MentionPrevious, mention_context),
        KeyBinding::new("down", MentionNext, mention_context),
        KeyBinding::new("enter", MentionPick, mention_context),
        KeyBinding::new("tab", MentionPick, mention_context),
        KeyBinding::new("escape", MentionDismiss, mention_context),
    ]);
    cx.bind_keys([KeyBinding::new("home", Home, Some("DeskTicketDetail")), KeyBinding::new("end", End, Some("DeskTicketDetail"))]);
    for context in ["DeskFiles", "DeskCommits"] {
        cx.bind_keys([
            KeyBinding::new("up", Up, Some(context)),
            KeyBinding::new("down", Down, Some(context)),
            KeyBinding::new("home", Home, Some(context)),
            KeyBinding::new("end", End, Some(context)),
            KeyBinding::new("space", Toggle, Some(context)),
            KeyBinding::new("enter", Open, Some(context)),
        ]);
    }
}

pub(super) struct DetailPane {
    pub(super) pane_focus: FocusHandle,
    pub(super) focus: FocusHandle,
    commit_focus: FocusHandle,
    ticket_status_focus: FocusHandle,
    // The displayed selection owns every element and action in the pane until the next content is ready.
    selection: Option<Selection>,
    wanted: Option<Selection>,
    revision: u64,
    source_generation: u64,
    requested_generation: Option<u64>,
    flights: Vec<(Selection, DetailFlight)>,
    cache: VecDeque<(Selection, RefScope, Content)>,
    pending: bool,
    content: Option<Result<Content, String>>,
    comment: Option<Entity<TextareaState>>,
    comment_subscription: Option<Subscription>,
    comment_observation: Option<Subscription>,
    comment_draft: CommentComposer,
    pr_description: Option<Entity<TextareaState>>,
    agent: agent::AgentPane,
    thread_scroll: ListState,
    pending_comment: Option<CommentTarget>,
    highlighted_comment_id: Option<String>,
    pr_comment_task: Option<Task<()>>,
    pub(super) images: body::Images,
    parent: parent::ParentPane,
    commit_box: Option<CommitBox>,
    worktree_status_task: Option<Task<()>>,
    files: Arc<[FileRow]>,
    file_selected: Option<usize>,
    file_scroll: UniformListScrollHandle,
    commit_rows: Arc<[CommitRow]>,
    commit_selected: Option<usize>,
    expanded: Option<String>,
    expanded_files: Option<Result<Vec<git::CommitFile>, String>>,
    commit_file_task: Option<Task<()>>,
    commit_scroll: UniformListScrollHandle,
}

#[derive(Default)]
struct CommentComposer {
    search: Option<MentionSearch>,
    lookup: Option<Task<()>>,
    attachments: Vec<QueuedCommentFile>,
    picker: Option<Task<()>>,
    attachment_error: Option<String>,
}

#[derive(Debug, PartialEq, Eq)]
struct MentionQuery {
    range: Range<usize>,
    text: String,
}

impl MentionQuery {
    fn in_input(input: &TextareaState) -> Option<Self> {
        if !input.selected_range().is_empty() {
            return None;
        }
        let cursor = input.cursor();
        // Chosen users are atomic input tokens: an edit removes or moves the
        // identity with its text, including undo and duplicate display names.
        if input.tokens().iter().any(|token| (token.range().start..=token.range().end).contains(&cursor)) {
            return None;
        }
        // Look only at the word touching the caret. Never copy the entire draft
        // per keystroke or put an arbitrarily long word in a request URL.
        const MAX_QUERY_BYTES: usize = 128;
        let text = input.text();
        let mut left = text.char_indices_at(cursor);
        let mut start = cursor;
        while let Some((offset, ch)) = left.prev() {
            if ch.is_whitespace() {
                break;
            }
            if cursor - offset > MAX_QUERY_BYTES {
                return None;
            }
            start = offset;
        }
        let word = text.slice(start..cursor).to_string();
        let query = word.strip_prefix('@')?;
        if query.contains('@') {
            return None;
        }
        let mut end = cursor;
        for ch in text.chars_at(cursor).take_while(|ch| !ch.is_whitespace()) {
            end += ch.len_utf8();
            if end - start > MAX_QUERY_BYTES {
                return None;
            }
        }
        Some(Self { range: start..end, text: query.to_owned() })
    }
}

struct MentionSearch {
    query: MentionQuery,
    users: Vec<MentionUser>,
    active: usize,
}

#[derive(Clone, PartialEq, Eq)]
struct QueuedCommentFile {
    path: PathBuf,
    file: Attachment,
}

impl CommentComposer {
    fn dismiss_mentions(&mut self) {
        self.lookup = None;
        self.search = None;
    }
}

struct DetailFlight {
    _task: Task<()>,
    stale: bool,
}

// Hidden refs and Solo affect Git history independently of the Repository snapshot.
#[derive(PartialEq, Eq)]
struct RefScope {
    hidden: Option<BTreeSet<String>>,
    solo: Option<String>,
}

impl RefScope {
    fn new(ui: &UiState, selection: &Selection) -> Self {
        let repo = git_detail_repo(selection);
        Self {
            hidden: repo.and_then(|repo| ui.hidden.get(repo)).cloned(),
            solo: ui.solo.as_ref().filter(|(id, _)| Some(id.as_str()) == repo).map(|(_, name)| name.clone()),
        }
    }
}

impl DetailPane {
    pub(super) fn new(cx: &mut Context<HjDesk>) -> Self {
        Self {
            pane_focus: cx.focus_handle(),
            focus: cx.focus_handle(),
            commit_focus: cx.focus_handle(),
            ticket_status_focus: cx.focus_handle(),
            selection: None,
            wanted: None,
            revision: 0,
            source_generation: 0,
            requested_generation: None,
            flights: Vec::new(),
            cache: VecDeque::new(),
            pending: false,
            content: None,
            comment: None,
            comment_subscription: None,
            comment_observation: None,
            comment_draft: CommentComposer::default(),
            pr_description: None,
            agent: agent::AgentPane::default(),
            thread_scroll: ListState::new(0, ListAlignment::Top, px(120.)),
            pending_comment: None,
            highlighted_comment_id: None,
            pr_comment_task: None,
            images: body::Images::default(),
            parent: parent::ParentPane::new(cx),
            commit_box: None,
            worktree_status_task: None,
            files: Arc::from([]),
            file_selected: None,
            file_scroll: UniformListScrollHandle::new(),
            commit_rows: Arc::from([]),
            commit_selected: None,
            expanded: None,
            expanded_files: None,
            commit_file_task: None,
            commit_scroll: UniformListScrollHandle::new(),
        }
    }

    fn change_selection(&mut self, selection: Option<Selection>, window: &mut Window) {
        self.selection = selection;
        self.revision += 1;
        self.content = None;
        self.comment = None;
        self.comment_subscription = None;
        self.comment_observation = None;
        self.comment_draft = CommentComposer::default();
        self.pr_description = None;
        self.agent = agent::AgentPane::default();
        self.thread_scroll.reset(0);
        self.pr_comment_task = None;
        self.images.clear(window);
        self.parent.selection_changed();
        self.commit_box = None;
        self.worktree_status_task = None;
        self.files = Arc::from([]);
        self.file_selected = None;
        self.file_scroll = UniformListScrollHandle::new();
        self.commit_rows = Arc::from([]);
        self.commit_selected = None;
        self.expanded = None;
        self.expanded_files = None;
        self.commit_file_task = None;
        self.commit_scroll = UniformListScrollHandle::new();
    }

    pub(super) fn switch_desk(&mut self, window: &mut Window, cx: &mut App) {
        self.invalidate_source(window, cx);
        self.clear_selection(window);
    }

    pub(super) fn clear_selection(&mut self, window: &mut Window) {
        self.wanted = None;
        self.requested_generation = None;
        self.pending = false;
        self.clear_comment_target();
        self.change_selection(None, window);
    }

    pub(super) fn invalidate_source(&mut self, window: &mut Window, cx: &mut App) {
        self.invalidate_where(|_| true);
        self.invalidate_parent_source(window, cx);
    }

    pub(super) fn invalidate_parent_source(&mut self, window: &mut Window, cx: &mut App) {
        if self.parent.invalidate() {
            self.images.clear(window);
            if self.pane_focus.contains_focused(window, cx) {
                self.focus.focus(window, cx);
            }
        }
    }

    fn invalidate_where(&mut self, mut changed: impl FnMut(&Selection) -> bool) {
        self.cache.retain(|(key, _, _)| !changed(key));
        for (key, flight) in &mut self.flights {
            flight.stale |= changed(key);
        }
        if self.wanted.as_ref().is_some_and(&mut changed) {
            self.requested_generation = None;
        }
        if self.selection.as_ref().is_some_and(changed) {
            self.source_generation += 1;
            self.worktree_status_task = None;
        }
    }

    fn cached(&mut self, key: &Selection, scope: &RefScope) -> Option<Content> {
        let index = self.cache.iter().position(|(selection, _, _)| selection == key)?;
        let entry = self.cache.remove(index)?;
        if &entry.1 != scope {
            return None;
        }
        let content = entry.2.clone();
        self.cache.push_back(entry);
        Some(content)
    }

    fn remember(&mut self, key: Selection, scope: RefScope, content: Content) {
        if !content.cacheable() {
            return;
        }
        self.cache.retain(|(selection, _, _)| selection != &key);
        self.cache.push_back((key, scope, content));
        if self.cache.len() > DETAIL_CACHE_LIMIT {
            self.cache.pop_front();
        }
    }

    fn update_cached(&mut self, content: Content) {
        if let Some((_, _, cached)) = self.cache.iter_mut().find(|(key, _, _)| Some(key) == self.selection.as_ref()) {
            *cached = content;
        }
    }

    pub(super) fn clear_comment_target(&mut self) {
        self.pending_comment = None;
        self.highlighted_comment_id = None;
    }

    pub(super) fn summary_active_comment(&self) -> Option<&str> {
        self.pending_comment.as_ref().map(CommentTarget::id).or(self.highlighted_comment_id.as_deref())
    }

    pub(super) fn pr_comments(&self) -> &[PrComment] {
        match self.content.as_ref() {
            Some(Ok(Content::PullRequest(pr))) => pr.comments(),
            _ => &[],
        }
    }

    fn git(&self) -> Option<&GitDetail> {
        match self.content.as_ref()?.as_ref().ok()? {
            Content::Git(detail) => Some(detail),
            _ => None,
        }
    }

    pub(super) fn draft_has_files(&self, dir: &Path) -> Option<bool> {
        let detail = self.git()?;
        (detail.dir.as_deref() == Some(dir)).then_some(!detail.work.files.is_empty())
    }

    pub(super) fn draft_file_target(&self, dir: &Path, path: &str) -> Option<Target> {
        (self.git()?.dir.as_deref() == Some(dir)).then_some(())?;
        self.files.iter().find_map(|row| matches!(row, FileRow::File { file, .. } if file.path == path).then(|| row.action(dir).0))
    }

    pub(super) fn selected_target(&self, snapshot: &Snapshot, window: &Window, cx: &App) -> Option<Target> {
        let detail = self.git()?;
        if self.focus.contains_focused(window, cx) {
            let row = self.file_selected.and_then(|ix| self.files.get(ix))?;
            let dir = detail.dir.as_deref()?;
            return Some(row.action(dir).0);
        }
        if self.commit_focus.contains_focused(window, cx) {
            let row = self.commit_selected.and_then(|ix| self.commit_rows.get(ix))?;
            return row.target(&detail.repo, repo_head(snapshot, &detail.repo));
        }
        None
    }

    pub(super) fn commit_target(&self) -> Option<Target> {
        self.commit_box.as_ref().map(|form| Target::Changes { dir: form.dir.clone() })
    }

    fn sync_files(&mut self) {
        let previous = self.file_selected.and_then(|ix| self.files.get(ix));
        let rows = self.git().map_or_else(Vec::new, |detail| file_rows(&detail.work.files));
        self.file_selected = previous.and_then(|selected| rows.iter().position(|row| row.same_key(selected)));
        self.files = rows.into();
    }

    fn sync_commit_rows(&mut self) {
        let previous = self.commit_selected.and_then(|ix| self.commit_rows.get(ix));
        let mut rows = Vec::new();
        if let Some(detail) = self.git() {
            for commit in &detail.work.commits {
                if detail.commit_message.is_none() {
                    rows.push(CommitRow::Revision(Arc::clone(commit)));
                }
                if self.expanded.as_deref() != Some(&commit.sha) {
                    continue;
                }
                match &self.expanded_files {
                    Some(Ok(files)) if !files.is_empty() => {
                        rows.extend(files.iter().map(|file| CommitRow::File { sha: commit.sha.clone(), file: file.clone() }))
                    }
                    Some(Ok(_)) => rows.push(CommitRow::Note("No files in this commit".into())),
                    Some(Err(error)) => rows.push(CommitRow::Note(error.clone())),
                    None => rows.push(CommitRow::Note("Loading files…".into())),
                }
            }
        }
        self.commit_selected = previous.and_then(|selected| rows.iter().position(|row| row.same_key(selected)));
        self.commit_rows = rows.into();
    }
}

// Share loaded rows between the reading surface and its bounded revisit cache.
#[derive(Clone)]
enum Content {
    Ticket(Arc<TicketView>),
    PullRequest(Arc<PrView>),
    Git(Arc<GitDetail>),
    Stash(Arc<[String]>),
    Agent(Option<Arc<[String]>>),
    Header,
}

impl Content {
    fn cacheable(&self) -> bool {
        match self {
            Self::Agent(_) => false, // Agent screens are private and separately gated by the event stamp.
            Self::PullRequest(view) => matches!(view.comments, Some(Ok(_))),
            Self::Git(detail) => !matches!(detail.commit_files, Some(Err(_))),
            _ => true,
        }
    }
}

struct TicketView {
    ticket: Ticket,
    // Only a live child read can authorize navigation to its parent.
    parent_origin: Option<(model::TicketConnection, Weak<Backend>)>,
    transitions: Vec<Transition>,
    comments: Vec<TicketComment>,
    images: Arc<[Attachment]>,
    #[cfg(test)]
    built_comments: std::sync::atomic::AtomicUsize,
}

struct TicketComment {
    id: String,
    author: SharedString,
    author_id: Option<String>,
    body: TicketBody,
    created: String,
    created_at: Option<i64>,
}

impl From<Comment> for TicketComment {
    fn from(comment: Comment) -> Self {
        Self {
            id: comment.id,
            author: comment.author.into(),
            author_id: comment.author_id,
            body: comment.body,
            created_at: time::epoch_seconds(&comment.created),
            created: comment.created,
        }
    }
}

impl TicketView {
    fn new(detail: TicketDetail, snapshot: &Snapshot) -> Self {
        let TicketDetail { ticket, mut transitions, comments } = detail;
        // The project workflow limits the choices, but only the issue's available
        // transitions supply executable IDs. Neither comes from the active tab.
        let workflow = snapshot.statuses.get(ticket.key.project());
        transitions.retain(|transition| {
            transition.to.name != ticket.status.name && workflow.is_none_or(|statuses| statuses.iter().any(|status| status.name == transition.to.name))
        });
        let images = body::collect_images(std::iter::once(&ticket.description).chain(comments.iter().map(|comment| &comment.body))).into();
        let comments = comments.into_iter().map(TicketComment::from).collect();
        Self {
            ticket,
            parent_origin: None,
            transitions,
            comments,
            images,
            #[cfg(test)]
            built_comments: Default::default(),
        }
    }

    fn target(&self) -> Target {
        Target::Ticket { ticket: self.ticket.clone(), transitions: self.transitions.clone() }
    }

    fn len(&self) -> usize {
        1 + self.comments.len()
    }

    fn as_detail(&self) -> TicketDetail {
        let comments = self
            .comments
            .iter()
            .map(|comment| Comment {
                id: comment.id.clone(),
                author: comment.author.to_string(),
                author_id: comment.author_id.clone(),
                created: comment.created.clone(),
                body: comment.body.clone(),
            })
            .collect();
        TicketDetail { ticket: self.ticket.clone(), transitions: self.transitions.clone(), comments }
    }
}

#[derive(Clone)]
struct GitDetail {
    repo: String,
    branch: Option<String>,
    dir: Option<PathBuf>,
    work: GitRows,
    commit_message: Option<String>,
    commit_files: Option<Result<Vec<git::CommitFile>, String>>,
}

#[derive(Clone)]
struct GitRows {
    files: Vec<FileStatus>,
    commits: Vec<Arc<Commit>>,
}

impl From<WorkDetail> for GitRows {
    fn from(work: WorkDetail) -> Self {
        Self { files: work.files, commits: work.commits.into_iter().map(Arc::new).collect() }
    }
}

fn git_detail_repo(selection: &Selection) -> Option<&str> {
    use SelectionKind as Kind;
    match selection {
        Selection::InRepo {
            repo,
            kind: Kind::Repo | Kind::Item | Kind::Local | Kind::RemoteBranch | Kind::Tag | Kind::Worktree | Kind::Stash | Kind::Commit,
            ..
        } => Some(repo),
        _ => None,
    }
}

fn work_detail_ref<'a>(snapshot: &'a Snapshot, selection: &'a Selection) -> Option<(&'a str, &'a str)> {
    let Selection::InRepo { repo, kind, name } = selection else { return None };
    let branch = match kind {
        SelectionKind::Local => name,
        SelectionKind::Item => {
            let item = snapshot.item(repo, name)?;
            &item.local.as_ref().or(item.remote.as_ref())?.name
        }
        _ => return None,
    };
    Some((repo, branch))
}

#[derive(Clone)]
enum CommentTarget {
    Ticket(String),
    Pr { id: String, inline: bool },
}

impl CommentTarget {
    fn id(&self) -> &str {
        match self {
            Self::Ticket(id) | Self::Pr { id, .. } => id,
        }
    }
}

#[derive(Clone)]
struct PrView {
    pr: PullRequest,
    // None while the first read is in flight; errors do not hide the PR itself.
    comments: Option<Result<Vec<PrComment>, String>>,
    // Keep at most one comment outside the recent window, and one known miss.
    extra_comment: Option<String>,
    unavailable_comment: Option<String>,
}

impl PrView {
    fn new(pr: PullRequest, comments: Option<Result<Vec<PrComment>, String>>) -> Self {
        Self { pr, comments, extra_comment: None, unavailable_comment: None }
    }

    fn comments(&self) -> &[PrComment] {
        self.comments.as_ref().and_then(|comments| comments.as_deref().ok()).unwrap_or_default()
    }

    fn include_comment(&mut self, comment: PrComment) {
        if self.comments().iter().any(|entry| entry.id == comment.id) {
            return;
        }
        let entries = self.comments.take().and_then(Result::ok).unwrap_or_default();
        let comments = self.comments.insert(Ok(entries)).as_mut().expect("installed comments");
        if let Some(previous) = self.extra_comment.replace(comment.id.clone()) {
            comments.retain(|entry| entry.id != previous);
        }
        comments.push(comment);
        comments.sort_by_cached_key(|entry| time::epoch_seconds(&entry.created));
    }
}

fn load_detail(
    backend: &Arc<Backend>,
    snapshot: &Snapshot,
    ui: &UiState,
    selection: &Selection,
    connection: Option<model::TicketConnection>,
) -> anyhow::Result<Content> {
    use SelectionKind as Kind;
    let Selection::InRepo { repo, kind, name } = selection else {
        let (key, source) = selection.ticket_ref().expect("a ticket selection");
        let ticket = model::load_ticket_detail(backend, key, source)?;
        let mut view = TicketView::new(ticket, snapshot);
        if view.ticket.parent.is_some() {
            view.parent_origin = connection.map(|connection| (connection, Arc::downgrade(backend)));
        }
        return Ok(Content::Ticket(Arc::new(view)));
    };
    if *kind == Kind::Agent {
        return Ok(Content::Agent(agent::load(backend, snapshot, name)));
    }
    if matches!(kind, Kind::PullRequest | Kind::ItemPr) {
        let id = name.parse::<u64>()?;
        let pr = snapshot.pull_request(repo, id).ok_or_else(|| anyhow::anyhow!("Pull request #{id} is no longer in the Snapshot"))?;
        let comments =
            backend.forges.get(repo).map_or_else(|| Err("No Forge connected".into()), |forge| forge.pr_comments(id).map_err(|error| format!("{error:#}")));
        return Ok(Content::PullRequest(Arc::new(PrView::new(pr.clone(), Some(comments)))));
    }
    let branch = match kind {
        Kind::Local | Kind::Item => work_detail_ref(snapshot, selection).map(|(_, branch)| branch),
        Kind::RemoteBranch => Some(name.as_str()),
        Kind::Worktree => snapshot.worktree(repo, Path::new(name)).map(|tree| tree.branch.as_deref().unwrap_or(&tree.sha)),
        _ => None,
    };
    let mut commit_message = None;
    let mut commit_files = None;
    let work = match kind {
        Kind::Local | Kind::Item => model::load_work_detail(backend, snapshot, repo, branch, ui, LIMIT)?,
        Kind::RemoteBranch | Kind::Tag | Kind::Repo | Kind::Worktree => {
            let focus = if *kind == Kind::Tag { Some(name.as_str()) } else { branch };
            WorkDetail { commits: model::load_commits(backend, snapshot, repo, focus, ui, LIMIT)?, ..WorkDetail::default() }
        }
        Kind::Stash => {
            return Ok(Content::Stash(model::load_commit_files(backend, snapshot, repo, name)?.into()));
        }
        Kind::Commit => {
            let env = snapshot.repo_env(repo).ok_or_else(|| anyhow::anyhow!("No repository {repo:?}"))?;
            let (commit, message) = git::commit_detail(backend.runner.as_ref(), &env.path, name)?;
            commit_message = Some(message);
            commit_files = Some(git::commit_changes(backend.runner.as_ref(), &env.path, name).map_err(|err| format!("{err:#}")));
            WorkDetail { commits: vec![commit], ..WorkDetail::default() }
        }
        _ => return Ok(Content::Header),
    };
    Ok(Content::Git(Arc::new(GitDetail {
        repo: repo.clone(),
        branch: branch.map(str::to_owned),
        dir: work.dir.clone(),
        work: work.into(),
        commit_message,
        commit_files,
    })))
}

#[derive(Clone)]
enum FileRow {
    Group { staged: bool, count: usize },
    File { staged: bool, file: FileStatus, change: Change },
}

impl FileRow {
    fn same_key(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Group { staged: left, .. }, Self::Group { staged: right, .. }) => left == right,
            (Self::File { staged: left, file, .. }, Self::File { staged: right, file: other, .. }) => left == right && file.path == other.path,
            _ => false,
        }
    }

    fn action(&self, dir: &Path) -> (Target, &'static str) {
        let dir = dir.to_path_buf();
        match self {
            Self::Group { staged, .. } => (Target::Changes { dir }, if *staged { "changes.unstage-all" } else { "changes.stage-all" }),
            Self::File { staged, file, change } => (
                Target::File { dir, path: file.path.clone(), staged: file.staged, unstaged: file.unstaged },
                if *change == Change::Conflicted {
                    "file.mark-resolved"
                } else if *staged {
                    "file.unstage"
                } else {
                    "file.stage"
                },
            ),
        }
    }
}

fn file_rows(files: &[FileStatus]) -> Vec<FileRow> {
    let mut rows = Vec::new();
    for staged in [false, true] {
        let index = rows.len();
        rows.push(FileRow::Group { staged, count: 0 });
        rows.extend(files.iter().filter_map(|file| {
            let change = if staged { file.staged } else { file.unstaged }?;
            Some(FileRow::File { staged, file: file.clone(), change })
        }));
        rows[index] = FileRow::Group { staged, count: rows.len() - index - 1 };
    }
    rows
}

#[derive(Clone)]
enum CommitRow {
    Revision(Arc<Commit>),
    File { sha: String, file: git::CommitFile },
    Note(String),
}

impl CommitRow {
    fn same_key(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Revision(left), Self::Revision(right)) => left.sha == right.sha,
            (Self::File { sha: left, file }, Self::File { sha: right, file: other }) => left == right && file.path == other.path,
            _ => false,
        }
    }

    fn target(&self, repo: &str, head: Option<&str>) -> Option<Target> {
        let repo = repo.to_owned();
        match self {
            Self::Revision(commit) => {
                Some(Target::Commit { repo, sha: commit.sha.clone(), subject: commit.subject.clone(), is_head: head == Some(&commit.sha) })
            }
            Self::File { sha, file } => Some(Target::CommitFile { repo, sha: sha.clone(), path: file.path.clone() }),
            Self::Note(_) => None,
        }
    }
}

struct CommitBox {
    dir: PathBuf,
    summary: Entity<InputState>,
    summary_prefill: SharedString,
    body: Entity<TextareaState>,
    amend: bool,
    no_verify: bool,
    push: bool,
    generate_problem: Option<String>,
    manual_split: Option<Entity<ResizableState>>,
    _subscriptions: [Subscription; 2],
}

impl CommitBox {
    fn new(dir: PathBuf, choices: &[action::MenuItem], window: &mut Window, cx: &mut Context<HjDesk>) -> Self {
        let form = choices.iter().find(|item| item.id == COMMIT).map(|item| item.form.as_slice()).unwrap_or(&[]);
        let initial = |key| form.iter().find(|field| field.key == key).map_or("", |field| field.initial.as_str());
        let message = initial("message");
        let (title, body) = message.split_once('\n').unwrap_or((message, ""));
        // The space after a template's keys is part of the next typing prefix.
        let summary_prefill = SharedString::from(title.to_owned());
        let summary = cx.new(|cx| InputState::new(window, cx).placeholder("Summary").default_value(summary_prefill.clone()));
        let body = cx.new(|cx| TextareaState::new(window, cx).auto_grow(2, 6).placeholder("Description").default_value(body.trim()));
        let summary_subscription = cx.subscribe_in(&summary, window, |this, _, event: &InputEvent, window, cx| this.commit_input(event, window, cx));
        let body_subscription = cx.subscribe_in(&body, window, |this, _, event: &InputEvent, window, cx| this.commit_input(event, window, cx));
        Self {
            dir,
            summary,
            summary_prefill,
            body,
            amend: initial("amend") == "true",
            no_verify: initial("no_verify") == "true",
            push: initial("push") == "true",
            generate_problem: choices.iter().find(|item| item.id == GENERATE).and_then(|item| item.disabled.clone()),
            manual_split: None,
            _subscriptions: [summary_subscription, body_subscription],
        }
    }

    fn counter(&self, cx: &App) -> (usize, bool) {
        let chars = self.summary.read(cx).value().chars().count();
        (chars, chars > 72)
    }

    fn problem(&self, files: &[FileStatus], cx: &App) -> Option<&'static str> {
        if self.summary.read(cx).value().trim().is_empty() {
            Some(NO_MESSAGE)
        } else if !files.iter().any(|file| file.staged.is_some()) {
            Some(NO_STAGED)
        } else {
            None
        }
    }

    fn answers(&self, cx: &App) -> Answers {
        let summary = self.summary.read(cx).value();
        let body = self.body.read(cx).value();
        let message = if body.trim().is_empty() { summary.trim().to_owned() } else { format!("{}\n\n{}", summary.trim(), body.trim()) };
        Answers::from([
            ("message".into(), message),
            ("amend".into(), self.amend.to_string()),
            ("no_verify".into(), self.no_verify.to_string()),
            ("push".into(), self.push.to_string()),
        ])
    }
}

fn split_message(message: &str) -> (&str, &str) {
    message.trim().split_once('\n').map_or((message.trim(), ""), |(title, body)| (title.trim(), body.trim()))
}

impl HjDesk {
    pub(super) fn open_detail_ticket_comment_herdr(
        &mut self,
        key: &TicketKey,
        source: Option<&TrackerSource>,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(Ok(Content::Ticket(view))) = &self.detail.content else { return };
        if &view.ticket.key != key || view.ticket.source.as_ref() != source {
            return;
        }
        let Some(desk) = self.desk() else { return };
        let Some(target) = view.comments.iter().position(|comment| comment.id == id) else { return };
        let thread = Thread::ticket_at(&view.ticket, source, view.comments.len(), target, |index| {
            let comment = &view.comments[index];
            hj_desk_core::herdr::TicketCommentRef { author: comment.author.as_str(), created: &comment.created, body: &comment.body }
        });
        self.open_comment_herdr(thread, desk.name.clone(), None, window, cx);
    }

    pub(super) fn detail_pr_comment_thread(&self, repo: &str, pr_id: u64, id: &str) -> Option<Thread> {
        if self.detail.selection.as_ref()?.repo()? != repo {
            return None;
        }
        let Some(Ok(Content::PullRequest(view))) = &self.detail.content else { return None };
        if view.pr.id != pr_id {
            return None;
        }
        let extra = view.extra_comment.as_deref();
        if extra == Some(id) {
            let comment = view.comments().iter().find(|comment| comment.id == id)?;
            return Some(Thread::pr_only(repo, &view.pr, comment));
        }
        if let Some(extra) = extra {
            let window: Vec<_> = view.comments().iter().filter(|comment| comment.id != extra).collect();
            return Thread::pr(repo, &view.pr, &window, id);
        }
        Thread::pr(repo, &view.pr, view.comments(), id)
    }

    pub(super) fn open_detail_pr_comment_herdr(&mut self, repo: &str, pr_id: u64, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let (Some(thread), Some(desk)) = (self.detail_pr_comment_thread(repo, pr_id, id), self.desk()) {
            self.open_comment_herdr(thread, desk.name.clone(), None, window, cx);
        }
    }

    fn ticket_connection(&self, selection: &Selection) -> Option<model::TicketConnection> {
        let (key, source) = selection.ticket_ref()?;
        let config = self.presentation_config()?;
        let source = match source {
            Some(source) => source.clone(),
            None => self.session.as_ref()?.backend.trackers.source_for_ticket(key, None).ok()?,
        };
        model::TicketConnection::from_source(config, source)
    }

    fn snapshot_detail(&self, selection: &Selection) -> Option<Content> {
        if let Some((key, source)) = selection.ticket_ref() {
            let connection = self.ticket_connection(selection)?;
            let mut cached = self.snapshot.ticket_detail(key, &connection)?;
            cached.ticket.source = source.cloned();
            return Some(Content::Ticket(Arc::new(TicketView::new(cached, &self.snapshot))));
        }
        let Selection::InRepo { repo, kind: SelectionKind::PullRequest | SelectionKind::ItemPr, name } = selection else { return None };
        let pr = self.snapshot.pull_request(repo, name.parse().ok()?)?.clone();
        Some(Content::PullRequest(Arc::new(PrView::new(pr, None))))
    }

    pub(super) fn reveal_detail_comment(&mut self, id: String) {
        let index = match self.detail.content.as_ref() {
            Some(Ok(Content::Ticket(ticket))) if self.detail.selection == self.ui.selected => ticket.comments.iter().position(|comment| comment.id == id),
            _ => None,
        };
        self.reveal_thread_comment(CommentTarget::Ticket(id), index);
    }

    pub(super) fn reveal_detail_pr_comment(&mut self, id: String, inline: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.menus.message.as_ref().is_some_and(|status| matches!(status.text().as_ref(), PR_COMMENT_UNAVAILABLE | PR_COMMENT_RETRY)) {
            self.menus.message = None;
        }
        let index = (self.detail.selection == self.ui.selected).then(|| self.detail.pr_comments().iter().position(|comment| comment.id == id)).flatten();
        self.reveal_thread_comment(CommentTarget::Pr { id, inline }, index);
        if index.is_none() {
            self.resolve_pending_pr_comment(window, cx);
        }
    }

    fn resolve_pending_pr_comment(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.detail.selection != self.ui.selected {
            return;
        }
        let Some(CommentTarget::Pr { id, inline }) = self.detail.pending_comment.clone() else { return };
        let Some(Ok(Content::PullRequest(view))) = self.detail.content.as_ref() else { return };
        if view.comments.is_none() || self.detail.pr_comment_task.is_some() || view.comments().iter().any(|comment| comment.id == id) {
            return;
        }
        if view.unavailable_comment.as_deref() == Some(&id) {
            self.detail.clear_comment_target();
            self.menus.message = Some(super::menus::Status::Note(PR_COMMENT_UNAVAILABLE.into()));
            cx.notify();
            return;
        }
        let Some(repo) = self.detail.selection.as_ref().and_then(Selection::repo).map(str::to_owned) else { return };
        let Some(backend) = self.session.as_ref().map(|session| session.backend.clone()) else { return };
        let network_backend = backend.clone();
        let pr = view.pr.id;
        let revision = self.detail.revision;
        self.detail.pr_comment_task = Some(cx.spawn_in(window, async move |desk, cx| {
            let requested = id.clone();
            let comment = cx
                .background_spawn(async move {
                    let forge = backend.forges.get(&repo).ok_or_else(|| anyhow::anyhow!("No Forge connected"))?;
                    forge.pr_comment(pr, &requested, inline)
                })
                .await;
            let _ = desk.update_in(cx, |desk, window, cx| {
                desk.detail.pr_comment_task = None;
                if desk.detail.revision == revision
                    && desk.detail.selection == desk.ui.selected
                    && desk.session.as_ref().is_some_and(|session| Arc::ptr_eq(&session.backend, &network_backend))
                    && desk.detail.pending_comment.as_ref().is_some_and(|target| target.id() == id)
                    && let Some(Ok(Content::PullRequest(view))) = desk.detail.content.as_mut()
                {
                    match comment {
                        Ok(Some(comment)) if comment.id == id => {
                            Arc::make_mut(view).include_comment(comment);
                            let view = view.clone();
                            desk.detail.update_cached(Content::PullRequest(view.clone()));
                            desk.sync_thread(1 + view.comments().len(), view.comments().iter().map(|comment| comment.id.as_str()));
                        }
                        Ok(None) => {
                            Arc::make_mut(view).unavailable_comment = Some(id);
                            let cached = Content::PullRequest(view.clone());
                            desk.detail.update_cached(cached);
                        }
                        Ok(Some(_)) | Err(_) => {
                            // Stop here; only a fresh click may retry a failed read.
                            desk.detail.clear_comment_target();
                            desk.menus.message = Some(super::menus::Status::Note(PR_COMMENT_RETRY.into()));
                        }
                    }
                    cx.notify();
                }
                desk.resolve_pending_pr_comment(window, cx);
            });
        }));
    }

    fn reveal_thread_comment(&mut self, target: CommentTarget, index: Option<usize>) {
        self.detail.highlighted_comment_id = Some(target.id().to_owned());
        self.detail.pending_comment = Some(target);
        if let Some(index) = index {
            // Resolve again if a fresh read can move this cached row.
            if self.detail.flights.iter().any(|(active, _)| Some(active) == self.detail.selection.as_ref()) {
                self.anchor_detail_comment(index);
            } else {
                self.scroll_to_detail_comment(index);
            }
        }
    }

    fn scroll_to_detail_comment(&mut self, index: usize) {
        self.anchor_detail_comment(index);
        self.detail.pending_comment = None;
    }

    fn anchor_detail_comment(&self, index: usize) {
        // Row 0 is the reading header. Anchor the target itself, even before
        // an off-screen, multi-line comment has been measured at this width.
        self.detail.thread_scroll.scroll_to(ListOffset { item_ix: 1 + index, offset_in_item: px(0.) });
    }

    fn sync_thread<'a>(&mut self, len: usize, mut ids: impl Iterator<Item = &'a str>) {
        let top = self.detail.thread_scroll.logical_scroll_top();
        self.detail.thread_scroll.reset_with_uniform_height(len, px(64.));
        self.detail.thread_scroll.scroll_to(top);
        if let Some(target) = &self.detail.pending_comment
            && let Some(index) = ids.position(|comment_id| comment_id == target.id())
        {
            self.scroll_to_detail_comment(index);
        }
    }

    fn sync_pr_description(&mut self, pr: &PullRequest, window: &mut Window, cx: &mut Context<Self>) {
        let description = pr.description.as_str();
        if description.trim().is_empty() {
            self.detail.pr_description = None;
        } else if self.detail.pr_description.as_ref().is_none_or(|input| input.read(cx).value() != description) {
            self.detail.pr_description = Some(cx.new(|cx| TextareaState::new(window, cx).auto_grow(1, 18).default_value(description)));
        }
    }

    fn sync_ticket_images(&mut self, images: &Arc<[Attachment]>, window: &mut Window) {
        if let Some((connection, session)) = self.detail.selection.as_ref().and_then(|selection| self.ticket_connection(selection)).zip(self.session.as_ref()) {
            self.detail.images.sync(connection, images.clone(), &session.backend, window);
        }
    }

    fn sync_ticket_view(&mut self, ticket: &TicketView, window: &mut Window, cx: &mut Context<Self>) {
        if !self.parent_view_open() {
            self.sync_ticket_images(&ticket.images, window);
        }
        self.sync_thread(ticket.len(), ticket.comments.iter().map(|comment| comment.id.as_str()));
        if self.detail.comment.is_none() {
            let input = cx.new(|cx| TextareaState::new(window, cx).auto_grow(2, 6).placeholder("Add a comment"));
            self.detail.comment_subscription = Some(cx.subscribe_in(&input, window, |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::PressEnter { secondary: true, .. } => this.submit_comment(window, cx),
                InputEvent::Change => this.lookup_comment_mentions(window, cx),
                InputEvent::Blur => {
                    this.detail.comment_draft.dismiss_mentions();
                    cx.notify();
                }
                _ => {}
            }));
            self.detail.comment_observation = Some(cx.observe_in(&input, window, |this, input, _, cx| {
                let draft = &mut this.detail.comment_draft;
                if draft.search.as_ref().is_some_and(|search| MentionQuery::in_input(input.read(cx)).as_ref() != Some(&search.query)) {
                    draft.dismiss_mentions();
                    cx.notify();
                }
            }));
            self.detail.comment = Some(input);
        }
    }

    pub(super) fn invalidate_git_detail(&mut self, changed: &BTreeSet<String>) {
        self.detail.invalidate_where(|key| git_detail_repo(key).is_some_and(|repo| changed.contains(repo)));
    }

    pub(super) fn invalidate_replaced_detail_source(&mut self, next: &Snapshot) {
        let previous = &self.snapshot;
        let mut git_changes = std::collections::BTreeMap::new();
        self.detail.invalidate_where(|selection| {
            if let Some(repo) = git_detail_repo(selection) {
                return *git_changes.entry(repo.to_owned()).or_insert_with(|| !previous.same_git_detail_source(next, repo));
            }
            if let Selection::InRepo { repo, kind: SelectionKind::PullRequest | SelectionKind::ItemPr, name } = selection {
                return name.parse().is_ok_and(|id| previous.pull_request(repo, id) != next.pull_request(repo, id));
            }
            selection.ticket_ref().is_some_and(|(key, _)| previous.statuses.get(key.project()) != next.statuses.get(key.project()))
        });
    }

    pub(super) fn invalidate_changed_ticket_details(&mut self, source: &TrackerSource, previous: &[Ticket], next: &[Ticket]) {
        let keys: BTreeSet<_> = self
            .detail
            .cache
            .iter()
            .map(|(key, _, _)| key)
            .chain(self.detail.flights.iter().map(|(key, _)| key))
            .chain(self.detail.wanted.as_ref())
            .filter_map(Selection::ticket_ref)
            .filter(|(_, explicit)| explicit.is_none_or(|explicit| explicit == source))
            .map(|(key, _)| key.clone())
            .collect();
        if keys.is_empty() {
            return;
        }
        let current: std::collections::BTreeMap<_, _> = next.iter().filter(|ticket| keys.contains(&ticket.key)).map(|ticket| (&ticket.key, ticket)).collect();
        let changed: BTreeSet<_> =
            previous.iter().filter(|ticket| keys.contains(&ticket.key) && current.get(&ticket.key) != Some(ticket)).map(|ticket| &ticket.key).collect();
        let backend = self.session.as_ref().map(|session| &session.backend);
        // The next selection or Snapshot install reads stale details. A search can
        // also be the follow-up to a write that already queued a Detail refresh.
        self.detail.invalidate_where(|selection| {
            let Some((key, explicit)) = selection.ticket_ref() else { return false };
            changed.contains(key)
                && explicit.map_or_else(
                    || backend.and_then(|backend| backend.trackers.source_for_ticket(key, None).ok()).as_ref() == Some(source),
                    |explicit| explicit == source,
                )
        });
    }

    pub(super) fn refresh_activated_detail(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // The Git watcher sees metadata, not edits in the worktree. Check only the selected draft.
        let (Some(selection), Some(session)) = (&self.ui.selected, &self.session) else { return self.ensure_detail(window, cx) };
        let dir = work_detail_ref(&self.snapshot, selection).and_then(|(repo, branch)| model::work_detail_dir(self.snapshot.repo_env(repo)?, branch));
        let Some(dir) = dir else { return self.ensure_detail(window, cx) };
        if self.detail.selection.as_ref() != Some(selection)
            || self.detail.requested_generation != Some(self.detail.source_generation)
            || self.detail.git().and_then(|detail| detail.dir.as_deref()) != Some(dir)
            || self.detail.flights.iter().any(|(active, _)| active == selection)
        {
            // An unfinished load may already have read status before activation. Replace it
            // through the full loader, which will read the draft and its matching commit history.
            return self.reload_detail(window, cx);
        }
        let runner = session.backend.runner.clone();
        let (revision, generation) = (self.detail.revision, self.detail.source_generation);
        let dir = dir.to_path_buf();
        self.detail.worktree_status_task = Some(cx.spawn_in(window, async move |desk, cx| {
            let files = cx.background_spawn(async move { git::status(runner.as_ref(), &dir) }).await;
            let _ = desk.update_in(cx, |this, _, cx| {
                let pane = &mut this.detail;
                if (pane.revision, pane.source_generation) != (revision, generation) || pane.selection != this.ui.selected {
                    return;
                }
                pane.worktree_status_task = None;
                // Keep the last good rows on a transient Git error, and keep commit history untouched.
                if let (Ok(files), Some(Ok(Content::Git(detail)))) = (files, pane.content.as_mut())
                    && detail.work.files != files
                {
                    Arc::make_mut(detail).work.files = files;
                    let cached = Content::Git(detail.clone());
                    pane.update_cached(cached);
                    pane.sync_files();
                    cx.notify();
                }
            });
        }));
    }

    /// Selection handlers reuse completed reads; an explicit reload of the same selection bypasses its cache.
    pub(super) fn reload_detail(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(selection) = &self.ui.selected
            && Some(selection) == self.detail.wanted.as_ref()
            && agent::address(selection).is_none()
        {
            self.detail.invalidate_where(|key| key == selection);
        }
        self.ensure_detail(window, cx);
    }

    pub(super) fn ensure_detail(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.detail.wanted != self.ui.selected {
            self.leave_parent_for_selection(window, cx);
            if self.ui.selected.is_none() {
                self.detail.clear_selection(window);
                cx.notify();
                return;
            }
            self.detail.wanted.clone_from(&self.ui.selected);
            self.detail.requested_generation = None;
            self.detail.pending = false;
            self.detail.clear_comment_target();
            cx.notify();
        }
        let Some(selection) = self.ui.selected.clone() else { return };
        let agent = agent::address(&selection).map(|addr| agent::stamp(&self.snapshot.terminals, addr));
        if self.detail.requested_generation == Some(self.detail.source_generation) && self.detail.agent.requested == agent {
            return;
        }
        let scope = RefScope::new(&self.ui, &selection);
        if let Some(cached) = self.detail.cached(&selection, &scope) {
            self.detail.pending = false;
            self.present_detail(selection, Ok(cached), window, cx);
            self.detail.requested_generation = Some(self.detail.source_generation);
            return;
        }
        if self.detail.selection.as_ref() != Some(&selection) {
            if let Some(saved) = self.snapshot_detail(&selection) {
                self.present_detail(selection.clone(), Ok(saved), window, cx);
            } else if self.detail.content.is_none() {
                self.detail.change_selection(Some(selection.clone()), window);
            }
        }
        let Some(session) = self.session.as_ref() else { return };
        if self.detail.flights.iter().any(|(active, _)| *active == selection) || self.detail.flights.len() >= DETAIL_FLIGHT_LIMIT {
            self.detail.pending = true;
            cx.notify();
            return;
        }
        let backend = session.backend.clone();
        let network_backend = backend.clone();
        let snapshot = self.snapshot.clone();
        let ui = self.ui.clone();
        let key = selection.clone();
        let flight_key = key.clone();
        let connection = self.ticket_connection(&key);
        let read_connection = connection.clone();
        let save_ticket = connection.is_some();
        self.detail.pending = false;
        let task = cx.spawn_in(window, async move |desk, cx| {
            let (loaded, cached_ticket) = cx
                .background_spawn(async move {
                    let loaded = load_detail(&backend, &snapshot, &ui, &selection, read_connection).map_err(|err| format!("{err:#}"));
                    // Project a fetched thread for persistence once, off the UI thread.
                    let cached_ticket = match &loaded {
                        Ok(Content::Ticket(view)) if save_ticket => {
                            let mut detail = view.as_detail();
                            detail.ticket.source = None;
                            Some(detail)
                        }
                        _ => None,
                    };
                    (loaded, cached_ticket)
                })
                .await;
            let _ = desk.update_in(cx, |this, window, cx| {
                let Some(index) = this.detail.flights.iter().position(|(active, _)| active == &key) else { return };
                let stale = this.detail.flights.swap_remove(index).1.stale;
                let current = this.ui.selected.as_ref() == Some(&key);
                let agent_current = agent::address(&key).map(|addr| agent::stamp(&this.snapshot.terminals, addr));
                let valid = !stale
                    && agent == agent_current
                    && scope == RefScope::new(&this.ui, &key)
                    && this.session.as_ref().is_some_and(|session| Arc::ptr_eq(&session.backend, &network_backend));
                if valid {
                    if let Some((connection, detail)) = connection.zip(cached_ticket) {
                        let desk = connection.source.desk.clone();
                        if Arc::make_mut(&mut this.snapshot).remember_ticket_detail(connection, detail) {
                            this.schedule_snapshot_cache(vec![desk], cx);
                        }
                    }
                    if let Ok(content) = &loaded {
                        this.detail.remember(key.clone(), scope, content.clone());
                    }
                    if current {
                        this.present_detail(key, loaded, window, cx);
                        this.detail.agent.requested = agent;
                        this.detail.requested_generation = Some(this.detail.source_generation);
                        this.detail.pending = false;
                    }
                }
                if this.detail.pending || (current && !valid) {
                    this.ensure_detail(window, cx);
                }
                cx.notify();
            });
        });
        self.detail.flights.push((flight_key, DetailFlight { _task: task, stale: false }));
        cx.notify();
    }

    fn present_detail(&mut self, key: Selection, mut loaded: Result<Content, String>, window: &mut Window, cx: &mut Context<Self>) {
        if self.ui.selected.as_ref() != Some(&key) {
            return;
        }
        if self.detail.selection.as_ref() != Some(&key) {
            self.detail.change_selection(Some(key.clone()), window);
        }
        if matches!(&loaded, Ok(Content::Agent(_))) {
            self.sync_agent_reply(window, cx);
        }
        if let Ok(Content::Ticket(ticket)) = &loaded {
            self.sync_ticket_view(ticket, window, cx);
        }
        if let Ok(Content::PullRequest(view)) = &mut loaded {
            if let Some(Ok(Content::PullRequest(previous))) = &self.detail.content
                && let Some(id) = &previous.extra_comment
                && let Some(comment) = previous.comments().iter().find(|comment| &comment.id == id)
            {
                Arc::make_mut(view).include_comment(comment.clone());
            }
            self.sync_pr_description(&view.pr, window, cx);
            self.sync_thread(1 + view.comments().len(), view.comments().iter().map(|comment| comment.id.as_str()));
        }
        if !(loaded.is_err() && matches!(self.detail.content, Some(Ok(Content::Ticket(_))))) {
            self.detail.content = Some(loaded);
        }
        self.resolve_pending_pr_comment(window, cx);
        let dir = self.detail.git().and_then(|detail| detail.dir.clone());
        if let Some(dir) = dir {
            let items =
                self.session.as_ref().map_or_else(Vec::new, |session| action::menu(&Target::Changes { dir: dir.clone() }, &self.snapshot.env(&session.config)));
            if let Some(commit_box) = self.detail.commit_box.as_mut().filter(|commit_box| commit_box.dir == dir) {
                commit_box.generate_problem = items.iter().find(|item| item.id == GENERATE).and_then(|item| item.disabled.clone());
            } else {
                self.detail.commit_box = Some(CommitBox::new(dir, &items, window, cx));
            }
        } else if self.detail.git().is_some() {
            self.detail.commit_box = None;
        }
        self.detail.sync_files();
        if self.detail.expanded.as_ref().is_some_and(|sha| self.detail.git().is_some_and(|detail| !detail.work.commits.iter().any(|commit| &commit.sha == sha)))
        {
            self.detail.expanded = None;
            self.detail.expanded_files = None;
        }
        if let Selection::InRepo { kind: SelectionKind::Commit, name, .. } = key {
            self.detail.expanded = Some(name);
            self.detail.expanded_files = self.detail.git().and_then(|detail| detail.commit_files.clone());
        }
        self.detail.sync_commit_rows();
        cx.notify();
    }

    fn load_expanded_commit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.detail.commit_file_task.is_some() || self.detail.expanded_files.is_some() {
            return;
        }
        let (Some(sha), Some(repo), Some(session)) = (self.detail.expanded.clone(), self.detail.selection.as_ref().and_then(Selection::repo), &self.session)
        else {
            return;
        };
        let repo = repo.to_owned();
        let snapshot = self.snapshot.clone();
        let backend = session.backend.clone();
        let revision = self.detail.revision;
        let expected = sha.clone();
        self.detail.commit_file_task = Some(cx.spawn_in(window, async move |desk, cx| {
            let result = cx
                .background_spawn(async move {
                    let path = snapshot.repo_env(&repo).map(|env| env.path.as_path()).ok_or_else(|| format!("No repository {repo:?}"))?;
                    git::commit_changes(backend.runner.as_ref(), path, &sha).map_err(|err| format!("{err:#}"))
                })
                .await;
            let _ = desk.update_in(cx, |this, window, cx| {
                this.detail.commit_file_task = None;
                if this.detail.revision == revision && this.detail.expanded.as_ref() == Some(&expected) {
                    this.detail.expanded_files = Some(result);
                    this.detail.sync_commit_rows();
                    cx.notify();
                } else {
                    this.load_expanded_commit(window, cx);
                }
            });
        }));
    }

    fn ticket_target(&self) -> Option<Target> {
        match self.detail.content.as_ref()?.as_ref().ok()? {
            Content::Ticket(ticket) => Some(ticket.target()),
            _ => None,
        }
    }

    /// Reuse the loaded Ticket Detail when the Start target is from the same Tracker.
    pub(super) fn start_ticket_detail(&self, target: &Target) -> Option<(Ticket, Vec<Comment>)> {
        let Content::Ticket(detail) = self.detail.content.as_ref()?.as_ref().ok()? else { return None };
        let tickets = match target {
            Target::Ticket { ticket, .. } => std::slice::from_ref(ticket),
            Target::Tickets { tickets } => tickets.as_slice(),
            _ => return None,
        };
        tickets.iter().find(|ticket| ticket.key == detail.ticket.key && ticket.source == detail.ticket.source && ticket.updated == detail.ticket.updated)?;
        let cached = detail.as_detail();
        Some((cached.ticket, cached.comments))
    }

    fn lookup_comment_mentions(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        cx.notify();
        let state = self.detail.comment.as_ref().map(|input| input.read(cx));
        let query = state.and_then(MentionQuery::in_input);
        if self.detail.comment_draft.search.as_ref().is_some_and(|search| Some(&search.query) == query.as_ref()) {
            return;
        }
        self.detail.comment_draft.dismiss_mentions();
        let (Some(query), Some(Ok(Content::Ticket(view))), Some(session)) = (query, &self.detail.content, &self.session) else { return };
        if self.detail.selection != self.ui.selected || !state.is_some_and(|state| state.focus_handle(cx).is_focused(window)) {
            return;
        }
        let backend = session.backend.clone();
        let connection = backend.clone();
        let requested = query.text.clone();
        let key = view.ticket.key.clone();
        let source = view.ticket.source.clone();
        let revision = self.detail.revision;
        self.detail.comment_draft.search = Some(MentionSearch { query, users: Vec::new(), active: 0 });
        self.detail.comment_draft.lookup = Some(cx.spawn_in(window, async move |desk, cx| {
            cx.background_executor().timer(MENTION_DEBOUNCE).await;
            let users = cx.background_spawn(async move { backend.trackers.for_ticket(&key, source.as_ref())?.mention_candidates(&key, &requested) }).await;
            let _ = desk.update_in(cx, |desk, window, cx| {
                let current = desk.detail.comment.as_ref().map(|input| input.read(cx));
                if desk.detail.revision != revision
                    || desk.detail.selection != desk.ui.selected
                    || !desk.session.as_ref().is_some_and(|session| Arc::ptr_eq(&session.backend, &connection))
                    || !current.is_some_and(|input| input.focus_handle(cx).is_focused(window))
                {
                    return;
                }
                let draft = &mut desk.detail.comment_draft;
                draft.lookup = None;
                if let Some(search) = draft.search.as_mut()
                    && Some(&search.query) == current.and_then(MentionQuery::in_input).as_ref()
                {
                    search.users = users.unwrap_or_default();
                }
                cx.notify();
            });
        }));
    }

    fn move_comment_mention(&mut self, next: bool, cx: &mut Context<Self>) {
        if let Some(search) = self.detail.comment_draft.search.as_mut().filter(|search| !search.users.is_empty()) {
            let step = if next { 1 } else { search.users.len() - 1 };
            search.active = (search.active + step) % search.users.len();
            cx.notify();
        }
    }

    fn pick_comment_mention(&mut self, index: Option<usize>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(input) = self.detail.comment.clone() else { return };
        let Some(search) = self.detail.comment_draft.search.as_ref() else { return };
        if self.detail.selection != self.ui.selected || MentionQuery::in_input(input.read(cx)).as_ref() != Some(&search.query) {
            self.detail.comment_draft.dismiss_mentions();
            cx.notify();
            return;
        }
        let Some(user) = search.users.get(index.unwrap_or(search.active)) else { return };
        let token = InlineToken::new(user.account_id.clone(), format!("@{}", user.display_name));
        let range = search.query.range.clone();
        self.detail.comment_draft.dismiss_mentions();
        let result = input.update(cx, |input, cx| {
            input.replace_range_with_token(range, token, window, cx)?;
            input.insert(" ", window, cx);
            input.focus_handle(cx).focus(window, cx);
            Ok::<_, gpui_kit::component::input::InlineTokenError>(())
        });
        if result.is_err() {
            self.action_error("Could not insert the selected mention", window, cx);
        }
        cx.notify();
    }

    fn choose_comment_attachments(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(target), Some(input)) = (self.ticket_target(), self.detail.comment.clone()) else { return };
        let draft = &mut self.detail.comment_draft;
        if self.detail.selection != self.ui.selected || draft.picker.is_some() || self.menus.is_running(&target, COMMENT) {
            return;
        }
        let existing: BTreeSet<_> = draft.attachments.iter().map(|file| file.path.clone()).collect();
        let response = cx.prompt_for_paths(PathPromptOptions { files: true, directories: false, multiple: true, prompt: Some("Attach image or video".into()) });
        draft.attachment_error = None;
        draft.picker = Some(cx.spawn_in(window, async move |desk, cx| {
            let (files, error) = match response.await {
                Ok(Ok(Some(paths))) => cx.background_spawn(async move { inspect_comment_files(paths, existing) }).await,
                Ok(Err(error)) => (Vec::new(), Some(error.to_string())),
                _ => (Vec::new(), None),
            };
            let _ = desk.update_in(cx, |desk, _, cx| {
                if desk.detail.comment.as_ref() != Some(&input) {
                    return;
                }
                let draft = &mut desk.detail.comment_draft;
                draft.picker = None;
                if desk.detail.selection == desk.ui.selected {
                    draft.attachments.extend(files);
                    draft.attachment_error = error;
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn submit_comment(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.parent_view_open() {
            return;
        }
        let (Some(target), Some(input)) = (self.ticket_target(), self.detail.comment.clone()) else { return };
        let draft = &mut self.detail.comment_draft;
        let submitted = input.read(cx).content();
        if self.detail.selection != self.ui.selected
            || draft.picker.is_some()
            || self.menus.is_running(&target, COMMENT)
            || (submitted.text().trim().is_empty() && draft.attachments.is_empty())
        {
            return;
        }
        let extras = CommentExtras {
            mentions: submitted
                .tokens()
                .iter()
                .map(|span| CommentMention {
                    range: span.range(),
                    display_name: span.token().text().strip_prefix('@').expect("the composer inserts only mention tokens").to_owned(),
                    account_id: span.token().id().to_string(),
                })
                .collect(),
            attachments: draft.attachments.iter().map(|file| file.path.clone()).collect(),
        };
        let mut answers = Answers::from([("body".into(), submitted.text().to_string())]);
        if extras != CommentExtras::default() {
            match serde_json::to_string(&extras) {
                Ok(extras) => {
                    answers.insert("comment-extras".into(), extras);
                }
                Err(error) => {
                    self.action_error(error, window, cx);
                    return;
                }
            }
        }
        draft.dismiss_mentions();
        let on_done: OnDone = Box::new(move |this, report, window, cx| {
            if report.ok() && this.detail.comment.as_ref() == Some(&input) {
                this.detail.comment_draft.attachments.clear();
                this.detail.comment_draft.attachment_error = None;
                if input.read(cx).content() == submitted {
                    input.update(cx, |input, cx| input.set_value("", window, cx));
                }
                cx.notify();
            }
        });
        self.invoke_with(target, COMMENT, answers, Some(on_done), window, cx);
    }

    fn commit_input(&mut self, event: &InputEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            InputEvent::PressEnter { secondary: true, .. } => self.submit_commit(window, cx),
            InputEvent::Change => cx.notify(),
            _ => {}
        }
    }

    fn submit_commit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(form), Some(detail)) = (&self.detail.commit_box, self.detail.git()) else {
            return;
        };
        let target = Target::Changes { dir: form.dir.clone() };
        if form.problem(&detail.work.files, cx).is_some() || self.menus.is_running(&target, COMMIT) {
            return;
        }
        let mut answers = form.answers(cx);
        let review_id = self.reviews.commit.as_ref().filter(|flow| flow.dir == form.dir).map(|flow| flow.id.clone());
        if review_id.is_some() {
            answers.insert("push".into(), "false".into());
        }
        let summary = form.summary.clone();
        let body = form.body.clone();
        let before = (summary.read(cx).value(), body.read(cx).value());
        let done: OnDone = Box::new(move |this, report, window, cx| {
            if report.ok()
                && let Some(flow) = this.reviews.commit.as_mut().filter(|flow| Some(&flow.id) == review_id.as_ref())
            {
                flow.committed = true;
                cx.notify();
            }
            if let Some(form) = this.detail.commit_box.as_mut().filter(|form| report.ok() && form.summary == summary) {
                form.amend = false;
                form.no_verify = false;
                if (summary.read(cx).value(), body.read(cx).value()) == before {
                    summary.update(cx, |input, cx| input.set_value(form.summary_prefill.clone(), window, cx));
                    body.update(cx, |input, cx| input.set_value("", window, cx));
                }
                cx.notify();
            }
        });
        self.invoke_with(target, COMMIT, answers, Some(done), window, cx);
    }

    pub(super) fn generate_review_commit_message(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((flow, form)) = self.reviews.commit.as_ref().zip(self.detail.commit_box.as_ref()) else { return };
        if flow.dir == form.dir && form.summary.read(cx).value().trim().is_empty() {
            self.generate_message(window, cx);
        }
    }

    fn generate_message(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(form) = &self.detail.commit_box else {
            return;
        };
        let target = Target::Changes { dir: form.dir.clone() };
        if form.generate_problem.is_some() || self.menus.is_running(&target, GENERATE) {
            return;
        }
        let summary = form.summary.clone();
        let body = form.body.clone();
        let before = (summary.read(cx).value(), body.read(cx).value());
        let answers = Answers::from([("summary".into(), before.0.to_string())]);
        let done: OnDone = Box::new(move |this, report, window, cx| {
            let (title, text) = split_message(&report.output);
            if report.ok()
                && !title.is_empty()
                && this.detail.commit_box.as_ref().is_some_and(|form| form.summary == summary)
                && (summary.read(cx).value(), body.read(cx).value()) == before
            {
                summary.update(cx, |input, cx| input.set_value(title, window, cx));
                body.update(cx, |input, cx| input.set_value(text, window, cx));
            }
        });
        self.invoke_with(target, GENERATE, answers, Some(done), window, cx);
    }

    fn file_action(&mut self, row: &FileRow, window: &mut Window, cx: &mut Context<Self>) {
        let Some(dir) = self.detail.git().and_then(|detail| detail.dir.as_deref()) else {
            return;
        };
        let (target, id) = row.action(dir);
        if !self.menus.is_running(&target, id) {
            self.invoke_with(target, id, Answers::new(), None, window, cx);
        }
    }

    fn select_commit_row(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(row) = self.detail.commit_rows.get(ix) else {
            return;
        };
        if matches!(row, CommitRow::Note(_)) {
            return;
        }
        self.detail.commit_selected = Some(ix);
        if let CommitRow::Revision(commit) = row
            && self.detail.expanded.as_ref() != Some(&commit.sha)
        {
            self.detail.expanded = Some(commit.sha.clone());
            self.detail.expanded_files = None;
            self.detail.sync_commit_rows();
            self.load_expanded_commit(window, cx);
        }
        cx.notify();
    }
}

fn short_sha(sha: &str) -> &str {
    sha.get(..7).unwrap_or(sha)
}

fn repo_head<'a>(snapshot: &'a Snapshot, repo: &str) -> Option<&'a str> {
    Some(&snapshot.repo_env(repo)?.configured_worktree()?.sha)
}

#[derive(Clone, Copy)]
enum DetailList {
    Files,
    Commits,
}

#[derive(Clone, Copy)]
enum Cursor {
    Up,
    Down,
    Home,
    End,
}

impl HjDesk {
    fn move_detail_cursor(&mut self, list: DetailList, movement: Cursor, window: &mut Window, cx: &mut Context<Self>) {
        let (len, selected, scroll) = match list {
            DetailList::Files => (self.detail.files.len(), self.detail.file_selected, &self.detail.file_scroll),
            DetailList::Commits => (self.detail.commit_rows.len(), self.detail.commit_selected, &self.detail.commit_scroll),
        };
        let selectable = |ix| !matches!(list, DetailList::Commits) || !matches!(self.detail.commit_rows[ix], CommitRow::Note(_));
        let ix = match movement {
            Cursor::Up => (0..selected.unwrap_or(len)).rev().find(|&ix| selectable(ix)),
            Cursor::Down => (selected.map_or(0, |ix| ix + 1)..len).find(|&ix| selectable(ix)),
            Cursor::Home => (0..len).find(|&ix| selectable(ix)),
            Cursor::End => (0..len).rev().find(|&ix| selectable(ix)),
        };
        let Some(ix) = ix else { return };
        match list {
            DetailList::Files => {
                self.detail.file_selected = Some(ix);
                scroll.scroll_to_item(ix, ScrollStrategy::Top);
            }
            DetailList::Commits => {
                self.select_commit_row(ix, window, cx);
                if let Some(ix) = self.detail.commit_selected {
                    self.detail.commit_scroll.scroll_to_item(ix, ScrollStrategy::Top);
                }
            }
        }
        cx.notify();
    }

    fn toggle_detail_row(&mut self, list: DetailList, window: &mut Window, cx: &mut Context<Self>) {
        match list {
            DetailList::Files => {
                if let Some(row) = self.detail.file_selected.and_then(|ix| self.detail.files.get(ix)).cloned()
                    && !matches!(row, FileRow::Group { count: 0, .. })
                {
                    self.file_action(&row, window, cx);
                }
            }
            DetailList::Commits => {
                if let Some(ix) = self.detail.commit_selected
                    && let Some(CommitRow::Revision(commit)) = self.detail.commit_rows.get(ix)
                {
                    if self.detail.expanded.as_ref() == Some(&commit.sha) {
                        self.detail.expanded = None;
                        self.detail.expanded_files = None;
                        self.detail.sync_commit_rows();
                        cx.notify();
                    } else {
                        self.select_commit_row(ix, window, cx);
                    }
                }
            }
        }
    }

    fn open_detail_row(&mut self, list: DetailList, window: &mut Window, cx: &mut Context<Self>) {
        let Some(detail) = self.detail.git() else {
            return;
        };
        let (ix, target, scroll) = match list {
            DetailList::Files => {
                let (Some(ix), Some(dir)) = (self.detail.file_selected, detail.dir.as_deref()) else {
                    return;
                };
                let target = self.detail.files.get(ix).map(|row| row.action(dir).0);
                (ix, target, &self.detail.file_scroll)
            }
            DetailList::Commits => {
                let Some(ix) = self.detail.commit_selected else {
                    return;
                };
                (
                    ix,
                    self.detail.commit_rows.get(ix).and_then(|row| row.target(&detail.repo, repo_head(&self.snapshot, &detail.repo))),
                    &self.detail.commit_scroll,
                )
            }
        };
        if let Some(target) = target {
            let state = scroll.0.borrow();
            let bounds = state.base_handle.bounds();
            let y = (px(ix as f32 * 24.) + state.base_handle.offset().y).clamp(px(0.), bounds.size.height);
            let position = bounds.origin + point(px(12.), y);
            drop(state);
            self.open_menu(target, position, window, cx);
        }
    }

    fn list_container(&self, list: DetailList, child: impl IntoElement, cx: &Context<Self>) -> AnyElement {
        let (id, context, label, focus, scroll) = match list {
            DetailList::Files => ("detail-files", "DeskFiles", "Changed files", &self.detail.focus, &self.detail.file_scroll),
            DetailList::Commits => (
                "detail-commits",
                "DeskCommits",
                "Commits",
                if self.detail.commit_box.is_some() { &self.detail.commit_focus } else { &self.detail.focus },
                &self.detail.commit_scroll,
            ),
        };
        div()
            .id(id)
            .test_support()
            .role(Role::List)
            .aria_label(label)
            .relative()
            .size_full()
            .min_h_0()
            .track_focus(focus)
            .tab_index(0)
            .key_context(context)
            .on_action(cx.listener(move |this, _: &Up, window, cx| this.move_detail_cursor(list, Cursor::Up, window, cx)))
            .on_action(cx.listener(move |this, _: &Down, window, cx| this.move_detail_cursor(list, Cursor::Down, window, cx)))
            .on_action(cx.listener(move |this, _: &Home, window, cx| this.move_detail_cursor(list, Cursor::Home, window, cx)))
            .on_action(cx.listener(move |this, _: &End, window, cx| this.move_detail_cursor(list, Cursor::End, window, cx)))
            .on_action(cx.listener(move |this, _: &Toggle, window, cx| this.toggle_detail_row(list, window, cx)))
            .on_action(cx.listener(move |this, _: &Open, window, cx| this.open_detail_row(list, window, cx)))
            .child(child)
            .child(Scrollbar::vertical(scroll))
            .into_any_element()
    }

    fn render_files(&self, repo: &str, dir: &Path, cx: &Context<Self>) -> AnyElement {
        let rows = self.detail.files.clone();
        let conflicts = rows.iter().any(|row| matches!(row, FileRow::File { change: Change::Conflicted, .. }));
        let selected = self.detail.file_selected;
        let (repo, dir) = (repo.to_owned(), dir.to_path_buf());
        let owner = cx.entity().downgrade();
        let list = uniform_list("detail-file-list", rows.len(), move |range, _, cx| {
            range
                .map(|ix| {
                    let row = &rows[ix];
                    let (target, action) = row.action(&dir);
                    let running = owner.upgrade().is_some_and(|desk| desk.read(cx).menus.is_running(&target, action));
                    let action_owner = owner.clone();
                    let action_row = row.clone();
                    let activate = move |window: &mut Window, cx: &mut App| {
                        cx.stop_propagation();
                        let _ = action_owner.update(cx, |this, cx| this.file_action(&action_row, window, cx));
                    };
                    let (id, label, content) = match row {
                        FileRow::Group { staged, count } => {
                            let (name, button) = if *staged { ("Staged", "Unstage all") } else { ("Unstaged", "Stage all") };
                            let label = format!("{name} ({count})");
                            let (diff_owner, diff_repo, diff_dir) = (owner.clone(), repo.clone(), dir.clone());
                            let content = h_flex()
                                .w_full()
                                .justify_between()
                                .text_size(ROW_META_FONT)
                                .font_semibold()
                                .text_color(cx.theme().muted_foreground)
                                .child(label.clone())
                                .child(div().flex_1())
                                .when(if *staged { *count > 0 } else { rows.len() > 2 }, |content| {
                                    let review = *staged;
                                    let (id, label) = if review { ("detail-review-staged", "Review staged") } else { ("detail-draft-diff", "Full diff") };
                                    content.child(Button::new(id).accessibility_id(id).xsmall().ghost().desk_label(label).on_click(move |_, window, cx| {
                                        cx.stop_propagation();
                                        let _ = diff_owner.update(cx, |desk, cx| {
                                            if review {
                                                desk.open_staging(&diff_repo, &diff_dir, StageSide::Staged, None, window, cx);
                                            } else {
                                                desk.open_draft_changes(&diff_repo, &diff_dir, None, window, cx);
                                            }
                                        });
                                    }))
                                })
                                .child(
                                    Button::new(format!("detail-{name}-all"))
                                        .accessibility_id(format!("detail-{name}-all"))
                                        .ghost()
                                        .xsmall()
                                        .label(button)
                                        .disabled(*count == 0 || conflicts)
                                        .loading(running)
                                        .on_click(move |_, window, cx| activate(window, cx)),
                                );
                            (format!("detail-{name}"), label, content.into_any_element())
                        }
                        FileRow::File { staged, file, change } => {
                            let (name, verb, tooltip) = if *change == Change::Conflicted {
                                ("conflicted", "Mark resolved", "Mark resolved")
                            } else if *staged {
                                ("staged", "Unstage", "Unstage file")
                            } else {
                                ("unstaged", "Stage", "Stage file")
                            };
                            let symbol = match change {
                                Change::Added => "A",
                                Change::Modified => "M",
                                Change::Deleted => "D",
                                Change::Renamed => "R",
                                Change::Untracked => "?",
                                Change::Conflicted => "!",
                            };
                            let color = if *change == Change::Conflicted { cx.theme().danger } else { cx.theme().muted_foreground };
                            let content = h_flex()
                                .w_full()
                                .gap_2()
                                .items_center()
                                .child(div().w_4().text_color(color).child(symbol))
                                .child(div().flex_1().min_w_0().truncate().font_family(cx.theme().mono_font_family.clone()).child(file.path.clone()))
                                .when(file.staged.is_some() && file.unstaged.is_some(), |row| {
                                    row.child(div().text_size(ROW_META_FONT).text_color(cx.theme().muted_foreground).child("Partial"))
                                })
                                .child(
                                    Button::new(format!("detail-toggle-{name}-{}", file.path))
                                        .accessibility_id(format!("detail-toggle-{name}-{}", file.path))
                                        .xsmall()
                                        .ghost()
                                        .desk_label(verb)
                                        .loading(running)
                                        .accessibility_label(format!("{tooltip} · {}", file.path))
                                        .tooltip(tooltip)
                                        .on_click(move |_, window, cx| activate(window, cx)),
                                );
                            (format!("detail-{name}-{}", file.path), format!("{symbol} {}", file.path), content.into_any_element())
                        }
                    };
                    let click_owner = owner.clone();
                    let menu_owner = owner.clone();
                    let open = match row {
                        FileRow::File { file, staged, .. } => Some((repo.clone(), dir.clone(), file.path.clone(), *staged)),
                        FileRow::Group { .. } => None,
                    };
                    let row = ListItem::new(id)
                        .role(Role::ListItem)
                        .aria_selected(selected == Some(ix))
                        .selected(selected == Some(ix))
                        .h(FILE_ROW_HEIGHT)
                        .py_0()
                        .px_3()
                        .w_full()
                        .text_size(UI_FONT)
                        .accessibility_label(label)
                        .child(content)
                        .on_click(move |_, window, cx| {
                            let _ = click_owner.update(cx, |this, cx| {
                                this.detail.file_selected = Some(ix);
                                if let Some((repo, dir, path, staged)) = &open {
                                    let side = if *staged { StageSide::Staged } else { StageSide::Unstaged };
                                    this.open_staging(repo, dir, side, Some(path.clone()), window, cx);
                                } else {
                                    this.detail.focus.focus(window, cx);
                                }
                                cx.notify();
                            });
                        });
                    row.context_menu(move |popup, window, cx| HjDesk::build_menu(popup, target.clone(), &menu_owner, window, cx)).into_any_element()
                })
                .collect()
        })
        .size_full()
        .track_scroll(&self.detail.file_scroll);
        self.list_container(DetailList::Files, list, cx)
    }

    fn render_commits(&self, detail: &GitDetail, cx: &Context<Self>) -> AnyElement {
        let rows = self.detail.commit_rows.clone();
        if rows.is_empty() {
            return hint("No commits to show", cx);
        }
        let repo = detail.repo.clone();
        let head = repo_head(&self.snapshot, &repo).map(str::to_owned);
        let selected = self.detail.commit_selected;
        let expanded = self.detail.expanded.clone();
        let has_files = self.detail.commit_box.is_some();
        let subject = expanded.as_ref().and_then(|sha| detail.work.commits.iter().find(|commit| &commit.sha == sha)).map(|commit| commit.subject.clone());
        let owner = cx.entity().downgrade();
        let now = self.snapshot_time();
        let list = uniform_list("detail-commit-list", rows.len(), move |range, _, cx| {
            range
                .map(|ix| {
                    let entry = &rows[ix];
                    let target = entry.target(&repo, head.as_deref());
                    let (id, label, content) = match entry {
                        CommitRow::Revision(commit) => {
                            let short = commit.sha.get(..7).unwrap_or(&commit.sha);
                            let content = h_flex()
                                .id("detail-commit-line")
                                .w_full()
                                .gap_2()
                                .child(
                                    div()
                                        .w(px(56.))
                                        .flex_none()
                                        .text_size(ROW_META_FONT)
                                        .text_color(cx.theme().muted_foreground)
                                        .font_family(cx.theme().mono_font_family.clone())
                                        .child(short.to_owned()),
                                )
                                .child(div().id("detail-commit-subject").test_support().flex_1().min_w_0().truncate().child(commit.subject.clone()))
                                .when(!commit.refs.is_empty(), |row| {
                                    let refs = commit.refs.join(", ");
                                    let first = commit.refs[0].clone();
                                    let additional = commit.refs.len() - 1;
                                    row.tooltip(move |window, cx| Tooltip::new(refs.clone()).build(window, cx)).child(
                                        h_flex()
                                            .flex_shrink_0()
                                            .gap_1()
                                            .child(
                                                h_flex().id("detail-commit-ref").test_support().min_w(px(40.)).max_w(px(102.)).child(
                                                    compact_tag(Tag::secondary().outline())
                                                        .w_full()
                                                        .min_w_0()
                                                        .child(div().min_w_0().truncate().text_ellipsis_middle().child(first)),
                                                ),
                                            )
                                            .when(additional > 0, |chips| {
                                                chips.child(compact_tag(Tag::secondary().outline()).flex_none().child(format!("+{additional}")))
                                            }),
                                    )
                                })
                                .child(
                                    div()
                                        .flex_none()
                                        .text_size(ROW_META_FONT)
                                        .text_color(cx.theme().muted_foreground)
                                        .child(model::ago(now, commit.authored_at)),
                                );
                            (format!("detail-commit-{}", commit.sha), format!("{short} {}", commit.subject), content.into_any_element())
                        }
                        CommitRow::File { sha, file } => {
                            let (badge, code) = match file.change {
                                Change::Added | Change::Untracked => (Tag::success(), "A"),
                                Change::Modified => (Tag::warning(), "M"),
                                Change::Deleted => (Tag::danger(), "D"),
                                Change::Renamed => (Tag::info(), "R"),
                                Change::Conflicted => (Tag::danger(), "!"),
                            };
                            let path = &file.path;
                            (
                                format!("detail-commit-file-{sha}-{path}"),
                                path.clone(),
                                h_flex()
                                    .w_full()
                                    .min_w_0()
                                    .gap_2()
                                    .child(compact_tag(badge.outline()).flex_none().child(reading_text("detail-commit-file-status", code)))
                                    .child(div().min_w_0().truncate().font_family(cx.theme().mono_font_family.clone()).child(path.clone()))
                                    .into_any_element(),
                            )
                        }
                        CommitRow::Note(note) => (
                            "detail-commit-files-state".into(),
                            note.clone(),
                            div().pl_4().truncate().text_color(cx.theme().muted_foreground).child(note.clone()).into_any_element(),
                        ),
                    };
                    let row = ListItem::new(id)
                        .role(Role::ListItem)
                        .aria_selected(selected == Some(ix))
                        .selected(selected == Some(ix))
                        .h(px(24.))
                        .py_0()
                        .px_3()
                        .w_full()
                        .text_size(UI_FONT)
                        .accessibility_label(label)
                        .child(content);
                    let Some(target) = target else {
                        return row.into_any_element();
                    };
                    let click_owner = owner.clone();
                    let menu_owner = owner.clone();
                    let open_file = match entry {
                        CommitRow::File { sha, file } => Some((repo.clone(), sha.clone(), subject.clone(), file.path.clone())),
                        _ => None,
                    };
                    let row = row.on_click(move |_, window, cx| {
                        let _ = click_owner.update(cx, |this, cx| {
                            let focus = if has_files { &this.detail.commit_focus } else { &this.detail.focus };
                            focus.focus(window, cx);
                            this.select_commit_row(ix, window, cx);
                            if let Some((repo, sha, subject, path)) = &open_file {
                                this.open_commit_changes(repo, sha, subject.as_deref(), path.clone(), window, cx);
                            }
                        });
                    });
                    match entry {
                        CommitRow::Revision(commit) => {
                            let dragged = DragRef { repo: repo.clone(), reference: RefTarget::Commit { sha: commit.sha.clone() } };
                            let onto = dragged.clone();
                            let drop_owner = owner.clone();
                            row.aria_expanded(expanded.as_ref() == Some(&commit.sha))
                                .on_drag(dragged, |drag: &DragRef, _, _, cx| cx.new(|_| CommitDrag(drag.reference.clone())))
                                .drag_over::<DragRef>({
                                    let onto = onto.clone();
                                    move |style, from, _, cx| {
                                        if valid_drop(from, &onto) { style.bg(cx.theme().tokens.drop_target) } else { style }
                                    }
                                })
                                .on_drop(move |from: &DragRef, window, cx| {
                                    if valid_drop(from, &onto) {
                                        let target = Target::Drop { repo: onto.repo.clone(), dragged: from.reference.clone(), onto: onto.reference.clone() };
                                        let position = window.mouse_position();
                                        let _ = drop_owner.update(cx, |this, cx| this.open_menu(target, position, window, cx));
                                    }
                                })
                                .context_menu(move |popup, window, cx| HjDesk::build_menu(popup, target.clone(), &menu_owner, window, cx))
                                .into_any_element()
                        }
                        _ => row.context_menu(move |popup, window, cx| HjDesk::build_menu(popup, target.clone(), &menu_owner, window, cx)).into_any_element(),
                    }
                })
                .collect()
        })
        .size_full()
        .track_scroll(&self.detail.commit_scroll);
        self.list_container(DetailList::Commits, list, cx)
    }
}

fn valid_drop(from: &DragRef, onto: &DragRef) -> bool {
    from.repo == onto.repo && from.reference != onto.reference
}

struct CommitDrag(RefTarget);

impl Render for CommitDrag {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let RefTarget::Commit { sha } = &self.0 else { unreachable!("only commits use this preview") };
        div()
            .text_size(ROW_META_FONT)
            .font_family(cx.theme().mono_font_family.clone())
            .bg(cx.theme().background)
            .border_1()
            .border_color(cx.theme().border)
            .rounded(cx.theme().radius_lg)
            .px_2()
            .py_1()
            .child(sha.get(..7).unwrap_or(sha).to_owned())
    }
}

impl HjDesk {
    pub(super) fn render_detail(&mut self, cx: &mut Context<Self>) -> AnyElement {
        if let Some(parent) = self.render_parent(cx) {
            return parent;
        }
        let selection = self.detail.selection.as_ref();
        let cherry_pick = self.graph_commit_action();
        let multiple = cherry_pick.as_ref().map(|(_, count, _)| *count);
        let pick_problem = cherry_pick.as_ref().and_then(|(_, _, problem)| *problem);
        let (name, target) = if let Some((target, count, _)) = cherry_pick {
            (format!("{count} commits selected"), Some(target))
        } else {
            match selection {
                Some(Selection::Ticket(key) | Selection::TicketRow { key, .. }) => {
                    let target = self.ticket_target().or_else(|| {
                        let (_, source) = selection?.ticket_ref()?;
                        let ticket = self
                            .tickets
                            .all()
                            .iter()
                            .find(|ticket| ticket.key == *key && source.is_none_or(|source| ticket.source.as_ref() == Some(source)))?;
                        Some(Target::Ticket { ticket: ticket.clone(), transitions: Vec::new() })
                    });
                    (key.as_str().to_owned(), target)
                }
                Some(Selection::InRepo { repo, kind: SelectionKind::Stash, name }) => {
                    let stash = self.snapshot.repos.iter().find(|data| &data.id == repo).and_then(|data| data.stashes.iter().find(|stash| &stash.sha == name));
                    stash.map_or_else(
                        || (name.clone(), None),
                        |stash| (format!("{} · {}", stash.name, stash.message), Some(Target::Stash { repo: repo.clone(), name: stash.name.clone() })),
                    )
                }
                Some(Selection::InRepo { repo, kind: SelectionKind::Commit, name }) => {
                    let target = self.detail.git().and_then(|git| git.work.commits.first()).map(|commit| Target::Commit {
                        repo: repo.clone(),
                        sha: commit.sha.clone(),
                        subject: commit.subject.clone(),
                        is_head: repo_head(&self.snapshot, repo) == Some(&commit.sha),
                    });
                    (short_sha(name).to_owned(), target)
                }
                Some(Selection::InRepo { repo, kind: SelectionKind::PullRequest | SelectionKind::ItemPr, name }) => {
                    let target = match self.detail.content.as_ref() {
                        Some(Ok(Content::PullRequest(view))) => Some(Target::PullRequest { repo: repo.clone(), pr: view.pr.clone() }),
                        _ => None,
                    };
                    (format!("Pull request #{name}"), target)
                }
                Some(Selection::InRepo { kind: SelectionKind::Agent, name: address, .. }) => {
                    let terminal = agent::terminal(&self.snapshot.terminals, address);
                    let name = agent::display_title(terminal, address).to_owned();
                    (name, terminal.cloned().map(|terminal| Target::Agent { terminal }))
                }
                Some(Selection::InRepo { kind: SelectionKind::Worktree, name, .. }) => (name.clone(), self.selected_worktree_target()),
                Some(Selection::InRepo { name, .. }) => (
                    name.clone(),
                    self.work.selected_row().filter(|row| row.selection().as_ref() == selection).and_then(|row| model::target(row, &self.snapshot)),
                ),
                None => ("Detail".into(), None),
            }
        };
        let loading = multiple.is_none() && (self.detail.pending || self.detail.flights.iter().any(|(active, _)| Some(active) == self.ui.selected.as_ref()));
        let list_has_focus = multiple.is_none()
            && (matches!(self.detail.content, Some(Ok(Content::Ticket(_))))
                || self.detail.git().is_some_and(|git| git.dir.is_some() || !self.detail.commit_rows.is_empty()));
        let commit_header = multiple.is_none() && matches!(selection, Some(Selection::InRepo { kind: SelectionKind::Commit, .. }));
        let header = h_flex()
            .id("detail-header")
            .test_support()
            .h(PANE_HEADER_H)
            .flex_none()
            .gap_2()
            .px_3()
            .border_b_1()
            .border_color(cx.theme().border)
            .child(
                div()
                    .id("detail-title")
                    .accessibility_id("detail-title")
                    .test_support()
                    .role(Role::Label)
                    .aria_label(name.clone())
                    .when(!commit_header, |title| title.flex_1())
                    .when(commit_header, |title| title.flex_none())
                    .min_w_0()
                    .truncate()
                    .font_semibold()
                    .text_size(UI_FONT)
                    .when(multiple.is_some(), |title| title.font_features(tabular_numbers()))
                    .when(
                        multiple.is_none()
                            && matches!(
                                selection,
                                Some(Selection::InRepo {
                                    kind: SelectionKind::Item | SelectionKind::Local | SelectionKind::RemoteBranch | SelectionKind::Commit,
                                    ..
                                })
                            ),
                        |title| title.font_family(cx.theme().mono_font_family.clone()),
                    )
                    .child(name),
            )
            .when(commit_header, |header| {
                header
                    .when_some(target.as_ref(), |header, target| {
                        let target = target.clone();
                        header.child(
                            Button::new("detail-copy-sha")
                                .accessibility_id("detail-copy-sha")
                                .small()
                                .ghost()
                                .icon(IconName::Copy)
                                .tooltip("Copy full commit SHA")
                                .accessibility_label("Copy full commit SHA")
                                .on_click(cx.listener(move |this, _, window, cx| this.invoke(target.clone(), "copy.sha", window, cx))),
                        )
                    })
                    .child(div().flex_1())
            });
        let actions = h_flex().flex_none().gap_1().when(loading, |actions| {
            actions.child(
                div()
                    .id("detail-loading")
                    .test_support()
                    .role(Role::Image)
                    .aria_label("Loading selected detail")
                    .flex_none()
                    .child(Spinner::new().xsmall().color(cx.theme().muted_foreground)),
            )
        });
        let relation = self.parent_relation(cx);
        let close = detail_close(cx);
        let header = if let Some(target) = target {
            let desk = cx.entity().downgrade();
            let menu_desk = desk.clone();
            let menu_target = target.clone();
            let start = match &target {
                Target::Ticket { ticket, .. } if !self.snapshot.items.iter().any(|item| item.tickets.contains(&ticket.key)) => {
                    self.start_work_button("detail-start-work", "Start…", &target, cx)
                }
                Target::Commits { shas, .. } => self.session.as_ref().map(|_| {
                    const PICK: &str = "commits.cherry-pick";
                    let cherry_pick = target.clone();
                    Button::new("detail-cherry-pick-commits")
                        .small()
                        .primary()
                        .desk_label(format!("Cherry-pick {}…", shas.len()))
                        .disabled(pick_problem.is_some() || self.menus.is_running(&target, PICK))
                        .when_some(pick_problem, |button, reason| button.tooltip(reason))
                        .on_click(cx.listener(move |desk, _, window, cx| desk.invoke(cherry_pick.clone(), PICK, window, cx)))
                        .into_any_element()
                }),
                _ => None,
            };
            let actions = actions.children(start).child(
                Button::new("detail-actions")
                    .small()
                    .ghost()
                    .icon(IconName::Ellipsis)
                    .tooltip("Actions")
                    .accessibility_label("Actions")
                    // A click listener advertises AX Click; GPUI's press sends mouse down/up to the dropdown.
                    .on_click(|_, _, _| {})
                    .dropdown_menu(move |popup, window, cx| HjDesk::build_menu(popup, menu_target.clone(), &menu_desk, window, cx)),
            );
            header
                .child(actions.child(close))
                .context_menu(move |popup, window, cx| HjDesk::build_menu(popup, target.clone(), &desk, window, cx))
                .into_any_element()
        } else {
            header.child(actions.child(close)).into_any_element()
        };
        let content = if let Some(count) = multiple {
            let desk = cx.weak_entity();
            let now = self.snapshot_time();
            uniform_list("detail-selected-commits", count, move |range, _, cx| {
                let Some(desk) = desk.upgrade() else { return Vec::new() };
                let Some(commits) = desk.read(cx).graph_selected_commits() else { return Vec::new() };
                let muted = cx.theme().muted_foreground;
                commits
                    .rev()
                    .skip(range.start)
                    .take(range.len())
                    .map(|commit| {
                        let sha = commit.sha.get(..7).unwrap_or(&commit.sha).to_owned();
                        let subject = SharedString::from(&commit.subject);
                        let age = model::ago(now, commit.authored_at);
                        let date = commit.authored_at;
                        h_flex()
                            .id(SharedString::from(format!("detail-selected-commit-{}", commit.sha)))
                            .test_support()
                            .role(Role::ListItem)
                            .aria_label(format!("{sha} · {subject} · {age}"))
                            .h(px(24.))
                            .w_full()
                            .pl_3()
                            .pr_4()
                            .gap_2()
                            .child(
                                div()
                                    .flex_none()
                                    .font_family(cx.theme().mono_font_family.clone())
                                    .font_features(tabular_numbers())
                                    .text_size(ROW_META_FONT)
                                    .text_color(muted)
                                    .child(sha),
                            )
                            .child(
                                div()
                                    .id("detail-selected-subject")
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(ROW_FONT)
                                    .child(subject.clone())
                                    .tooltip(move |window, cx| Tooltip::new(subject.clone()).build(window, cx)),
                            )
                            .child(
                                div()
                                    .id("detail-selected-age")
                                    .flex_none()
                                    .font_features(tabular_numbers())
                                    .text_size(ROW_META_FONT)
                                    .text_color(muted)
                                    .child(age)
                                    .tooltip(move |window, cx| Tooltip::new(time::iso_utc(date)).build(window, cx)),
                            )
                            .into_any_element()
                    })
                    .collect()
            })
            .size_full()
            .test_support()
            .into_any_element()
        } else {
            match self.detail.content.as_ref() {
                Some(Ok(Content::Ticket(ticket))) => self.render_ticket(ticket, cx),
                Some(Ok(Content::PullRequest(pr))) => self.render_pull_request(pr, cx),
                Some(Ok(Content::Git(detail))) => self.render_git_detail(detail, cx),
                Some(Ok(Content::Stash(paths))) => {
                    if paths.is_empty() {
                        hint("No files in this stash", cx)
                    } else {
                        let paths = paths.clone();
                        uniform_list("detail-stash-files", paths.len(), move |range, _, cx| {
                            range
                                .map(|ix| {
                                    div()
                                        .h(px(24.))
                                        .px_3()
                                        .truncate()
                                        .text_size(UI_FONT)
                                        .font_family(cx.theme().mono_font_family.clone())
                                        .child(paths[ix].clone())
                                        .into_any_element()
                                })
                                .collect()
                        })
                        .size_full()
                        .into_any_element()
                    }
                }
                Some(Ok(Content::Agent(tail))) => self.render_agent(tail.as_ref(), cx),
                Some(Ok(Content::Header)) => hint("No additional details", cx),
                Some(Err(err)) => div()
                    .id("detail-problem")
                    .test_support()
                    .aria_label(err.clone())
                    .p_3()
                    .text_size(UI_FONT)
                    .text_color(cx.theme().warning)
                    .child(err.clone())
                    .into_any_element(),
                None if loading => hint("No details yet", cx),
                None => hint("No additional details", cx),
            }
        };
        detail_surface(&self.detail.pane_focus)
            .child(header)
            .children(relation)
            .child(div().flex_1().min_h_0().when(!list_has_focus, |pane| pane.track_focus(&self.detail.focus)).child(content))
            .into_any_element()
    }

    fn render_pull_request(&self, view: &Arc<PrView>, cx: &Context<Self>) -> AnyElement {
        let owner = cx.entity().downgrade();
        let document = body::Document::new(owner.clone(), &self.detail.images);
        let view = view.clone();
        let now = self.snapshot_time();
        let highlighted = self.detail.highlighted_comment_id.clone();
        let scroll = &self.detail.thread_scroll;
        let repo = self.detail.selection.as_ref().and_then(Selection::repo).unwrap_or_default().to_owned();
        let thread = list(scroll.clone(), move |ix, _, cx| {
            if ix == 0 {
                let Some(desk) = owner.upgrade() else { return div().into_any_element() };
                let status = match &view.comments {
                    None => Some("Loading comments…"),
                    Some(Err(_)) => Some("Could not load comments"),
                    Some(Ok(comments)) if comments.is_empty() => Some("No comments"),
                    _ => None,
                };
                return desk.read(cx).render_pull_request_header(&view.pr, status, &owner, cx);
            }
            let comment = &view.comments()[ix - 1];
            let highlighted = highlighted.as_deref() == Some(comment.id.as_str());
            let age = time::epoch_seconds(&comment.created).map_or_else(|| comment.created.clone(), |created| model::ago(now, created));
            let row = CommentRow::Pr { repo: repo.clone(), pr_id: view.pr.id, id: comment.id.clone() };
            let menu_owner = owner.clone();
            let action = comment_herdr::row_button(owner.clone(), row.clone());
            div()
                .w_full()
                .px_3()
                .pb_2()
                .child(
                    comment_row(format!("detail-pr-comment-{}", comment.id), highlighted, cx)
                        .child(
                            h_flex()
                                .w_full()
                                .min_w_0()
                                .gap_2()
                                .text_size(ROW_META_FONT)
                                .child(
                                    reading_text("detail-pr-comment-author", comment.author.clone())
                                        .font_semibold()
                                        .min_w_0()
                                        .truncate()
                                        .text_ellipsis_middle(),
                                )
                                .child(reading_text("detail-pr-comment-time", age).flex_shrink_0().text_color(cx.theme().muted_foreground))
                                .when(highlighted, |header| header.child(comment_highlight(cx)))
                                .child(div().flex_1())
                                .child(action),
                        )
                        .when_some(comment.location.as_ref(), |row, location| {
                            row.child(
                                h_flex().w_full().min_w_0().child(
                                    compact_tag(Tag::secondary().outline()).min_w_0().max_w_full().child(
                                        reading_text("detail-pr-comment-location", location.clone())
                                            .min_w_0()
                                            .truncate()
                                            .text_ellipsis_middle()
                                            .text_size(ROW_META_FONT)
                                            .font_family(cx.theme().mono_font_family.clone())
                                            .tooltip({
                                                let location = location.clone();
                                                move |window, cx| Tooltip::new(location.clone()).build(window, cx)
                                            }),
                                    ),
                                ),
                            )
                        })
                        .child(document.draw("detail-pr-comment-body", &TicketBody::from(comment.body.as_str()), None, cx))
                        .context_menu(move |popup, _, _| comment_herdr::row_menu(popup, menu_owner.clone(), row.clone())),
                )
                .into_any_element()
        })
        .size_full();
        Self::comment_viewport(div(), "detail-pr-scroll", scroll, &self.detail.focus, cx).child(thread).child(Scrollbar::vertical(scroll)).into_any_element()
    }

    fn render_pull_request_header(&self, pr: &PullRequest, comment_status: Option<&'static str>, owner: &WeakEntity<Self>, cx: &App) -> AnyElement {
        let repo = self.detail.selection.as_ref().and_then(Selection::repo).expect("a pull request has a repository");
        let item = self.snapshot.item(repo, &pr.source);
        let (tag, state) = match pr.state {
            PrState::Open => (Tag::info(), "Open"),
            PrState::Draft => (Tag::secondary().outline(), "Draft"),
            PrState::Merged => (Tag::success(), "Merged"),
            PrState::Declined => (Tag::danger().outline(), "Declined"),
        };
        let target = Target::PullRequest { repo: repo.to_owned(), pr: pr.clone() };
        let session = self.session.as_ref();
        let problem = session.map_or(Some("No Forge connected"), |session| session.backend.forge_write_problem(repo)).or_else(|| action::pr_closed_problem(pr));
        let action_button = |button_id: &'static str, label: &'static str, id: &'static str| {
            let running = self.menus.is_running(&target, id);
            let target = target.clone();
            Button::new(button_id)
                .accessibility_id(button_id)
                .small()
                .outline()
                .desk_label(label)
                .disabled(problem.is_some())
                .loading(running)
                .when_some(problem.map(str::to_owned), |button, reason| button.tooltip(reason))
                .on_click({
                    let owner = owner.clone();
                    move |_, window, cx| {
                        let _ = owner.update(cx, |desk, cx| desk.invoke(target.clone(), id, window, cx));
                    }
                })
        };
        let muted = cx.theme().muted_foreground;
        v_flex()
            .w_full()
            .p_3()
            .gap_4()
            .child(
                v_flex()
                    .gap_2()
                    .child(
                        h_flex()
                            .gap_2()
                            .flex_wrap()
                            .child(div().id("detail-pr-status-chip").test_support().child(compact_tag(tag).child(reading_text("detail-pr-state", state))))
                            .when(!pr.author.is_empty(), |row| {
                                row.child(reading_text("detail-pr-author", format!("By {}", pr.author)).text_size(ROW_META_FONT).text_color(muted))
                            })
                            .child(div().flex_1())
                            .child(action_button("detail-pr-approve", "Approve", "pr.approve"))
                            .child(action_button("detail-pr-merge", "Merge", "pr.merge:merge"))
                            .when(!pr.url.is_empty(), |row| {
                                let open = format!("open.url:{}", pr.url);
                                let target = target.clone();
                                row.child(
                                    Button::new("detail-pr-open")
                                        .small()
                                        .ghost()
                                        .icon(IconName::ExternalLink)
                                        .tooltip("Open in browser")
                                        .accessibility_label("Open in browser")
                                        .on_click({
                                            let owner = owner.clone();
                                            move |_, window, cx| {
                                                let _ = owner.update(cx, |desk, cx| desk.invoke(target.clone(), &open, window, cx));
                                            }
                                        }),
                                )
                            }),
                    )
                    .child(reading_text("detail-pr-title", pr.title.clone()).text_size(UI_FONT).font_semibold())
                    .child(
                        reading_text("detail-pr-branches", format!("{} → {}", pr.source, pr.target))
                            .text_size(ROW_META_FONT)
                            .text_color(muted)
                            .font_family(cx.theme().mono_font_family.clone()),
                    ),
            )
            .when(!pr.reviewers.is_empty(), |pane| {
                pane.child(v_flex().gap_1().child(section_label("Reviewers", cx)).children(pr.reviewers.iter().enumerate().map(|(ix, reviewer)| {
                    let label = match reviewer.state {
                        Some(ReviewState::Approved) => "Approved",
                        Some(ReviewState::ChangesRequested) => "Changes requested",
                        Some(ReviewState::Commented) => "Commented",
                        Some(ReviewState::Dismissed) => "Dismissed",
                        Some(ReviewState::Pending) => "Pending",
                        None => "",
                    };
                    h_flex().gap_2().text_size(UI_FONT).child(reading_text(("detail-pr-reviewer", ix), reviewer.name.clone())).when(!label.is_empty(), |row| {
                        row.child(reading_text(("detail-pr-reviewer-state", ix), label).text_size(ROW_META_FONT).text_color(muted))
                    })
                })))
            })
            .when_some(item, |pane, item| {
                pane.when(!item.tickets.is_empty(), |pane| {
                    pane.child(v_flex().gap_1().child(section_label("Linked Tickets", cx)).child(h_flex().flex_wrap().gap_1().children(
                        item.tickets.iter().enumerate().map(|(ix, key)| {
                            compact_tag(Tag::secondary().outline())
                                .child(reading_text(("detail-pr-ticket", ix), key.as_str().to_owned()).font_family(cx.theme().mono_font_family.clone()))
                        }),
                    )))
                })
                .when_some(item.worktree_path(), |pane, path| {
                    pane.child(
                        v_flex().gap_1().child(section_label("Worktree", cx)).child(
                            reading_text("detail-pr-worktree", path.to_string_lossy().into_owned())
                                .text_size(ROW_META_FONT)
                                .font_family(cx.theme().mono_font_family.clone()),
                        ),
                    )
                })
            })
            .child(v_flex().gap_1().child(section_label("Description", cx)).map(|section| {
                match &self.detail.pr_description {
                    Some(input) => section.child(
                        // A read-only editor still has internal padding even with no frame.
                        Textarea::new(input)
                            .small()
                            .readonly(true)
                            .appearance(false)
                            .bordered(false)
                            .p_0()
                            .ml(-Size::Small.input_px())
                            .text_size(UI_FONT)
                            .line_height(px(20.))
                            .accessibility_id("detail-pr-description")
                            .aria_label("Description"),
                    ),
                    None => section.child(reading_text("detail-pr-description-empty", "No description").text_size(UI_FONT).text_color(muted)),
                }
            }))
            .child(v_flex().gap_1().child(section_label("Comments", cx)).when_some(comment_status, |section, status| {
                section.child(reading_text("detail-pr-comments-status", status).text_color(muted).text_size(UI_FONT))
            }))
            .into_any_element()
    }

    fn comment_viewport(
        surface: Div,
        id: &'static str,
        scroll: &ListState,
        focus: &FocusHandle,
        cx: &Context<Self>,
    ) -> gpui_kit::base::ObservedElement<Stateful<Div>> {
        let (top, bottom) = (scroll.clone(), scroll.clone());
        surface
            .id(id)
            .test_support()
            .accessibility_id(id)
            .role(Role::List)
            .relative()
            .flex_1()
            .size_full()
            .min_h_0()
            .track_focus(focus)
            .tab_index(0)
            .key_context("DeskTicketDetail")
            .on_action(cx.listener(move |_, _: &Home, _, cx| {
                top.scroll_to(Default::default());
                cx.notify();
            }))
            .on_action(cx.listener(move |_, _: &End, _, cx| {
                bottom.scroll_to_end();
                cx.notify();
            }))
    }

    fn render_ticket(&self, view: &Arc<TicketView>, cx: &Context<Self>) -> AnyElement {
        let scroll = &self.detail.thread_scroll;
        let owner = cx.entity().downgrade();
        let document = body::Document::new(owner.clone(), &self.detail.images);
        let running = self.menus.is_running(&view.target(), COMMENT);
        let ticket = view.clone();
        let now = self.snapshot_time();
        let viewport = document.clone();
        let highlighted = self.detail.highlighted_comment_id.clone();
        let status_focus = self.detail.ticket_status_focus.clone();
        let thread = list(scroll.clone(), move |ix, _, cx| {
            if ix == 0 {
                return Self::render_ticket_summary(&ticket, &owner, &document, &status_focus, cx);
            }
            #[cfg(test)]
            ticket.built_comments.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let comment = &ticket.comments[ix - 1];
            let highlighted = highlighted.as_deref() == Some(comment.id.as_str());
            let row = CommentRow::Ticket { key: ticket.ticket.key.clone(), source: ticket.ticket.source.clone(), id: comment.id.clone() };
            let menu_owner = owner.clone();
            let action = comment_herdr::row_button(owner.clone(), row.clone());
            div()
                .w_full()
                .px_3()
                .pb_2()
                .child(
                    comment_row(format!("detail-comment-{}", comment.id), highlighted, cx)
                        .child(
                            h_flex()
                                .min_w_0()
                                .gap_2()
                                .text_size(ROW_META_FONT)
                                .child(
                                    reading_text("detail-comment-author", comment.author.clone()).font_semibold().min_w_0().truncate().text_ellipsis_middle(),
                                )
                                .when_some(comment.created_at, |header, created_at| {
                                    header.child(reading_text("detail-comment-time", model::ago(now, created_at)).text_color(cx.theme().muted_foreground))
                                })
                                .when(highlighted, |header| header.child(comment_highlight(cx)))
                                .child(div().flex_1())
                                .child(action),
                        )
                        .child(document.draw("detail-comment-body", &comment.body, None, cx))
                        .context_menu(move |popup, _, _| comment_herdr::row_menu(popup, menu_owner.clone(), row.clone())),
                )
                .into_any_element()
        })
        .size_full();
        v_flex()
            .size_full()
            .min_h_0()
            .child(
                Self::comment_viewport(
                    div().on_children_prepainted(move |_, window, cx| viewport.finish_viewport(window, cx)),
                    "detail-ticket-scroll",
                    scroll,
                    &self.detail.focus,
                    cx,
                )
                .child(thread)
                .child(Scrollbar::vertical(scroll)),
            )
            .when_some(self.detail.comment.as_ref(), |pane, input| pane.child(self.render_comment_composer(input, &view.ticket, running, cx)))
            .into_any_element()
    }

    fn render_comment_composer(&self, input: &Entity<TextareaState>, ticket: &Ticket, running: bool, cx: &Context<Self>) -> impl IntoElement {
        let draft = &self.detail.comment_draft;
        let state = input.read(cx);
        let current = self.detail.selection == self.ui.selected;
        let empty = draft.attachments.is_empty() && state.text().chars().all(char::is_whitespace);
        let can_attach = self.session.as_ref().is_some_and(|session| {
            session
                .backend
                .trackers
                .for_ticket(&ticket.key, ticket.source.as_ref())
                .is_ok_and(|tracker| !tracker.is_read_only() && tracker.supports_comment_attachments())
        });
        let search =
            draft.search.as_ref().filter(|search| current && !search.users.is_empty() && MentionQuery::in_input(state).as_ref() == Some(&search.query));
        v_flex()
            .flex_none()
            .p_3()
            .gap_2()
            .border_t_1()
            .border_color(cx.theme().border)
            .child(
                div()
                    .id("detail-comment-input")
                    .test_support()
                    .relative()
                    .when_some(search, |input, search| {
                        input
                            .key_context("DeskCommentMention")
                            .on_action(cx.listener(|desk, _: &MentionPrevious, _, cx| desk.move_comment_mention(false, cx)))
                            .on_action(cx.listener(|desk, _: &MentionNext, _, cx| desk.move_comment_mention(true, cx)))
                            .on_action(cx.listener(|desk, _: &MentionPick, window, cx| desk.pick_comment_mention(None, window, cx)))
                            .on_action(cx.listener(|desk, _: &MentionDismiss, _, cx| {
                                desk.detail.comment_draft.dismiss_mentions();
                                cx.notify();
                            }))
                            .child(deferred(self.render_comment_mentions(search, cx)))
                    })
                    .child(Textarea::new(input).accessibility_id("detail-comment-input").small().text_size(UI_FONT).aria_label("Add a comment")),
            )
            .when(!draft.attachments.is_empty(), |composer| {
                composer.child(h_flex().id("detail-comment-attachments").test_support().gap_1().flex_wrap().children(draft.attachments.iter().enumerate().map(
                    |(ix, queued)| {
                        let remove = format!("Remove {}", queued.file.name);
                        let action = format!("detail-comment-attachment-remove-{ix}");
                        let name = queued.file.name.clone();
                        h_flex()
                            .gap_1()
                            .pl_2()
                            .min_w_0()
                            .max_w_full()
                            .rounded(cx.theme().radius)
                            .border_1()
                            .border_color(cx.theme().border)
                            .child(div().min_w_0().truncate().text_size(ROW_META_FONT).child(name))
                            .child(
                                div()
                                    .flex_none()
                                    .text_size(ROW_META_FONT)
                                    .text_color(cx.theme().muted_foreground)
                                    .child(comment_file_size(queued.file.size.unwrap_or_default())),
                            )
                            .child(
                                Button::new(action.clone())
                                    .accessibility_id(action)
                                    .accessibility_label(remove.clone())
                                    .tooltip(remove)
                                    .ghost()
                                    .xsmall()
                                    .icon(IconName::Close)
                                    .disabled(running || draft.picker.is_some())
                                    .on_click(cx.listener(move |desk, _, _, cx| {
                                        let draft = &mut desk.detail.comment_draft;
                                        if ix < draft.attachments.len() {
                                            draft.attachments.remove(ix);
                                        }
                                        draft.attachment_error = None;
                                        cx.notify();
                                    })),
                            )
                    },
                )))
            })
            .when_some(draft.attachment_error.clone(), |composer, error| {
                composer.child(reading_text("detail-comment-attachment-error", error).text_size(ROW_META_FONT).text_color(cx.theme().danger))
            })
            .child(
                h_flex()
                    .justify_end()
                    .gap_1()
                    .when(can_attach, |footer| {
                        footer.child(
                            Button::new("detail-comment-attach")
                                .accessibility_id("detail-comment-attach")
                                .accessibility_label("Attach image or video")
                                .small()
                                .ghost()
                                .icon(body::attachment_icon(gpui_kit::assets::IconName::Paperclip))
                                .tooltip("Attach image or video")
                                .disabled(!current || running || draft.picker.is_some() || draft.attachments.len() >= COMMENT_ATTACHMENT_COUNT)
                                .on_click(cx.listener(|desk, _, window, cx| desk.choose_comment_attachments(window, cx))),
                        )
                    })
                    .child(
                        Button::new("detail-comment-submit")
                            .accessibility_id("detail-comment-submit")
                            .small()
                            .primary()
                            .label("Comment")
                            .disabled(empty || !current || draft.picker.is_some())
                            .loading(running)
                            .when(empty, |button| button.tooltip(if can_attach { "Enter a comment or attach a file" } else { "Enter a comment" }))
                            .on_click(cx.listener(|this, _, window, cx| this.submit_comment(window, cx))),
                    ),
            )
    }

    fn render_comment_mentions(&self, search: &MentionSearch, cx: &Context<Self>) -> impl IntoElement {
        v_flex()
            .id("detail-comment-mentions")
            .test_support()
            .absolute()
            .bottom_full()
            .mb_1()
            .left_0()
            .w(px(280.))
            .max_w_full()
            .p_1()
            .rounded(cx.theme().radius)
            .border_1()
            .border_color(cx.theme().border)
            .bg(cx.theme().popover)
            .shadow_md()
            .role(Role::ListBox)
            .aria_label("Mention suggestions")
            .children(search.users.iter().enumerate().map(|(ix, user)| {
                let id = format!("detail-comment-mention-{ix}");
                let name = user.display_name.clone();
                let label = user.email.as_ref().map_or_else(|| name.clone(), |email| format!("{name}, {email}"));
                let selected = ix == search.active;
                h_flex()
                    .id(id.clone())
                    .test_support()
                    .accessibility_id(id)
                    .aria_label(label)
                    .role(Role::ListBoxOption)
                    .aria_selected(selected)
                    .h_6()
                    .px_2()
                    .gap_2()
                    .min_w_0()
                    .rounded(cx.theme().radius)
                    .cursor_pointer()
                    .when(selected, |row| row.bg(cx.theme().accent))
                    .hover(|row| row.bg(cx.theme().accent))
                    .child(div().min_w_0().truncate().text_size(UI_FONT).child(name))
                    .when_some(user.email.clone(), |row, email| {
                        row.child(div().min_w_0().truncate().text_size(ROW_META_FONT).text_color(cx.theme().muted_foreground).child(email))
                    })
                    .on_click(cx.listener(move |desk, _, window, cx| desk.pick_comment_mention(Some(ix), window, cx)))
            }))
    }

    fn render_ticket_status(view: &Arc<TicketView>, owner: &WeakEntity<Self>, focus: &FocusHandle, can_change: bool) -> AnyElement {
        let status = &view.ticket.status;
        let tag = match status.category {
            StatusCategory::Todo => Tag::secondary(),
            StatusCategory::InProgress => Tag::info(),
            StatusCategory::Done => Tag::success(),
        };
        let pill = div().id("detail-ticket-status-pill").test_support().child(
            compact_tag(tag)
                .gap_0p5()
                .child(reading_text("detail-ticket-status", status.name.clone()))
                .when(can_change, |tag| tag.child(Icon::new(IconName::ChevronDown).with_size(Size::Size(px(9.))))),
        );
        if !can_change {
            return div().id("detail-ticket-status-chip").test_support().child(pill).into_any_element();
        }

        let view = view.clone();
        let owner = owner.clone();
        let menu_focus = focus.clone();
        Button::new("detail-ticket-status-chip")
            .ghost()
            .small()
            .compact()
            .track_focus(focus)
            .accessibility_label(format!("Status: {}, change status", status.name))
            .px_0()
            .cursor_pointer()
            .child(pill)
            // Advertise AX Click; the dropdown handles the synthetic mouse press.
            .on_click(|_, _, _| {})
            .dropdown_menu(move |menu, _, _| {
                let menu = menu
                    .accessibility_label("Change ticket status")
                    .action_context(menu_focus.clone())
                    .scrollable(true)
                    .item(PopupMenuItem::new(view.ticket.status.name.clone()).checked(true).disabled(true));
                let target = Arc::new(view.target());
                view.transitions.iter().fold(menu, |menu, transition| {
                    let action = format!("ticket.transition:{}", transition.id);
                    let owner = owner.clone();
                    let target = target.clone();
                    let name: SharedString = transition.to.name.clone().into();
                    let category = transition.to.category;
                    menu.item(
                        PopupMenuItem::element({
                            let name = name.clone();
                            move |_, cx| {
                                let theme = cx.theme();
                                let color = match category {
                                    StatusCategory::Todo => theme.muted_foreground,
                                    StatusCategory::InProgress => theme.info,
                                    StatusCategory::Done => theme.success,
                                };
                                h_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .gap_2()
                                    .child(div().min_w_0().truncate().child(name.clone()))
                                    .child(div().size_1p5().flex_none().rounded_full().bg(color))
                            }
                        })
                        .accessibility_label(name)
                        .on_click(move |_, window, cx| {
                            let _ = owner.update(cx, |this, cx| this.invoke((*target).clone(), &action, window, cx));
                        }),
                    )
                })
            })
            .into_any_element()
    }

    fn render_ticket_summary(view: &Arc<TicketView>, owner: &WeakEntity<Self>, document: &body::Document, status_focus: &FocusHandle, cx: &App) -> AnyElement {
        let ticket = &view.ticket;
        let description = document.draw("detail-ticket-description", &ticket.description, Some("No description"), cx);
        let meta = [Some(ticket.kind.as_str()), ticket.priority.as_deref(), ticket.assignee.as_deref(), ticket.sprint.as_deref()]
            .into_iter()
            .flatten()
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join(" · ");
        let url_target = view.target();
        let url_owner = owner.clone();
        // Local Git/Herdr refreshes repaint these rows without reopening the
        // Ticket document or replacing its comment thread and scroll state.
        let desk = owner.upgrade();
        let desk = desk.as_ref().map(|desk| desk.read(cx));
        // Saved details can expose workflows before the Tracker that owns this ticket can accept writes.
        let can_change_status = !view.transitions.is_empty()
            && desk
                .and_then(|desk| desk.session.as_ref())
                .is_some_and(|session| session.backend.trackers.for_ticket(&ticket.key, ticket.source.as_ref()).is_ok_and(|tracker| !tracker.is_read_only()));
        let configured = desk.and_then(HjDesk::desk);
        let mut links = desk.and_then(|desk| desk.ticket_work_items(&ticket.key)).into_iter().flatten().peekable();
        v_flex()
            .w_full()
            .min_w_0()
            .p_3()
            .gap_4()
            .child(
                v_flex()
                    .gap_2()
                    .child(
                        h_flex().gap_2().child(Self::render_ticket_status(view, owner, status_focus, can_change_status)).child(
                            Button::new("detail-ticket-open")
                                .ghost()
                                .small()
                                .icon(IconName::ExternalLink)
                                .accessibility_label("Open in browser")
                                .tooltip("Open in browser")
                                .on_click(move |_, window, cx| {
                                    let _ = url_owner.update(cx, |this, cx| this.invoke(url_target.clone(), "ticket.open", window, cx));
                                }),
                        ),
                    )
                    .child(reading_text("detail-ticket-title", ticket.title.clone()).text_size(UI_FONT).font_semibold())
                    .when(!meta.is_empty(), |header| {
                        header.child(reading_text("detail-ticket-meta", meta).text_size(ROW_META_FONT).text_color(cx.theme().muted_foreground))
                    }),
            )
            .when(links.peek().is_some(), |header| {
                header.child(v_flex().child(section_label("Linked work", cx)).children(links.map(|link| {
                    let (repo, branch) = (link.repo.clone(), link.branch.clone());
                    let ref_row = Row::Item { repo: repo.clone(), branch: branch.clone() };
                    let pr = LinkedPr::new(link.prs.iter().map(|pr| (link.repo.as_str(), pr)));
                    let agent = AgentState::most_urgent(&link.agents);
                    let click_owner = owner.clone();
                    let mark = configured.and_then(|desk| repo_mark(desk, &repo, cx));
                    let row = ListItem::new(format!("detail-work-{repo}-{branch}"))
                        .role(Role::Button)
                        .accessibility_label(if mark.is_some() { format!("{repo}: {branch}") } else { branch.clone() })
                        .min_h(px(24.))
                        .w_full()
                        .min_w_0()
                        .py_0()
                        .px_0()
                        .text_size(ROW_FONT)
                        .child(
                            h_flex()
                                .w_full()
                                .min_w_0()
                                .gap_1()
                                .when_some(mark, |row, color| {
                                    row.child(
                                        h_flex().flex_none().gap_1().child(repo_mark_dot(color)).child(
                                            div()
                                                .id("detail-work-repo")
                                                .test_support()
                                                .max_w(px(72.))
                                                .truncate()
                                                .text_ellipsis_middle()
                                                .text_size(ROW_META_FONT)
                                                .text_color(cx.theme().muted_foreground)
                                                .child(repo.clone()),
                                        ),
                                    )
                                })
                                .child(
                                    div()
                                        .id("detail-work-name")
                                        .test_support()
                                        .flex_1()
                                        .min_w_0()
                                        .font_family(cx.theme().mono_font_family.clone())
                                        .text_size(UI_FONT)
                                        .when(mark.is_none(), |name| name.whitespace_normal())
                                        .when(mark.is_some(), |name| {
                                            name.truncate().text_ellipsis_middle().tooltip({
                                                let full = branch.clone();
                                                move |window, cx| Tooltip::new(full.clone()).build(window, cx)
                                            })
                                        })
                                        .child(branch.clone()),
                                )
                                .children(link.worktree.as_ref().map(|tree| worktree_indicator("detail-work-tree", Some(tree), cx)))
                                .children(pr.as_ref().map(|pr| pr.chip("detail-work-pr")))
                                .children(agent.map(|agent| agent.indicator("detail-work-agent", Some(CHIP_H)))),
                        )
                        .on_click(move |_, window, cx| {
                            let _ = click_owner.update(cx, |this, cx| this.apply_view(&repo, ViewOp::Reveal(branch.clone()), window, cx));
                        });
                    if link.local.is_some() || link.remote.is_some() || link.worktree.is_some() {
                        let owner = owner.clone();
                        row.context_menu(move |popup, window, cx| {
                            let target = owner.upgrade().and_then(|desk| model::target(&ref_row, &desk.read(cx).snapshot));
                            if let Some(target) = target { HjDesk::build_menu(popup, target, &owner, window, cx) } else { popup }
                        })
                        .into_any_element()
                    } else {
                        row.into_any_element()
                    }
                })))
            })
            .child(v_flex().gap_1().child(section_label("Description", cx)).child(description))
            .child(v_flex().gap_3().child(section_label("Comments", cx)).when(view.comments.is_empty(), |list| {
                list.child(reading_text("detail-comments-empty", "No comments yet").text_size(UI_FONT).text_color(cx.theme().muted_foreground))
            }))
            .into_any_element()
    }

    fn render_git_detail(&self, detail: &GitDetail, cx: &Context<Self>) -> AnyElement {
        let comments = self.render_commits(detail, cx);
        let heading = self.render_git_metadata(detail, cx);
        let body = if let Some((dir, form)) = detail.dir.as_ref().zip(self.detail.commit_box.as_ref()) {
            div()
                .id(("detail-git-layout", self.detail.revision))
                .size_full()
                .child(
                    // Re-measure after a row appears or disappears, unless the user dragged the divider.
                    v_resizable(("detail-file-rows", self.detail.files.len()))
                        .when_some(form.manual_split.as_ref(), |split, state| split.with_state(state))
                        .on_resize(cx.listener(|desk, state: &Entity<ResizableState>, _, _| {
                            if let Some(form) = &mut desk.detail.commit_box {
                                form.manual_split = Some(state.clone());
                            }
                        }))
                        .child(resizable_panel().h_auto().flex_grow_0().size_range(px(160.)..px(512.)).child(GitChanges {
                            files: self.render_files(&detail.repo, dir, cx),
                            form: self.render_commit_box(form, &detail.work.files, cx),
                            file_height: FILE_ROW_HEIGHT * self.detail.files.len() as f32,
                        }))
                        // The history grows into the remaining space instead of competing with the changes' intrinsic height.
                        .child(
                            resizable_panel().h_0().child(
                                v_flex()
                                    .size_full()
                                    .min_h_0()
                                    .child(div().px_3().py_1().child(section_label("Commits", cx)))
                                    .child(div().flex_1().min_h_0().child(comments)),
                            ),
                        ),
                )
                .into_any_element()
        } else {
            v_flex()
                .size_full()
                .min_h_0()
                .when_some(detail.branch.as_ref().zip(self.snapshot.repo_env(&detail.repo)), |pane, (branch, repo)| {
                    if matches!(self.detail.selection, Some(Selection::InRepo { kind: SelectionKind::Worktree, .. })) {
                        return pane;
                    }
                    let head = repo.head().unwrap_or("HEAD");
                    pane.child(
                        h_flex().px_3().py_2().gap_2().child(
                            Button::new("detail-compare-branch")
                                .accessibility_id("detail-compare-branch")
                                .small()
                                .outline()
                                .desk_label(repo.compare_head_label())
                                .tooltip(format!("{head} → {branch} · Committed changes only"))
                                .on_click(cx.listener(|desk, _, window, cx| {
                                    if let Some(target) = desk.detail.selection.as_ref().and_then(|s| s.branch_target(&desk.snapshot)) {
                                        desk.invoke(target, action::DIFF_HEAD, window, cx);
                                    } else {
                                        desk.action_error("This branch is no longer available", window, cx);
                                    }
                                })),
                        ),
                    )
                })
                .child(div().px_3().py_1().child(section_label(if detail.commit_message.is_some() { "Changed files" } else { "Commits" }, cx)))
                .child(div().flex_1().min_h_0().child(comments))
                .into_any_element()
        };
        v_flex().size_full().min_h_0().children(heading).child(div().flex_1().min_h_0().child(body)).into_any_element()
    }

    fn render_git_metadata(&self, detail: &GitDetail, cx: &Context<Self>) -> Option<AnyElement> {
        let Some(Selection::InRepo { kind, name, .. }) = &self.detail.selection else {
            return None;
        };
        if let Some((commit, message)) = detail.work.commits.first().zip(detail.commit_message.as_deref()) {
            let muted = cx.theme().muted_foreground;
            let date = time::local_day_clock(commit.authored_at);
            let age = model::ago(self.snapshot_time(), commit.authored_at);
            let metadata = |key: &'static str, value: AnyElement| {
                h_flex().min_h(px(20.)).gap_2().child(div().w(px(72.)).flex_none().text_color(muted).child(key)).child(div().min_w_0().flex_1().child(value))
            };
            let parents = h_flex().gap_2().flex_wrap().when(commit.parents.is_empty(), |row| row.child("None (root commit)")).children(
                commit.parents.iter().enumerate().map(|(ix, sha)| {
                    let selection = Selection::InRepo { repo: detail.repo.clone(), kind: SelectionKind::Commit, name: sha.clone() };
                    Button::new(("detail-commit-parent", ix))
                        .link()
                        .xsmall()
                        .h(px(20.))
                        .px_0()
                        .font_family(cx.theme().mono_font_family.clone())
                        .text_size(ROW_META_FONT)
                        .label(short_sha(sha).to_owned())
                        .on_click(cx.listener(move |this, _, window, cx| this.select_graph_revision(selection.clone(), window, cx)))
                }),
            );
            return Some(
                v_flex()
                    .px_3()
                    .py_2()
                    .gap_2()
                    .flex_none()
                    .border_b_1()
                    .border_color(cx.theme().border)
                    .child(
                        v_flex()
                            .id("detail-commit-message")
                            .test_support()
                            .role(Role::Label)
                            .aria_label(message.to_owned())
                            .max_h(px(104.))
                            .overflow_y_scroll()
                            .text_size(UI_FONT)
                            .children(message.lines().enumerate().map(|(ix, line)| {
                                div().when(ix == 0, |subject| subject.font_semibold()).when(line.is_empty(), |gap| gap.h_2()).child(line.to_owned())
                            })),
                    )
                    .child(
                        v_flex()
                            .text_size(ROW_META_FONT)
                            .child(metadata("Author", div().truncate().child(commit.author.clone()).into_any_element()))
                            .child(metadata("Date", reading_text("detail-commit-time", format!("{age} · {date}")).into_any_element()))
                            .child(metadata("Parents", parents.into_any_element())),
                    )
                    .into_any_element(),
            );
        }
        let branch = detail.branch.as_deref();
        let tree_path = (*kind == SelectionKind::Worktree).then(|| Path::new(name));
        let dir = detail.dir.as_deref().or(tree_path);
        let item = branch.and_then(|name| self.snapshot.item(&detail.repo, name)).or_else(|| {
            branch.and_then(|name| {
                self.snapshot.items.iter().find(|item| item.repo == detail.repo && item.remote.as_ref().is_some_and(|remote| remote.name == name))
            })
        });
        let prs = item.into_iter().flat_map(|item| item.prs.iter());
        let tickets = item.map_or_else(|| branch.map_or_else(Vec::new, hj_desk_core::ticket::TicketKey::find_all), |item| item.tickets.clone());
        if dir.is_none() && tickets.is_empty() && prs.clone().next().is_none() {
            return None;
        }
        let muted = cx.theme().muted_foreground;
        let mono = cx.theme().mono_font_family.clone();
        Some(
            v_flex()
                .px_3()
                .py_2()
                .gap_1()
                .text_size(ROW_META_FONT)
                .border_b_1()
                .border_color(cx.theme().border)
                .when_some(tree_path.and(branch), |header, branch| header.child(div().truncate().font_family(mono.clone()).child(branch.to_owned())))
                .when(!tickets.is_empty() || prs.clone().next().is_some(), |header| {
                    header.child(
                        h_flex()
                            .gap_1()
                            .flex_wrap()
                            .children(tickets.into_iter().map(|key| {
                                Button::new(format!("detail-linked-ticket-{key}"))
                                    .accessibility_id(format!("detail-linked-ticket-{key}"))
                                    .outline()
                                    .xsmall()
                                    .label(key.to_string())
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.ui.selected = Some(Selection::Ticket(key.clone()));
                                        this.work.clear_selection();
                                        this.rebuild_toolbar();
                                        this.detail.focus.focus(window, cx);
                                        this.reload_detail(window, cx);
                                        cx.notify();
                                    }))
                            }))
                            .children(prs.map(|pr| {
                                let tag = match pr.state {
                                    PrState::Open => Tag::info(),
                                    PrState::Draft => Tag::secondary().outline(),
                                    PrState::Merged => Tag::success(),
                                    PrState::Declined => Tag::danger().outline(),
                                };
                                compact_tag(tag).child(format!("#{}", pr.id))
                            })),
                    )
                })
                .when_some(dir, |header, dir| {
                    let path = dir.display().to_string();
                    let folder = dir.file_name().map_or_else(|| path.clone(), |name| name.to_string_lossy().into_owned());
                    header.child(
                        div()
                            .id("detail-worktree-path")
                            .aria_label(path.clone())
                            .truncate()
                            .font_family(mono)
                            .text_color(muted)
                            .tooltip(move |window, cx| Tooltip::new(path.clone()).build(window, cx))
                            .child(folder),
                    )
                })
                .into_any_element(),
        )
    }

    fn render_commit_box(&self, form: &CommitBox, files: &[FileStatus], cx: &Context<Self>) -> AnyElement {
        if let Some(op) = self.snapshot.repo_at(&form.dir).and_then(|repo| self.snapshot.repo_env(repo)).and_then(|repo| repo.operations.get(&form.dir)) {
            return div()
                .px_3()
                .py_2()
                .text_size(UI_FONT)
                .text_color(cx.theme().muted_foreground)
                .child(format!("{} · Review staged files, then continue above.", op.title()))
                .into_any_element();
        }
        let target = Target::Changes { dir: form.dir.clone() };
        let (chars, warning) = form.counter(cx);
        let theme = cx.theme();
        let count = format!("{chars}/72");
        let counter = div()
            .id("detail-commit-counter")
            .test_support()
            .aria_label(count.clone())
            .text_size(ROW_META_FONT)
            .font_family(theme.mono_font_family.clone())
            .text_color(if warning { theme.warning } else { theme.muted_foreground })
            .child(count);
        let problem = form.problem(files, cx);
        let review_steps = self.render_review_commit_steps(&form.dir, cx);
        let reviewing = review_steps.is_some();
        let commit_label = if !files.iter().any(|f| f.staged.is_some()) {
            "Stage files first"
        } else if form.amend && form.push && !reviewing {
            "Amend and push"
        } else if form.amend {
            "Amend"
        } else if form.push && !reviewing {
            "Commit and push"
        } else {
            "Commit"
        };
        v_flex()
            .id("detail-commit-form")
            .test_support()
            .flex_none()
            .p_3()
            .gap_2()
            .border_t_1()
            .border_color(theme.border)
            .children(review_steps)
            .child(
                div()
                    .id("detail-summary-input")
                    .test_support()
                    .child(Input::new(&form.summary).small().text_size(UI_FONT).aria_label("Commit summary").suffix(counter)),
            )
            .child(div().id("detail-body-input").test_support().child(Textarea::new(&form.body).small().text_size(UI_FONT).aria_label("Commit description")))
            .child(
                h_flex()
                    .gap_2()
                    .flex_wrap()
                    .child(
                        Button::new("detail-generate")
                            .small()
                            .outline()
                            .label("Generate")
                            .disabled(form.generate_problem.is_some())
                            .loading(self.menus.is_running(&target, GENERATE))
                            .when_some(form.generate_problem.clone(), |button, problem| button.tooltip(problem))
                            .on_click(cx.listener(|this, _, window, cx| this.generate_message(window, cx))),
                    )
                    .child(Checkbox::new("detail-amend").small().label("Amend").checked(form.amend).on_click(cx.listener(|this, checked: &bool, _, cx| {
                        if let Some(form) = &mut this.detail.commit_box {
                            form.amend = *checked;
                            cx.notify();
                        }
                    })))
                    .child(Checkbox::new("detail-no-verify").small().label("No verify").checked(form.no_verify).on_click(cx.listener(
                        |this, checked: &bool, _, cx| {
                            if let Some(form) = &mut this.detail.commit_box {
                                form.no_verify = *checked;
                                cx.notify();
                            }
                        },
                    )))
                    .when(!reviewing, |row| {
                        row.child(Checkbox::new("detail-push").small().label("Push").checked(form.push).on_click(cx.listener(|this, checked: &bool, _, cx| {
                            if let Some(form) = &mut this.detail.commit_box {
                                form.push = *checked;
                                cx.notify();
                            }
                        })))
                    })
                    .child(div().flex_1())
                    .child(
                        Button::new("detail-commit-submit")
                            .accessibility_id("detail-commit-submit")
                            .small()
                            .primary()
                            .label(commit_label)
                            .disabled(problem.is_some())
                            .loading(self.menus.is_running(&target, COMMIT))
                            .when_some(problem, |button, problem| button.tooltip(problem))
                            .on_click(cx.listener(|this, _, window, cx| this.submit_commit(window, cx))),
                    ),
            )
            .into_any_element()
    }
}

/// Use the form's natural height (it can grow or wrap), leaving room only for whole file rows.
struct GitChanges {
    files: AnyElement,
    form: AnyElement,
    file_height: Pixels,
}

impl Element for GitChanges {
    type RequestLayoutState = LayoutId;
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(&mut self, _: Option<&GlobalElementId>, _: Option<&InspectorElementId>, window: &mut Window, cx: &mut App) -> (LayoutId, LayoutId) {
        let form = self.form.request_layout(window, cx);
        // Reserve the preferred list height for the split's initial sizing. The real list is laid out after the split assigns a height.
        let slot = div().h(self.file_height).into_any_element().request_layout(window, cx);
        let style = Style { display: Display::Flex, flex_direction: FlexDirection::Column, size: size(relative(1.).into(), Length::Auto), ..Style::default() };
        (window.request_layout(style, [slot, form], cx), form)
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        form: &mut LayoutId,
        window: &mut Window,
        cx: &mut App,
    ) {
        let form_bounds = window.layout_bounds(*form);
        let available = (bounds.size.height - form_bounds.size.height).clamp(px(0.), self.file_height);
        let height = FILE_ROW_HEIGHT * (available / FILE_ROW_HEIGHT).floor();
        let files = std::mem::replace(&mut self.files, gpui_kit::Empty.into_any_element());
        self.files = div().w(bounds.size.width).h(height).child(files).into_any_element();
        self.files.prepaint_as_root(bounds.origin, size(AvailableSpace::Definite(bounds.size.width), AvailableSpace::Definite(height)), window, cx);
        // Leave the remainder below the form, never between the last visible row and the form.
        window.with_element_offset(point(px(0.), bounds.top() + height - form_bounds.top()), |window| self.form.prepaint(window, cx));
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut LayoutId,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        self.files.paint(window, cx);
        self.form.paint(window, cx);
    }
}

fn detail_close(cx: &Context<HjDesk>) -> Button {
    Button::new("detail-close")
        .accessibility_id("detail-close")
        .accessibility_label("Close detail")
        .tooltip("Close detail")
        .small()
        .ghost()
        .size_6()
        .px_0()
        .icon(Icon::new(IconName::Close).size(px(14.)))
        .on_click(cx.listener(|desk, _, window, cx| desk.clear_selection(window, cx)))
}

fn detail_surface(focus: &FocusHandle) -> gpui_kit::base::ObservedElement<Stateful<Div>> {
    v_flex()
        .id("detail-pane")
        .accessibility_id("detail-pane")
        .test_support()
        .role(Role::Group)
        .aria_label("Detail pane")
        .size_full()
        .min_w_0()
        .min_h_0()
        .track_focus(focus)
}

fn reading_text(id: impl Into<ElementId>, text: impl Into<SharedString>) -> impl Styled + StatefulInteractiveElement + IntoElement {
    let id = id.into();
    let text = text.into();
    div().id(id.clone()).test_support().role(Role::Label).aria_label(text.clone()).child(gpui_kit::base::SelectableText::new((id, "selectable"), text))
}

fn inspect_comment_files(paths: Vec<PathBuf>, mut existing: BTreeSet<PathBuf>) -> (Vec<QueuedCommentFile>, Option<String>) {
    let mut files = Vec::new();
    let mut error = None;
    for path in paths {
        if existing.contains(&path) {
            continue;
        }
        if existing.len() >= COMMENT_ATTACHMENT_COUNT {
            error = Some(format!("Up to {COMMENT_ATTACHMENT_COUNT} attachments per comment"));
            break;
        }
        match comment_attachment(&path) {
            Ok(file) => {
                existing.insert(path.clone());
                files.push(QueuedCommentFile { path, file });
            }
            Err(err) => {
                error.get_or_insert_with(|| err.to_string());
            }
        }
    }
    (files, error)
}

fn comment_file_size(bytes: u64) -> String {
    if bytes >= 1024 * 1024 {
        format!("{:.1} MB", bytes as f64 / 1048576.)
    } else if bytes >= 1024 {
        format!("{} KB", bytes.div_ceil(1024))
    } else {
        format!("{bytes} B")
    }
}

fn comment_row(id: String, highlighted: bool, cx: &App) -> gpui_kit::base::ObservedElement<Stateful<Div>> {
    let theme = cx.theme();
    v_flex()
        .id(id.clone())
        .test_support()
        .accessibility_id(id)
        .role(Role::ListItem)
        .w_full()
        .min_w_0()
        .gap_1()
        .px_2()
        .py_2()
        .rounded(theme.radius)
        .border_l_2()
        .border_color(if highlighted { theme.primary } else { theme.transparent })
        .when(highlighted, |row| row.bg(theme.primary.opacity(0.08)))
}

fn comment_highlight(cx: &App) -> impl IntoElement {
    div()
        .id("detail-comment-highlight")
        .test_support()
        .accessibility_id("detail-comment-highlight")
        .role(Role::Label)
        .aria_label("Highlighted")
        .child("Highlighted")
        .text_color(cx.theme().foreground)
        .font_semibold()
        .flex_shrink_0()
}

fn section_label(text: &'static str, cx: &App) -> impl IntoElement {
    div()
        .id(text)
        .test_support()
        .role(Role::Label)
        .aria_label(text)
        .text_size(ROW_META_FONT)
        .font_semibold()
        .text_color(cx.theme().muted_foreground)
        .child(text)
}

fn hint(text: impl Into<SharedString>, cx: &App) -> AnyElement {
    div().p_3().text_size(UI_FONT).text_color(cx.theme().muted_foreground).child(text.into()).into_any_element()
}

#[cfg(test)]
mod tests;
