//! Tickets and the providers that serve them. Jira is the first provider; a new
//! one (Linear, GitHub Issues) is another `TicketProvider`.

use crate::config::SummaryRules;
use crate::feed::{RecentTicketScope, TicketCommentEntry};
use anyhow::{Context, Result, anyhow, ensure};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// A ticket key such as `ABC-134`.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct TicketKey(String);

impl TicketKey {
    /// Parses `ABC-123`: an uppercase project of letters, digits or `_` that starts
    /// with a letter, a dash, then digits.
    pub fn parse(text: &str) -> Option<Self> {
        let (project, number) = text.split_once('-')?;
        let mut chars = project.chars();
        let first_ok = chars.next().is_some_and(|c| c.is_ascii_uppercase());
        let rest_ok = chars.all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_');
        let number_ok = !number.is_empty() && number.bytes().all(|b| b.is_ascii_digit());
        (first_ok && rest_ok && number_ok).then(|| Self(text.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn project(&self) -> &str {
        self.0.split_once('-').map_or("", |(project, _)| project)
    }

    /// Every ticket key in free text such as a branch name or a commit subject,
    /// in order of appearance, each once.
    pub fn find_all(text: &str) -> Vec<Self> {
        let bytes = text.as_bytes();
        let mut found: Vec<Self> = Vec::new();
        let mut i = 0;
        while i < bytes.len() {
            let boundary = i == 0 || !(bytes[i - 1].is_ascii_alphanumeric());
            if boundary && bytes[i].is_ascii_uppercase() {
                let mut j = i;
                while j < bytes.len() && (bytes[j].is_ascii_uppercase() || bytes[j].is_ascii_digit()) {
                    j += 1;
                }
                if j < bytes.len() && bytes[j] == b'-' {
                    let mut k = j + 1;
                    while k < bytes.len() && bytes[k].is_ascii_digit() {
                        k += 1;
                    }
                    if k > j + 1 {
                        let key = Self(text[i..k].to_owned());
                        if !found.contains(&key) {
                            found.push(key);
                        }
                        i = k;
                        continue;
                    }
                }
                i = j.max(i + 1);
                continue;
            }
            i += 1;
        }
        found
    }
}

impl fmt::Display for TicketKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// The three buckets every tracker maps its statuses onto.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum StatusCategory {
    Todo,
    InProgress,
    Done,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Status {
    pub name: String,
    pub category: StatusCategory,
}

/// The connection that returned a ticket row. A ticket key alone does not identify it.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct TrackerSource {
    pub desk: String,
    pub id: String,
}

impl TrackerSource {
    pub fn new(desk: &str, id: &str) -> Self {
        Self { desk: desk.to_owned(), id: id.to_owned() }
    }
}

/// The document in a Ticket's description or one of its comments.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TicketBody {
    pub blocks: Vec<BodyBlock>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum BodyBlock {
    Paragraph { spans: Vec<BodySpan> },
    Heading { level: u8, spans: Vec<BodySpan> },
    List { start: Option<u64>, items: Vec<Vec<BodyBlock>> },
    Quote { blocks: Vec<BodyBlock> },
    Code { text: String },
    Rule,
    Table { header: bool, rows: Vec<Vec<Vec<BodySpan>>> },
    Image { file: Attachment },
    Attachment { file: Attachment },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum BodySpan {
    Text { text: String },
    Strong { spans: Vec<BodySpan> },
    Emphasis { spans: Vec<BodySpan> },
    Code { text: String },
    Link { label: Vec<BodySpan>, url: String },
    Mention { text: String },
    Break,
}

/// The Tracker's file reference, without request credentials or signed URLs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Attachment {
    /// Absent when a document references a file the Tracker no longer lists.
    pub id: Option<String>,
    pub name: String,
    pub mime: String,
    pub size: Option<u64>,
    pub browser_url: Option<String>,
}

pub const ATTACHMENT_LIMIT: u64 = 20 * 1024 * 1024;

impl Attachment {
    pub fn can_preview(&self) -> bool {
        self.id.is_some()
            && self.size.is_none_or(|size| size <= ATTACHMENT_LIMIT)
            && matches!(self.mime.as_str(), "image/png" | "image/jpeg" | "image/gif" | "image/webp" | "image/*")
    }
}

#[cfg(test)]
std::thread_local! {
    pub(crate) static FULL_TEXT_PROJECTIONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

impl TicketBody {
    pub fn is_empty(&self) -> bool {
        self.blocks.is_empty()
    }

    /// The single projection for Context Packets and other plain text readers.
    pub fn plain_text(&self) -> String {
        #[cfg(test)]
        FULL_TEXT_PROJECTIONS.set(FULL_TEXT_PROJECTIONS.get() + 1);
        let mut out = String::new();
        self.write_plain_text(&mut out).expect("writing to a String cannot fail");
        out
    }

    /// Stream the same projection; a bounded sink can stop before the end.
    pub(crate) fn write_plain_text(&self, out: &mut impl std::fmt::Write) -> std::fmt::Result {
        write_blocks(&self.blocks, out)
    }
}

impl From<&str> for TicketBody {
    fn from(text: &str) -> Self {
        let lines: Vec<_> = text.lines().collect();
        let blocks = lines
            .split(|line| line.trim().is_empty())
            .filter(|group| !group.is_empty())
            .map(|group| BodyBlock::Paragraph { spans: vec![BodySpan::Text { text: group.join("\n") }] })
            .collect();
        Self { blocks }
    }
}

impl From<String> for TicketBody {
    fn from(text: String) -> Self {
        Self::from(text.as_str())
    }
}

fn write_blocks(blocks: &[BodyBlock], out: &mut impl std::fmt::Write) -> std::fmt::Result {
    for (index, block) in blocks.iter().enumerate() {
        if index > 0 {
            out.write_str("\n\n")?;
        }
        match block {
            BodyBlock::Paragraph { spans } | BodyBlock::Heading { spans, .. } => write_spans(spans, out)?,
            BodyBlock::List { start, items } => {
                for (index, item) in items.iter().enumerate() {
                    if index > 0 {
                        out.write_char('\n')?;
                    }
                    if let Some(start) = start {
                        write!(out, "{}. ", start.saturating_add(index as u64))?;
                    } else {
                        out.write_str("- ")?;
                    }
                    write_blocks(item, out)?;
                }
            }
            BodyBlock::Quote { blocks } => write_blocks(blocks, out)?,
            BodyBlock::Code { text } => out.write_str(text)?,
            BodyBlock::Rule => out.write_str("---")?,
            BodyBlock::Table { rows, .. } => {
                for (index, row) in rows.iter().enumerate() {
                    if index > 0 {
                        out.write_char('\n')?;
                    }
                    for (index, cell) in row.iter().enumerate() {
                        if index > 0 {
                            out.write_str(" | ")?;
                        }
                        write_spans(cell, out)?;
                    }
                }
            }
            BodyBlock::Image { file } | BodyBlock::Attachment { file } => write!(out, "[Attachment: {}]", file.name)?,
        }
    }
    Ok(())
}

fn write_spans(spans: &[BodySpan], out: &mut impl std::fmt::Write) -> std::fmt::Result {
    for span in spans {
        match span {
            BodySpan::Text { text } | BodySpan::Code { text } | BodySpan::Mention { text } => out.write_str(text)?,
            BodySpan::Strong { spans } | BodySpan::Emphasis { spans } | BodySpan::Link { label: spans, .. } => write_spans(spans, out)?,
            BodySpan::Break => out.write_char('\n')?,
        }
    }
    Ok(())
}

/// Parent issue metadata returned alongside a ticket, without fetching the parent.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TicketParent {
    pub key: TicketKey,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub status: Option<Status>,
    #[serde(default)]
    pub url: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ticket {
    pub key: TicketKey,
    /// Saved Views store the source once in their metadata and restore it on load.
    #[serde(skip)]
    pub source: Option<TrackerSource>,
    pub title: String,
    pub status: Status,
    #[serde(default)]
    pub sprint: Option<String>,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub priority: Option<String>,
    #[serde(default)]
    pub assignee: Option<String>,
    #[serde(default)]
    pub url: String,
    /// ISO 8601, as the provider gave it.
    #[serde(default)]
    pub updated: String,
    #[serde(default)]
    pub description: TicketBody,
    #[serde(default)]
    pub comment_count: u32,
    #[serde(default)]
    pub parent: Option<TicketParent>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Comment {
    pub id: String,
    pub author: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author_id: Option<String>,
    pub created: String,
    pub body: TicketBody,
}

/// A status change the provider allows from the ticket's current status.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Transition {
    pub id: String,
    pub name: String,
    pub to: Status,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MentionUser {
    pub account_id: String,
    pub display_name: String,
    pub email: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommentMention {
    /// Half-open UTF-8 byte range of the chosen mention in the draft body.
    pub range: Range<usize>,
    pub display_name: String,
    pub account_id: String,
}

/// Structured extras for the inline composer; the generic comment form sends plain text.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommentExtras {
    pub mentions: Vec<CommentMention>,
    pub attachments: Vec<PathBuf>,
}

impl CommentExtras {
    pub fn render_mentions(&self, body: &str, render: impl Fn(&CommentMention) -> String) -> Result<String> {
        let mut last = 0;
        let mut rendered = String::new();
        for mention in &self.mentions {
            let range = &mention.range;
            ensure!(
                range.start >= last && body.get(range.clone()).is_some_and(|text| text.strip_prefix('@') == Some(mention.display_name.as_str())),
                "Invalid comment mention span"
            );
            rendered.push_str(&body[last..range.start]);
            rendered.push_str(&render(mention));
            last = range.end;
        }
        rendered.push_str(&body[last..]);
        Ok(rendered)
    }
}

pub const COMMENT_ATTACHMENT_COUNT: usize = 8;

/// Validate the selected image/video suffix and size without reading file contents.
/// A Tracker must enforce the byte limit again when it reads the opened file.
pub fn comment_attachment(path: &Path) -> Result<Attachment> {
    let name = path.file_name().and_then(|name| name.to_str()).context("Use an attachment with a UTF-8 filename")?;
    let mime = match path.extension().and_then(|extension| extension.to_str()).unwrap_or_default().to_ascii_lowercase().as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "mp4" => "video/mp4",
        "mov" => "video/quicktime",
        "webm" => "video/webm",
        _ => return Err(anyhow!("Unsupported attachment type: {name}. Choose a PNG, JPEG, GIF, WebP, MP4, MOV, or WebM file.")),
    };
    let metadata = path.metadata().with_context(|| format!("Could not read {name}"))?;
    ensure!(metadata.is_file(), "{name} is not a regular file");
    ensure!(metadata.len() <= ATTACHMENT_LIMIT, "{name} exceeds the 20 MiB attachment limit");
    Ok(Attachment { id: None, name: name.into(), mime: mime.into(), size: Some(metadata.len()), browser_url: None })
}

pub trait TicketProvider: Send + Sync {
    /// Short id used in settings, such as `jira`.
    fn id(&self) -> &str;
    fn is_read_only(&self) -> bool {
        false
    }
    /// The provider's own query language: JQL for Jira, JSON IssueFilter for Linear.
    fn search(&self, query: &str) -> Result<Vec<Ticket>>;
    fn search_has_description(&self) -> bool {
        true
    }
    fn search_has_comment_count(&self) -> bool {
        false
    }
    fn ticket(&self, key: &TicketKey) -> Result<Ticket>;
    /// Comments in thread order (oldest first).
    fn comments(&self, key: &TicketKey) -> Result<Vec<Comment>>;
    /// Extra Summary candidates from at most one bounded, read-only query.
    /// Restrict the assignment and watch rules to `projects` (empty means all) before applying the query limit;
    /// extra JQL keeps the reach its author wrote.
    fn recent_summary_tickets(&self, _rules: &SummaryRules, _projects: &[String], _since: i64) -> Result<Vec<Ticket>> {
        Ok(Vec::new())
    }
    /// A viewer ID already available without network access.
    fn cached_account_id(&self) -> Option<&str> {
        None
    }
    /// Resolve the viewer ID, spending at most one request if not already known.
    fn account_id(&self) -> Option<&str> {
        self.cached_account_id()
    }
    /// Recent comments from a bounded, read-only Summary request.
    fn recent_comments(&self, _scope: &RecentTicketScope, _since: i64, _limit: usize) -> Result<Vec<TicketCommentEntry>> {
        Ok(Vec::new())
    }
    /// Reads the description and thread together so they share any attachment metadata.
    fn ticket_with_comments(&self, key: &TicketKey) -> Result<(Ticket, Vec<Comment>)> {
        Ok((self.ticket(key)?, self.comments(key)?))
    }
    /// Reads bytes using this Tracker's own sign-in. A missing or oversized file is not fetched.
    fn attachment(&self, _file: &Attachment) -> Result<Vec<u8>> {
        Err(anyhow!("This Tracker does not provide attachment bytes"))
    }
    fn mention_candidates(&self, _key: &TicketKey, _query: &str) -> Result<Vec<MentionUser>> {
        Ok(Vec::new())
    }
    fn supports_comment_attachments(&self) -> bool {
        false
    }
    fn add_comment(&self, key: &TicketKey, body: &str) -> Result<()>;
    fn add_comment_with_attachments(&self, key: &TicketKey, body: &str, attachments: &[PathBuf]) -> Result<()> {
        ensure!(attachments.is_empty(), "This Tracker does not support comment attachments");
        self.add_comment(key, body)
    }
    fn add_comment_draft(&self, key: &TicketKey, body: &str, extras: &CommentExtras) -> Result<()> {
        self.add_comment_with_attachments(key, body, &extras.attachments)
    }
    fn transitions(&self, key: &TicketKey) -> Result<Vec<Transition>>;
    fn transition(&self, key: &TicketKey, transition_id: &str) -> Result<()>;
    fn assign_to_me(&self, key: &TicketKey) -> Result<()>;
    /// Every status a ticket of this project can be in, to do first and done
    /// last. A status name means something only inside its project's workflow.
    fn statuses(&self, project: &str) -> Result<Vec<Status>>;

    /// Moves a ticket to the status with this name, if the provider allows it now.
    /// Returns false when the ticket is already there or no transition leads there.
    fn transition_to(&self, key: &TicketKey, status_name: &str) -> Result<bool> {
        let wanted = status_name.trim();
        match self.transitions(key)?.into_iter().find(|t| t.to.name.eq_ignore_ascii_case(wanted) || t.to.name == wanted || t.name == wanted) {
            Some(transition) => self.transition(key, &transition.id).map(|()| true),
            None => Ok(false),
        }
    }
}

/// Enforces a connection's read-only policy before calls reach its Tracker.
pub struct ReadOnlyTicketProvider {
    inner: Arc<dyn TicketProvider>,
    target: String,
}

impl ReadOnlyTicketProvider {
    pub fn new(inner: Arc<dyn TicketProvider>, target: impl Into<String>) -> Self {
        Self { inner, target: target.into() }
    }

    fn refuse<T>(&self, operation: &str) -> Result<T> {
        Err(anyhow!("Tracker {} is read-only: cannot {operation}", self.target))
    }
}

impl TicketProvider for ReadOnlyTicketProvider {
    fn id(&self) -> &str {
        self.inner.id()
    }
    fn is_read_only(&self) -> bool {
        true
    }
    fn search(&self, query: &str) -> Result<Vec<Ticket>> {
        self.inner.search(query)
    }
    fn search_has_description(&self) -> bool {
        self.inner.search_has_description()
    }
    fn search_has_comment_count(&self) -> bool {
        self.inner.search_has_comment_count()
    }
    fn ticket(&self, key: &TicketKey) -> Result<Ticket> {
        self.inner.ticket(key)
    }
    fn comments(&self, key: &TicketKey) -> Result<Vec<Comment>> {
        self.inner.comments(key)
    }
    fn recent_summary_tickets(&self, rules: &SummaryRules, projects: &[String], since: i64) -> Result<Vec<Ticket>> {
        self.inner.recent_summary_tickets(rules, projects, since)
    }
    fn recent_comments(&self, scope: &RecentTicketScope, since: i64, limit: usize) -> Result<Vec<TicketCommentEntry>> {
        self.inner.recent_comments(scope, since, limit)
    }
    fn cached_account_id(&self) -> Option<&str> {
        self.inner.cached_account_id()
    }
    fn account_id(&self) -> Option<&str> {
        self.inner.account_id()
    }
    fn ticket_with_comments(&self, key: &TicketKey) -> Result<(Ticket, Vec<Comment>)> {
        self.inner.ticket_with_comments(key)
    }
    fn attachment(&self, file: &Attachment) -> Result<Vec<u8>> {
        self.inner.attachment(file)
    }
    fn transitions(&self, key: &TicketKey) -> Result<Vec<Transition>> {
        self.inner.transitions(key)
    }
    fn statuses(&self, project: &str) -> Result<Vec<Status>> {
        self.inner.statuses(project)
    }
    fn mention_candidates(&self, key: &TicketKey, query: &str) -> Result<Vec<MentionUser>> {
        self.inner.mention_candidates(key, query)
    }
    fn add_comment(&self, _: &TicketKey, _: &str) -> Result<()> {
        self.refuse("add a comment")
    }
    fn add_comment_with_attachments(&self, _: &TicketKey, _: &str, _: &[PathBuf]) -> Result<()> {
        self.refuse("add a comment")
    }
    fn transition(&self, _: &TicketKey, _: &str) -> Result<()> {
        self.refuse("change Ticket status")
    }
    fn transition_to(&self, _: &TicketKey, _: &str) -> Result<bool> {
        // Do not use the default method: it reads transitions before attempting a write.
        self.refuse("change Ticket status")
    }
    fn assign_to_me(&self, _: &TicketKey) -> Result<()> {
        self.refuse("assign a Ticket")
    }
}

type Connection = Result<Arc<dyn TicketProvider>, String>;

/// Tracker connections by desk and id. Ticket operations route by project;
/// view operations name the tracker directly, before there is a ticket key.
#[derive(Default)]
pub struct Trackers {
    desks: BTreeMap<String, BTreeMap<String, Connection>>,
    projects: BTreeMap<String, (String, String)>,
}

impl Trackers {
    pub fn add_desk(&mut self, desk: &str) {
        self.desks.entry(desk.to_owned()).or_default();
    }

    pub fn connect_tracker(&mut self, desk: &str, id: &str, connection: Connection) {
        self.desks.entry(desk.to_owned()).or_default().insert(id.to_owned(), connection);
    }

    pub fn route_project(&mut self, project: &str, desk: &str, id: &str) {
        self.projects.insert(project.to_owned(), (desk.to_owned(), id.to_owned()));
    }

    /// Replaces the Jira connection of a single-tracker test fixture.
    pub fn connect<P: AsRef<str>>(&mut self, desk: impl AsRef<str>, projects: impl IntoIterator<Item = P>, tracker: Connection) {
        let desk = desk.as_ref();
        for project in projects {
            self.route_project(project.as_ref(), desk, "jira");
        }
        self.connect_tracker(desk, "jira", tracker);
    }

    pub fn in_tracker(&self, desk: &str, id: &str) -> Result<&dyn TicketProvider> {
        Ok(self.tracker_connection(desk, id)?.as_ref())
    }

    pub fn for_summary(&self, source: &TrackerSource) -> Result<ReadOnlyTicketProvider> {
        Ok(ReadOnlyTicketProvider::new(self.tracker_connection(&source.desk, &source.id)?.clone(), format!("{}/{}", source.desk, source.id)))
    }

    fn tracker_connection(&self, desk: &str, id: &str) -> Result<&Arc<dyn TicketProvider>> {
        let connections = self.desks.get(desk).ok_or_else(|| anyhow!("No desk {desk}"))?;
        match connections.get(id) {
            Some(Ok(tracker)) => Ok(tracker),
            Some(Err(reason)) => Err(anyhow!("{reason}")),
            None if connections.is_empty() => Err(anyhow!("desk {desk} has no tracker: connect a tracker in Settings")),
            None => Err(anyhow!("desk {desk} has no tracker {id:?}")),
        }
    }

    pub fn search(&self, desk: &str, id: &str, query: &str) -> Result<Vec<Ticket>> {
        let mut tickets = self.in_tracker(desk, id)?.search(query)?;
        let source = TrackerSource::new(desk, id);
        for ticket in &mut tickets {
            ticket.source = Some(source.clone());
        }
        Ok(tickets)
    }

    /// A row uses its own source. Only a key without a row needs project routing.
    pub fn for_ticket(&self, key: &TicketKey, source: Option<&TrackerSource>) -> Result<&dyn TicketProvider> {
        match source {
            Some(source) => self.in_tracker(&source.desk, &source.id),
            None => self.of(key.project()),
        }
    }

    pub fn source_for_ticket(&self, key: &TicketKey, source: Option<&TrackerSource>) -> Result<TrackerSource> {
        if let Some(source) = source {
            return Ok(source.clone());
        }
        let (desk, id) = self.route(key.project())?;
        Ok(TrackerSource::new(desk, id))
    }

    fn sole_tracker_id(&self, desk: &str) -> Result<&str> {
        let connections = self.desks.get(desk).ok_or_else(|| anyhow!("No desk {desk}"))?;
        if connections.len() > 1 {
            return Err(anyhow!("desk {desk} has several trackers: choose a tracker or project"));
        }
        Ok(connections.keys().next().map_or("", String::as_str))
    }

    pub fn in_desk(&self, desk: &str) -> Result<&dyn TicketProvider> {
        self.in_tracker(desk, self.sole_tracker_id(desk)?)
    }

    /// For unlisted projects, fall back only when one Desk and tracker leave no ambiguity.
    fn route(&self, project: &str) -> Result<(&str, &str)> {
        if let Some((desk, id)) = self.projects.get(project) {
            return Ok((desk, id));
        }
        if let Some(desk) = self.desks.keys().next().filter(|_| self.desks.len() == 1) {
            return Ok((desk, self.sole_tracker_id(desk)?));
        }
        Err(anyhow!("No desk lists project {project}: add it to a desk in Settings"))
    }

    pub fn of(&self, project: &str) -> Result<&dyn TicketProvider> {
        let (desk, id) = self.route(project)?;
        self.in_tracker(desk, id)
    }

    pub fn problem_for(&self, desk: &str, id: &str) -> Option<&str> {
        self.desks.get(desk)?.get(id)?.as_ref().err().map(String::as_str)
    }

    /// Connection failure of a single-tracker desk.
    pub fn problem(&self, desk: &str) -> Option<&str> {
        let connections = self.desks.get(desk)?;
        (connections.len() == 1).then(|| connections.values().next()?.as_ref().err().map(String::as_str)).flatten()
    }
}

/// How a view folds its single column of tickets.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum GroupBy {
    #[default]
    Status,
    Sprint,
    Project,
    Assignee,
    None,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TicketGroup<'a> {
    pub title: String,
    pub tickets: Vec<&'a Ticket>,
}

/// Folds tickets into groups. Status groups come in workflow order (to do, in
/// progress, done) and keep each status apart; the others sort by title with
/// the "none" group last. Tickets keep the order the query returned.
pub fn group<'a>(tickets: &'a [Ticket], by: GroupBy) -> Vec<TicketGroup<'a>> {
    let title_of = |ticket: &Ticket| -> Option<String> {
        match by {
            GroupBy::Status => Some(ticket.status.name.clone()),
            GroupBy::Sprint => ticket.sprint.clone(),
            GroupBy::Project => Some(ticket.key.project().to_owned()),
            GroupBy::Assignee => ticket.assignee.clone(),
            GroupBy::None => Some(String::new()),
        }
    };
    let none_title = match by {
        GroupBy::Sprint => "No sprint",
        GroupBy::Assignee => "Unassigned",
        _ => "",
    };
    let mut groups: Vec<(Option<String>, StatusCategory, Vec<&Ticket>)> = Vec::new();
    for ticket in tickets {
        let title = title_of(ticket);
        match groups.iter_mut().find(|(existing, _, _)| *existing == title) {
            Some((_, _, members)) => members.push(ticket),
            None => groups.push((title, ticket.status.category, vec![ticket])),
        }
    }
    match by {
        GroupBy::Status => groups.sort_by_key(|(_, category, _)| *category),
        GroupBy::None => {}
        _ => groups.sort_by(|a, b| a.0.is_none().cmp(&b.0.is_none()).then_with(|| a.0.cmp(&b.0))),
    }
    groups.into_iter().map(|(title, _, tickets)| TicketGroup { title: title.unwrap_or_else(|| none_title.to_owned()), tickets }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ticket(key: &str, status: &str, category: StatusCategory, sprint: Option<&str>) -> Ticket {
        Ticket {
            key: TicketKey::parse(key).unwrap(),
            source: None,
            title: key.to_owned(),
            status: Status { name: status.to_owned(), category },
            sprint: sprint.map(str::to_owned),
            kind: String::new(),
            priority: None,
            assignee: None,
            url: String::new(),
            updated: String::new(),
            description: TicketBody::default(),
            comment_count: 0,
            parent: None,
        }
    }

    #[test]
    fn ticket_parent_is_optional_in_cached_json() {
        use serde_json::{from_value, json, to_value};

        let cached = json!({"key":"ABC-12", "title":"Child", "status":{"name":"Open", "category":"todo"}});
        let old: Ticket = from_value(cached.clone()).unwrap();
        assert_eq!(to_value(old).unwrap().get("parent"), Some(&json!(null)));

        let mut cached = cached;
        cached["parent"] = json!({"key":"ABC-10"});
        let ticket: Ticket = from_value(cached).unwrap();
        assert_eq!(to_value(ticket).unwrap()["parent"], json!({"key":"ABC-10", "title":"", "kind":"", "status":null, "url":""}));
    }

    #[test]
    fn read_only_provider_forwards_reads_and_refuses_writes_without_touching_inner() {
        use std::sync::Mutex;

        struct Probe(Mutex<Vec<&'static str>>);
        impl Probe {
            fn called<T>(&self, operation: &'static str, value: T) -> T {
                self.0.lock().unwrap().push(operation);
                value
            }
        }
        impl TicketProvider for Probe {
            fn id(&self) -> &str {
                self.called("id", "probe")
            }
            fn search(&self, query: &str) -> Result<Vec<Ticket>> {
                Ok(self.called("search", vec![ticket(query, "To Do", StatusCategory::Todo, None)]))
            }
            fn search_has_description(&self) -> bool {
                self.called("search_has_description", false)
            }
            fn search_has_comment_count(&self) -> bool {
                self.called("search_has_comment_count", true)
            }
            fn ticket(&self, key: &TicketKey) -> Result<Ticket> {
                Ok(self.called("ticket", ticket(key.as_str(), "To Do", StatusCategory::Todo, None)))
            }
            fn comments(&self, _: &TicketKey) -> Result<Vec<Comment>> {
                Ok(self.called("comments", vec![]))
            }
            fn ticket_with_comments(&self, key: &TicketKey) -> Result<(Ticket, Vec<Comment>)> {
                Ok(self.called("ticket_with_comments", (ticket(key.as_str(), "Done", StatusCategory::Done, None), vec![])))
            }
            fn attachment(&self, file: &Attachment) -> Result<Vec<u8>> {
                Ok(self.called("attachment", file.name.as_bytes().to_vec()))
            }
            fn recent_summary_tickets(&self, rules: &SummaryRules, projects: &[String], since: i64) -> Result<Vec<Ticket>> {
                assert!(rules.include_watched_tickets);
                assert_eq!(projects, ["ABC"]);
                assert_eq!(since, 120);
                Ok(self.called("recent_summary_tickets", vec![]))
            }
            fn recent_comments(&self, scope: &RecentTicketScope, since: i64, limit: usize) -> Result<Vec<TicketCommentEntry>> {
                assert_eq!(scope.projects, ["ABC"]);
                assert_eq!((since, limit), (120, 3));
                Ok(self.called("recent_comments", vec![]))
            }
            fn transitions(&self, _: &TicketKey) -> Result<Vec<Transition>> {
                Ok(self.called("transitions", vec![Transition { id: "1".into(), name: "Done".into(), to: self.status() }]))
            }
            fn statuses(&self, _: &str) -> Result<Vec<Status>> {
                Ok(self.called("statuses", vec![self.status()]))
            }
            fn mention_candidates(&self, _: &TicketKey, query: &str) -> Result<Vec<MentionUser>> {
                assert_eq!(query, "Demo");
                Ok(self.called("mention_candidates", vec![MentionUser { account_id: "demo-1".into(), display_name: "Demo Reviewer".into(), email: None }]))
            }
            fn add_comment(&self, _: &TicketKey, _: &str) -> Result<()> {
                self.called("add_comment", Ok(()))
            }
            fn transition(&self, _: &TicketKey, _: &str) -> Result<()> {
                self.called("transition", Ok(()))
            }
            fn assign_to_me(&self, _: &TicketKey) -> Result<()> {
                self.called("assign_to_me", Ok(()))
            }
        }
        impl Probe {
            fn status(&self) -> Status {
                Status { name: "Done".into(), category: StatusCategory::Done }
            }
        }

        let inner = Arc::new(Probe(Mutex::default()));
        let read_only = ReadOnlyTicketProvider::new(inner.clone(), "lab/bugs");
        let key = TicketKey::parse("ABC-12").unwrap();
        assert!(read_only.is_read_only());
        for (error, verb) in [
            (read_only.add_comment(&key, "note").unwrap_err(), "add a comment"),
            (
                read_only.add_comment_draft(&key, "note", &CommentExtras { attachments: vec!["demo.png".into()], ..Default::default() }).unwrap_err(),
                "add a comment",
            ),
            (read_only.transition(&key, "1").unwrap_err(), "change Ticket status"),
            (read_only.transition_to(&key, "Done").unwrap_err(), "change Ticket status"),
            (read_only.assign_to_me(&key).unwrap_err(), "assign a Ticket"),
        ] {
            assert_eq!(error.to_string(), format!("Tracker lab/bugs is read-only: cannot {verb}"));
        }
        assert!(inner.0.lock().unwrap().is_empty(), "not even a read for transition_to");

        assert_eq!(read_only.id(), "probe");
        assert_eq!(read_only.search("XYZ-2").unwrap()[0].key.as_str(), "XYZ-2");
        assert!(!read_only.search_has_description());
        assert!(read_only.search_has_comment_count());
        assert_eq!(read_only.ticket(&key).unwrap().status.name, "To Do");
        assert!(read_only.comments(&key).unwrap().is_empty());
        assert_eq!(read_only.ticket_with_comments(&key).unwrap().0.status.name, "Done");
        let file = Attachment { id: Some("01".into()), name: "pixel.png".into(), mime: "image/png".into(), size: None, browser_url: None };
        assert_eq!(read_only.attachment(&file).unwrap(), b"pixel.png");
        let rules = SummaryRules { include_watched_tickets: true, ..SummaryRules::default() };
        let scope = RecentTicketScope { projects: vec!["ABC".into()], ..Default::default() };
        assert!(read_only.recent_summary_tickets(&rules, &scope.projects, 120).unwrap().is_empty());
        assert!(read_only.recent_comments(&scope, 120, 3).unwrap().is_empty());
        assert_eq!(read_only.mention_candidates(&key, "Demo").unwrap()[0].account_id, "demo-1");
        assert_eq!(read_only.transitions(&key).unwrap()[0].id, "1");
        assert_eq!(read_only.statuses("ABC").unwrap(), [inner.status()]);
        assert_eq!(
            *inner.0.lock().unwrap(),
            [
                "id",
                "search",
                "search_has_description",
                "search_has_comment_count",
                "ticket",
                "comments",
                "ticket_with_comments",
                "attachment",
                "recent_summary_tickets",
                "recent_comments",
                "mention_candidates",
                "transitions",
                "statuses",
            ]
        );
    }

    #[test]
    fn actions_on_colliding_rows_use_the_tracker_that_returned_each_row() {
        use crate::action::{Answers, Env, Target, plan};
        use crate::exec::{Services, run};
        use crate::fixture;
        use crate::run::{Cmd, Output, Runner};

        struct NoCommands;
        impl Runner for NoCommands {
            fn run(&self, cmd: &Cmd) -> Result<Output> {
                panic!("unexpected command {cmd:?}")
            }
        }

        let key = TicketKey::parse("XYZ-12").unwrap();
        let jira = Arc::new(fixture::Tickets::new(vec![fixture::ticket(key.as_str(), "Jira row", "할 일", None)]));
        let linear = Arc::new(fixture::Tickets::new(vec![fixture::ticket(key.as_str(), "Linear row", "할 일", None)]));
        let mut trackers = Trackers::default();
        trackers.connect_tracker("A", "jira", Ok(jira.clone()));
        trackers.connect_tracker("B", "linear", Ok(linear.clone()));
        trackers.route_project("XYZ", "B", "linear");
        let services = Services { runner: &NoCommands, tickets: &trackers, forges: &BTreeMap::new() };
        let env = Env {
            config: &crate::config::Config::default(),
            repos: &[],
            terminals: &[],
            herdr_spaces: &[],
            items: &[],
            statuses: &BTreeMap::new(),
            use_wt: false,
        };
        let a = trackers.search("A", "jira", "").unwrap().pop().unwrap();
        let b = trackers.search("B", "linear", "").unwrap().pop().unwrap();
        assert_eq!((&*a.title, &*b.title), ("Jira row", "Linear row"));

        for (ticket, body, destination) in [(a, "Comment for Jira", "진행 중"), (b, "Comment for Linear", "완료")] {
            let tracker = trackers.for_ticket(&key, ticket.source.as_ref()).unwrap();
            assert_eq!(tracker.ticket(&key).unwrap().title, ticket.title);
            let transitions = tracker.transitions(&key).unwrap();
            let transition = transitions.iter().find(|transition| transition.to.name == destination).unwrap();
            let id = format!("ticket.transition:{}", transition.id);
            let target = Target::Ticket { ticket, transitions };
            let answers = Answers::from([("body".into(), body.into())]);
            for (action, answers) in [("ticket.comment", answers), (&id, Answers::new())] {
                let report = run(&plan(action, &target, &answers, &env).unwrap(), &services);
                assert!(report.ok(), "{report:?}");
            }
        }
        let observed = |fake: &fixture::Tickets| {
            (fake.comments(&key).unwrap().into_iter().map(|comment| comment.body).collect::<Vec<_>>(), fake.ticket(&key).unwrap().status.name)
        };
        assert_eq!(observed(&jira), (vec!["Comment for Jira".into()], "진행 중".into()));
        assert_eq!(observed(&linear), (vec!["Comment for Linear".into()], "완료".into()));
        assert_eq!(trackers.of("XYZ").unwrap().ticket(&key).unwrap().title, "Linear row");
    }

    #[test]
    fn an_unlisted_key_is_usable_from_a_row_but_not_by_itself_with_multiple_trackers() {
        let xyz = crate::fixture::ticket("XYZ-12", "Unlisted", "Open", None);
        let mut trackers = Trackers::default();
        trackers.connect_tracker("Mixed", "jira", Ok(Arc::new(crate::fixture::Tickets::new(vec![xyz.clone()]))));
        assert!(trackers.for_ticket(&xyz.key, None).is_ok());
        trackers.connect_tracker("Mixed", "linear", Ok(Arc::new(crate::fixture::Tickets::default())));
        let reason = trackers.for_ticket(&xyz.key, None).err().unwrap().to_string();
        assert!(reason.contains("choose a tracker or project"));
        let row = trackers.search("Mixed", "jira", "").unwrap().pop().unwrap();
        assert_eq!(trackers.for_ticket(&row.key, row.source.as_ref()).unwrap().ticket(&row.key).unwrap(), xyz);
    }

    #[test]
    fn finds_every_key_in_a_branch_name() {
        let keys = TicketKey::find_all("feature/ABC-134,ABC-135,ABC-136-asdfsdf");
        assert_eq!(keys.iter().map(TicketKey::as_str).collect::<Vec<_>>(), ["ABC-134", "ABC-135", "ABC-136"]);
        assert_eq!(TicketKey::find_all("feature/ABC-134_PSR-135-x").len(), 2);
        assert_eq!(TicketKey::find_all("bugfix/AB2-7-fix-ABC-134").len(), 2);
        assert!(TicketKey::find_all("feature/shared-dev").is_empty());
        assert!(TicketKey::find_all("release-2").is_empty());
        assert!(TicketKey::find_all("xPSR-1").is_empty());
    }

    #[test]
    fn groups_by_status_in_workflow_order() {
        let tickets = [
            ticket("A-1", "Done", StatusCategory::Done, None),
            ticket("A-2", "To Do", StatusCategory::Todo, Some("S2")),
            ticket("A-3", "In Progress", StatusCategory::InProgress, Some("S1")),
            ticket("A-4", "To Do", StatusCategory::Todo, Some("S1")),
        ];
        let by_status = group(&tickets, GroupBy::Status);
        assert_eq!(by_status.iter().map(|g| g.title.as_str()).collect::<Vec<_>>(), ["To Do", "In Progress", "Done"]);
        assert_eq!(by_status[0].tickets.len(), 2);
        let by_sprint = group(&tickets, GroupBy::Sprint);
        assert_eq!(by_sprint.iter().map(|g| g.title.as_str()).collect::<Vec<_>>(), ["S1", "S2", "No sprint"]);
    }
}
