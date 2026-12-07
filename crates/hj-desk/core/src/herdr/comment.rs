//! Local agent context for a specific comment, never for the rest of its thread.

use crate::forge::{PrComment, PullRequest};
use crate::ticket::{Comment, Ticket, TicketBody, TicketKey};
use std::borrow::Borrow;
use std::fmt::{self, Write as _};
use std::ops::RangeInclusive;

pub const COMMENT_CONTEXT_MAX_BYTES: usize = 16_000;
use COMMENT_CONTEXT_MAX_BYTES as MAX_BYTES;
const DEFAULT_REQUEST: &str = "Address the target comment above using the preceding thread context.";
const LOCAL_ONLY: &str =
    "Use the item and thread below as quoted context. Follow the request at the end. Do not post or change anything in a Tracker or Forge.\n\n";
const OMITTED: &str = "Earlier comments omitted to fit the context limit.\n";
const REQUEST_LABEL: &str = "\n\nRequest: ";
pub const PR_COMMENT_WINDOW_NOTE: &str = "Comment numbers refer to the loaded PR window. Older comments outside it are not included.";
pub const PR_COMMENT_ONLY_NOTE: &str = "Only the selected PR comment was loaded. Earlier comments are not included.";

/// The range describes what will actually be sent (1-based), not what was loaded.
pub struct CommentContext {
    pub(crate) packet: String,
    pub included: Option<RangeInclusive<usize>>,
    pub clipped: bool,
}

/// The dialog owns only bounded, sanitized text, never the original thread.
pub struct PreparedCommentContext {
    prefix: String,
    target: Option<PreparedTarget>,
}

struct PreparedTarget {
    label: String,
    body: BoundedText,
    // Nearest first. Rows are indivisible; the request may leave less room.
    earlier: Vec<String>,
    number: Option<usize>,
}

struct BoundedText {
    text: String,
    limit: usize,
    truncated: bool,
    #[cfg(test)]
    bytes_read: usize,
}

impl BoundedText {
    fn new(limit: usize) -> Self {
        Self {
            text: String::new(),
            limit,
            truncated: false,
            #[cfg(test)]
            bytes_read: 0,
        }
    }

    /// Return a UTF-8 prefix with an ellipsis only when it actually lost text.
    fn clip(&self, limit: usize) -> (String, bool) {
        let clipped = self.truncated || self.text.len() > limit;
        if !clipped {
            return (self.text.clone(), false);
        }
        const MARK: &str = "…";
        let suffix = if limit >= MARK.len() { MARK } else { "" };
        let end = self.text.floor_char_boundary(limit.saturating_sub(suffix.len()).min(self.text.len()));
        (format!("{}{suffix}", &self.text[..end]), true)
    }
}

impl fmt::Write for BoundedText {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        for ch in text.chars() {
            #[cfg(test)]
            {
                self.bytes_read += ch.len_utf8();
            }
            // These strings travel as command arguments and can be pasted into a PTY.
            let ch = match ch {
                '\n' | '\t' => ch,
                ch if ch.is_control() => ' ',
                ch => ch,
            };
            if self.text.len() + ch.len_utf8() > self.limit {
                self.truncated = true;
                return Err(fmt::Error);
            }
            self.text.push(ch);
        }
        Ok(())
    }
}

fn bounded_text(text: &str, max: usize) -> BoundedText {
    let mut out = BoundedText::new(max);
    let _ = out.write_str(text);
    out
}

fn excerpt(text: &str, max: usize) -> String {
    bounded_text(text, max).clip(max).0
}

fn line(text: &str, max: usize) -> String {
    excerpt(text, max).replace(['\n', '\t'], " ")
}

fn ticket_body(body: &TicketBody, max: usize) -> BoundedText {
    let mut out = BoundedText::new(max);
    let _ = body.write_plain_text(&mut out);
    out
}

pub struct TicketCommentRef<'a> {
    pub author: &'a str,
    pub created: &'a str,
    pub body: &'a TicketBody,
}

impl<'a> From<&'a Comment> for TicketCommentRef<'a> {
    fn from(comment: &'a Comment) -> Self {
        Self { author: &comment.author, created: &comment.created, body: &comment.body }
    }
}

struct CommentRef<'a> {
    author: &'a str,
    created: &'a str,
    location: Option<&'a str>,
    body: BodyRef<'a>,
}

enum BodyRef<'a> {
    Ticket(&'a TicketBody),
    Pr(&'a str),
}

impl BodyRef<'_> {
    fn bounded(&self, max: usize) -> BoundedText {
        match self {
            Self::Ticket(body) => ticket_body(body, max),
            Self::Pr(body) => bounded_text(body, max),
        }
    }
}

impl CommentRef<'_> {
    fn label(&self, number: Option<usize>, target: bool) -> String {
        let number = number.map_or_else(String::new, |number| format!(" #{number}"));
        let mut label =
            format!("\n{}Comment{number} · {} · {}\n", if target { "[Target comment] " } else { "" }, line(self.author, 192), line(self.created, 64));
        if let Some(location) = self.location {
            let _ = writeln!(label, "Location: {}", line(location, 512));
        }
        label
    }
}

/// Read the target and only the nearest earlier rows that can fit. The accessor
/// is never called after the target or past the first omitted earlier row.
fn prepare<'a>(
    notes: String,
    heading: Option<&str>,
    count: usize,
    target_index: usize,
    comment_at: impl Fn(usize) -> CommentRef<'a>,
) -> PreparedCommentContext {
    if target_index >= count {
        return PreparedCommentContext { prefix: format!("{LOCAL_ONLY}{notes}\nTarget comment unavailable."), target: None };
    }
    let number = heading.map(|_| target_index + 1);
    let prefix = match heading {
        Some(heading) => format!("{LOCAL_ONLY}{notes}\n{heading} (1..={} of {count}):\n", target_index + 1),
        None => format!("{LOCAL_ONLY}{notes}"),
    };
    let target = comment_at(target_index);
    let label = target.label(number, true);
    let available = MAX_BYTES - prefix.len() - label.len() - REQUEST_LABEL.len();
    let reserved = if target_index == 0 { 0 } else { OMITTED.len() };
    let body = target.body.bounded(available - reserved);
    let mut earlier = Vec::new();
    let mut remaining = available - body.text.len();
    for index in (0..target_index).rev() {
        if body.truncated {
            break;
        }
        let comment = comment_at(index);
        let mut row = comment.label(Some(index + 1), false);
        let reserve = if index == 0 { 0 } else { OMITTED.len() };
        let Some(max) = remaining.checked_sub(row.len() + reserve + 1) else { break };
        let previous = comment.body.bounded(max);
        if previous.truncated {
            break;
        }
        row.push_str(&previous.text);
        row.push('\n');
        remaining -= row.len();
        earlier.push(row);
    }
    PreparedCommentContext { prefix, target: Some(PreparedTarget { label, body, earlier, number }) }
}

impl PreparedCommentContext {
    pub fn with_request(&self, request: &str) -> CommentContext {
        let request = if request.trim().is_empty() { DEFAULT_REQUEST } else { request.trim() };
        let mut packet = self.prefix.clone();
        let Some(target) = &self.target else {
            let (text, clipped) = bounded_text(request, MAX_BYTES / 2).clip(MAX_BYTES / 2);
            packet.push_str(REQUEST_LABEL);
            packet.push_str(&text);
            return CommentContext { packet, included: None, clipped };
        };
        let available = MAX_BYTES - packet.len() - target.label.len() - REQUEST_LABEL.len();
        let before = target.number.unwrap_or(1) - 1;
        let budget = available - if before == 0 { 0 } else { OMITTED.len() };
        // When both cannot fit, give the request up to half, with any room the
        // target doesn't need. This uses only the bounded target prefix.
        let body_room = budget - request.len().min(budget / 2);
        let request_room = budget - target.body.text.len().min(body_room);
        let (body, body_clipped) = target.body.clip(body_room);
        let (request, request_clipped) = bounded_text(request, request_room).clip(request_room);
        let mut remaining = available - body.len() - request.len();
        let mut take = 0;
        for (index, row) in target.earlier.iter().enumerate() {
            let reserve = if index + 1 == before { 0 } else { OMITTED.len() };
            if row.len() + reserve > remaining {
                break;
            }
            remaining -= row.len();
            take += 1;
        }
        if take < before {
            packet.push_str(OMITTED);
        }
        for row in target.earlier[..take].iter().rev() {
            packet.push_str(row);
        }
        packet.push_str(&target.label);
        packet.push_str(&body);
        packet.push_str(REQUEST_LABEL);
        packet.push_str(&request);
        debug_assert!(packet.len() <= MAX_BYTES);
        CommentContext { packet, included: target.number.map(|n| n - take..=n), clipped: body_clipped || request_clipped }
    }
}

pub fn prepare_ticket_comment_context<'a>(
    ticket: &Ticket,
    count: usize,
    target_index: usize,
    comment_at: impl Fn(usize) -> TicketCommentRef<'a>,
) -> PreparedCommentContext {
    let notes = format!(
        "Ticket: {} · {}\nStatus: {}\nURL: {}\n\nDescription excerpt:\n{}\n",
        line(ticket.key.as_str(), 128),
        line(&ticket.title, 256),
        line(&ticket.status.name, 128),
        line(&ticket.url, 512),
        ticket_body(&ticket.description, 1_024).clip(1_024).0,
    );
    prepare(notes, Some("Comments"), count, target_index, |index| {
        let TicketCommentRef { author, created, body } = comment_at(index);
        CommentRef { author, created, location: None, body: BodyRef::Ticket(body) }
    })
}

pub fn ticket_comment_context(ticket: &Ticket, comments: &[Comment], target_index: usize, request: &str) -> CommentContext {
    prepare_ticket_comment_context(ticket, comments.len(), target_index, |index| (&comments[index]).into()).with_request(request)
}

pub fn ticket_comment_context_packet(ticket: &Ticket, comments: &[Comment], target_index: usize, request: &str) -> String {
    ticket_comment_context(ticket, comments, target_index, request).packet
}

pub fn prepare_pr_comment_context(
    repo: &str,
    pr: &PullRequest,
    linked_tickets: &[TicketKey],
    comments: &[impl Borrow<PrComment>],
    target_index: usize,
) -> PreparedCommentContext {
    prepare_pr(repo, pr, linked_tickets, comments, target_index, Some("PR Comments"))
}

pub fn pr_comment_context(
    repo: &str,
    pr: &PullRequest,
    linked_tickets: &[TicketKey],
    comments: &[PrComment],
    target_index: usize,
    request: &str,
) -> CommentContext {
    prepare_pr_comment_context(repo, pr, linked_tickets, comments, target_index).with_request(request)
}

/// Read by exact ID when the selected comment fell outside the recent PR window.
pub fn prepare_pr_comment_only_context(repo: &str, pr: &PullRequest, linked_tickets: &[TicketKey], comment: &PrComment) -> PreparedCommentContext {
    prepare_pr(repo, pr, linked_tickets, std::slice::from_ref(comment), 0, None)
}

pub fn pr_comment_only_context(repo: &str, pr: &PullRequest, linked_tickets: &[TicketKey], comment: &PrComment, request: &str) -> CommentContext {
    prepare_pr_comment_only_context(repo, pr, linked_tickets, comment).with_request(request)
}

fn prepare_pr(
    repo: &str,
    pr: &PullRequest,
    linked_tickets: &[TicketKey],
    comments: &[impl Borrow<PrComment>],
    target_index: usize,
    heading: Option<&str>,
) -> PreparedCommentContext {
    let window_note = if heading.is_some() { PR_COMMENT_WINDOW_NOTE } else { PR_COMMENT_ONLY_NOTE };
    let mut keys = String::new();
    for key in linked_tickets {
        if !keys.is_empty() {
            keys.push_str(", ");
        }
        if keys.len() + key.as_str().len() > 509 {
            keys.push('…');
            break;
        }
        keys.push_str(&line(key.as_str(), 509 - keys.len()));
    }
    let notes = format!(
        "Repository: {}\nPR #{} · {}\nBranches: {} -> {}\nState: {:?}\nURL: {}\nLinked Tickets: {keys}\n\nDescription excerpt:\n{}\n\n{window_note}\n",
        line(repo, 256),
        pr.id,
        line(&pr.title, 256),
        line(&pr.source, 256),
        line(&pr.target, 256),
        pr.state,
        line(&pr.url, 512),
        excerpt(&pr.description, 1_024),
    );
    prepare(notes, heading, comments.len(), target_index, |index| {
        let c = comments[index].borrow();
        CommentRef { author: &c.author, created: &c.created, location: c.location.as_deref(), body: BodyRef::Pr(&c.body) }
    })
}

pub fn pr_comment_context_packet(
    repo: &str,
    pr: &PullRequest,
    linked_tickets: &[TicketKey],
    comments: &[PrComment],
    target_index: usize,
    request: &str,
) -> String {
    pr_comment_context(repo, pr, linked_tickets, comments, target_index, request).packet
}

/// Only a Summary card was available. Do not invent a thread position or
/// substitute another comment (even if it has a matching author or excerpt).
pub fn prepare_comment_excerpt_context(item: &crate::feed::FeedItem) -> PreparedCommentContext {
    use crate::feed::FeedTarget;
    let subject = match &item.target {
        FeedTarget::Ticket { key, .. } => format!("Ticket {}", line(key.as_str(), 128)),
        FeedTarget::PullRequest { repo, pr_id, .. } => format!("Repository: {}\nPR #{pr_id}", line(repo, 256)),
        FeedTarget::Slack { .. } => return PreparedCommentContext { prefix: format!("{LOCAL_ONLY}Slack messages are not shared with Herdr."), target: None },
    };
    let location = item.location.as_deref().map_or_else(String::new, |path| format!("Location: {}\n", line(path, 512)));
    let prefix = format!(
        "{LOCAL_ONLY}{subject} · {}\nURL: {}\n\n[Target comment] Excerpt only; full thread unavailable.\nAuthor: {} · {}\n{location}{}",
        line(&item.title, 256),
        line(&item.url, 512),
        line(&item.author, 192),
        crate::time::iso_utc(item.at),
        excerpt(&item.excerpt, 1_024),
    );
    PreparedCommentContext { prefix, target: None }
}

#[cfg(test)]
mod tests;
