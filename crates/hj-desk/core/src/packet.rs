//! The bounded first message given to an agent starting in a Work Item.

use crate::config::{Config, Tracker};
use crate::forge::{ForgeRef, PrState};
use crate::ticket::{Comment, Ticket, TicketKey};
use crate::workitem::WorkItem;
use anyhow::{Result, bail, ensure};
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RepoContext {
    pub forge: Option<ForgeRef>,
    pub trackers: Vec<&'static str>,
}

impl RepoContext {
    pub fn new(config: &Config, forge: Option<ForgeRef>, keys: &[TicketKey]) -> Self {
        let mut trackers = Vec::new();
        for key in keys {
            let tracker = config.desk_of(key.project()).and_then(|desk| match (desk.project(key.project()), desk.trackers.as_slice()) {
                (Some(project), _) => desk.tracker(&project.tracker),
                (None, [only]) => Some(&only.tracker),
                _ => None,
            });
            let tool = match tracker {
                Some(Tracker::Jira { .. }) => "acli (Jira)",
                Some(Tracker::Linear { .. }) => "Linear API (no configured CLI)",
                None => continue,
            };
            if !trackers.contains(&tool) {
                trackers.push(tool);
            }
        }
        Self { forge, trackers }
    }
}

const MAX_BYTES: usize = 4095;
const SIBLING_NOTICE: &str = "Change files only in your own Worktree.\n";

fn excerpt(text: &str, limit: usize) -> &str {
    &text[..text.floor_char_boundary(limit.min(text.len()))]
}

pub fn context_packet(tickets: &[Ticket], item: &WorkItem, repo: &RepoContext) -> String {
    format_context(tickets, &BTreeMap::new(), item, repo, String::new(), MAX_BYTES)
}

fn format_context(
    tickets: &[Ticket],
    comments: &BTreeMap<TicketKey, Vec<Comment>>,
    item: &WorkItem,
    repo: &RepoContext,
    mut text: String,
    limit: usize,
) -> String {
    if text.len() == limit {
        return text;
    }
    let add_item = text.is_empty();
    let mut line = |label: &str, value: &str, max: usize| {
        let remaining = limit.saturating_sub(text.len() + label.len() + 1);
        if remaining > 0 {
            text.push_str(label);
            text.push_str(excerpt(value, max.min(remaining)));
            text.push('\n');
        }
    };
    if add_item {
        line("Repository: ", &item.repo, 100);
        line("Branch: ", &item.branch, 512);
        if let Some(tree) = &item.worktree {
            line("Worktree: ", &tree.path.to_string_lossy(), 1024);
        }
    }
    if let Some(pr) = item.prs.iter().find(|pr| matches!(pr.state, PrState::Open | PrState::Draft)).or_else(|| item.prs.first()) {
        line("Pull request: ", &pr.url, 512);
    }
    line("Tools: ", &tools_line(repo), 256);
    append_ticket_context(&mut text, tickets, comments, &item.tickets, limit);
    text
}

pub(crate) fn tools_line(repo: &RepoContext) -> String {
    let tracker = if repo.trackers.is_empty() { "none configured".into() } else { repo.trackers.join(", ") };
    let forge = match &repo.forge {
        Some(ForgeRef::Bitbucket { .. }) => "simple-pr (Bitbucket)",
        Some(ForgeRef::Github { .. }) => "gh (GitHub)",
        None => "none configured",
    };
    format!("tracker — {tracker}; forge — {forge}")
}

fn append_ticket_context(text: &mut String, tickets: &[Ticket], comments: &BTreeMap<TicketKey, Vec<Comment>>, keys: &[TicketKey], limit: usize) {
    const MORE: &str = "\nFor the full text, open the Tickets in their Tracker.\n";
    let budget = limit.saturating_sub(MORE.len());
    let mut abridged = false;
    // Write summaries before any excerpts, so one verbose Ticket cannot hide the next key.
    for key in keys {
        let ticket = tickets.iter().find(|ticket| ticket.key == *key);
        let summary = ticket.map(|ticket| {
            let title = ticket.title.replace(['\r', '\n'], " ");
            let status = &ticket.status.name;
            abridged |= title.len() > 192 || status.len() > 64;
            format!("{} [{}]", excerpt(&title, 192), excerpt(status, 64))
        });
        let value = summary.as_deref().unwrap_or("details unavailable");
        let label = format!("{key}: ");
        if text.len() + label.len() + value.len() + 1 > budget {
            abridged = true;
            break;
        }
        abridged |= ticket.is_none();
        text.push_str(&label);
        text.push_str(value);
        text.push('\n');
    }
    for (index, key) in keys.iter().enumerate() {
        let ticket = tickets.iter().find(|ticket| ticket.key == *key);
        let description = ticket.map_or_else(String::new, |ticket| ticket.description.plain_text());
        let description = description.trim();
        let thread = comments.get(key).map_or(&[][..], Vec::as_slice);
        let latest = &thread[thread.len().saturating_sub(5)..];
        abridged |= latest.len() < thread.len();
        let details = latest.len() + usize::from(!description.is_empty());
        if details == 0 {
            continue;
        }
        let mut remaining = budget.saturating_sub(text.len()) / (keys.len() - index);
        let mut left = details;
        let mut write = |label: String, body: &str, max| {
            let room = (remaining / left).saturating_sub(label.len() + 1);
            left -= 1;
            let body = body.trim();
            let clipped = excerpt(body, room.min(max));
            abridged |= clipped.len() < body.len();
            if !clipped.is_empty() {
                text.push_str(&label);
                text.push_str(clipped);
                text.push('\n');
                remaining -= label.len() + clipped.len() + 1;
            }
        };
        if !description.is_empty() {
            write(format!("\n{key} description excerpt:\n"), description, 480);
        }
        for comment in latest {
            let author = comment.author.replace(['\r', '\n'], " ");
            write(format!("\n{key} comment ({}):\n", excerpt(&author, 64)), &comment.body.plain_text(), 256);
        }
    }
    if abridged && text.len() + MORE.len() <= limit {
        text.push_str(MORE);
    }
}

const REVIEW_TASK_CHARS: usize = 511;

/// Paths and the fallback command are never cut. Only the display label may be shortened.
pub fn review_task(label: &str, old: Option<&str>, new: Option<&str>, patch_path: &Path, command: &str, result_path: &Path) -> Result<String> {
    let prefix = "Review only. Do not commit, push, or post. Never comment on, approve, or change a pull request, a Ticket, or a chat.\nScope: ";
    let (folder, patch, result) = match (patch_path.parent(), result_path.parent(), patch_path.file_name(), result_path.file_name()) {
        (Some(p), Some(r), Some(patch), Some(result)) if p == r && !p.as_os_str().is_empty() => {
            (format!("In {}:\n", p.display()), patch.to_string_lossy(), result.to_string_lossy())
        }
        _ => (String::new(), patch_path.to_string_lossy(), result_path.to_string_lossy()),
    };
    let suffix = format!(
        "\nBase: {}  Head: {}\n{folder}Diff: {patch}\nOr: {command}\nWrite only {result}. Line 1: \"Verdict: ok\" or \"Verdict: findings\".",
        old.unwrap_or("HEAD"),
        new.unwrap_or("worktree"),
    );
    let fixed = prefix.chars().count() + suffix.chars().count();
    ensure!(fixed < REVIEW_TASK_CHARS, "Review paths or command are too long for the Agent task");
    let label = label.replace(['\n', '\r'], " ");
    let end = label.char_indices().nth(REVIEW_TASK_CHARS - fixed).map_or(label.len(), |(index, _)| index);
    Ok(format!("{prefix}{}{suffix}", &label[..end]))
}

pub fn review_packet(tickets: &[Ticket], item: Option<&WorkItem>, repository: &str, repo: &RepoContext, task: &str) -> Result<String> {
    ensure!(task.chars().count() <= REVIEW_TASK_CHARS, "Review task must be shorter than 512 characters");
    let context = match item {
        Some(item) => context_packet(tickets, item, repo),
        None => format!("Repository: {}\nTools: {}\n", excerpt(repository, 100), excerpt(&tools_line(repo), 256)),
    };
    Ok(Task::new(task)?.append_to(context))
}

const TASK_HEADING: &str = "\nRequested task:\n";
const MAX_TASK_BYTES: usize = MAX_BYTES - TASK_HEADING.len();

/// A task validated during planning so execution never has to cut user text.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Task(String);

impl Task {
    pub(crate) fn new(text: &str) -> Result<Self> {
        if text.len() > MAX_TASK_BYTES {
            bail!("Task for the agent is {} bytes; shorten it to at most {MAX_TASK_BYTES} bytes", text.len());
        }
        Ok(Self(text.to_owned()))
    }

    /// A multi-Repository Start must identify every folder exactly, even when the Task leaves no space for optional text.
    pub(crate) fn start_context(&self, item: &WorkItem, siblings: &[(&str, PathBuf)]) -> Result<String> {
        let mut text = String::new();
        if let [_, ..] = siblings {
            let WorkItem { repo, branch, worktree: Some(tree), .. } = item else { bail!("The Start Worktree has not been resolved") };
            let _ = writeln!(text, "Repository: {repo}\nBranch: {branch}\nWorktree: {}", tree.path.display());
            text.push_str(SIBLING_NOTICE);
            for (repo, folder) in siblings {
                let _ = writeln!(text, "Also in: {repo} — branch {branch}, Worktree {}", folder.display());
            }
            ensure!(
                text.len() <= self.context_limit(),
                "Worktree identifiers and Task exceed the {MAX_BYTES}-byte Context Packet. Shorten the Task or select fewer Repositories"
            );
        }
        Ok(text)
    }

    fn context_limit(&self) -> usize {
        if self.0.is_empty() { MAX_BYTES } else { MAX_TASK_BYTES - self.0.len() }
    }

    pub(crate) fn with_context(
        &self,
        tickets: &[Ticket],
        comments: &BTreeMap<TicketKey, Vec<Comment>>,
        item: &WorkItem,
        repo: &RepoContext,
        required: String,
    ) -> String {
        self.append_to(format_context(tickets, comments, item, repo, required, self.context_limit()))
    }

    pub(crate) fn append_to(&self, mut context: String) -> String {
        if !self.0.is_empty() {
            context.truncate(excerpt(&context, MAX_TASK_BYTES - self.0.len()).len());
            context.push_str(TASK_HEADING);
            context.push_str(&self.0);
        }
        context
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixture;
    use crate::forge::PullRequest;
    use crate::git::Worktree;
    use crate::ticket::TicketProvider;
    use crate::workitem;
    use std::path::PathBuf;

    #[test]
    fn start_packet_contains_the_latest_five_comments_in_thread_order() {
        let mut ticket = fixture::ticket("ABC-1", "Fix redirect loop", "To Do", None);
        ticket.description = format!("Reproduce after signing in. {}", "한글".repeat(900)).into();
        let key = ticket.key.clone();
        let thread = (1..=7)
            .map(|number| Comment {
                id: number.to_string(),
                author_id: None,
                author: "QA".into(),
                created: format!("2026-10-01T00:00:0{number}Z"),
                body: format!("Comment {number} marker. {}", "맥".repeat(300)).into(),
            })
            .collect::<Vec<_>>();
        let branch = "feature/ABC-1-redirect";
        let items = workitem::build(
            "example",
            &[],
            &[Worktree { path: "/tmp/example".into(), sha: "deadbeef".into(), branch: Some(branch.into()), is_main: true, locked: false, prunable: false }],
            &[],
            &[],
        );
        let item = items.iter().find(|item| item.branch == branch).unwrap();
        let repo = RepoContext { forge: None, trackers: vec![] };
        let packet = Task::new("Run the tests first.").unwrap().with_context(&[ticket], &BTreeMap::from([(key, thread)]), item, &repo, String::new());
        let title = packet.find("ABC-1: Fix redirect loop").unwrap();
        let desc = packet.find("Reproduce after signing in.").unwrap();
        assert!(title < desc);
        assert!(!(1..=2).any(|number| packet.contains(&format!("Comment {number} marker."))));
        let positions: Vec<_> = (3..=7).map(|number| packet.find(&format!("Comment {number} marker.")).unwrap()).collect();
        assert!(desc < positions[0] && positions.windows(2).all(|pair| pair[0] < pair[1]));
        assert!(packet.contains("For the full text, open the Tickets in their Tracker."));
        assert!(packet.ends_with("Run the tests first."));
        assert!(packet.len() <= MAX_BYTES);
    }

    #[test]
    fn multi_repository_packet_preserves_shared_path_prefixes_at_exact_capacity() {
        let branch = "feature/ABC-1-storefront";
        let prefix = format!("/Users/fixture/development/projects/{}/", "공유".repeat(12));
        let workspace = |leaf: &str| PathBuf::from(format!("{prefix}{leaf}"));
        let own = workspace("storefront-backend");
        let web = workspace("storefront-client");
        let tools = workspace("storefront-tools");
        let trees = [Worktree { path: own.clone(), sha: "abc".into(), branch: Some(branch.into()), is_main: false, locked: false, prunable: false }];
        let items = workitem::build("backend", &[], &trees, &[], &[]);
        let item = &items[0];
        let siblings = [("frontend", web.clone()), ("tools", tools.clone())];
        let required = format!(
            "Repository: backend\nBranch: {branch}\nWorktree: {}\nChange files only in your own Worktree.\nAlso in: frontend — branch {branch}, Worktree {}\nAlso in: tools — branch {branch}, Worktree {}\n",
            own.display(),
            web.display(),
            tools.display(),
        );
        let ticket = fixture::ticket("ABC-1", "Do not overwrite the sibling lines", "To Do", None);
        let context = RepoContext { forge: None, trackers: vec![] };
        let room = MAX_TASK_BYTES - required.len();
        let text = format!("{}끝", "x".repeat(room - '끝'.len_utf8()));
        let task = Task::new(&text).unwrap();
        let realized = task.start_context(item, &siblings).unwrap();
        let packet = task.with_context(std::slice::from_ref(&ticket), &BTreeMap::new(), item, &context, realized);
        assert_eq!(packet.len(), MAX_BYTES);
        assert_eq!(packet, format!("{required}{TASK_HEADING}{text}"));

        let overflow = Task::new(&format!("{text}x")).unwrap();
        assert!(overflow.start_context(item, &siblings).unwrap_err().to_string().contains("Worktree identifiers and Task exceed the 4095-byte Context Packet"));

        let shorter = Task::new("Run the tests").unwrap();
        let realized = shorter.start_context(item, &siblings).unwrap();
        let packet = shorter.with_context(&[ticket], &BTreeMap::new(), item, &context, realized);
        assert!(packet.strip_prefix(&required).unwrap().contains("ABC-1: Do not overwrite the sibling lines"));
    }

    #[test]
    fn packet_trims_only_generated_context_to_fit_a_multibyte_task() {
        let task = format!("{}\n마지막 제약: SENTINEL", "조건".repeat(200));
        let context = "맥".repeat(MAX_BYTES / 3);
        let packet = Task::new(&task).unwrap().append_to(context.clone());
        let (retained, sent) = packet.split_once(TASK_HEADING).unwrap();
        assert_eq!(sent, task);
        assert!(context.starts_with(retained) && !retained.is_empty() && retained.len() < context.len());
        assert!(packet.len() <= MAX_BYTES && MAX_BYTES - packet.len() < '맥'.len_utf8());
    }

    #[test]
    fn packet_keeps_both_demo_tickets_and_context_and_stays_bounded() {
        let branch = "feature/ABC-136,ABC-140-paging";
        let trees = [Worktree {
            path: PathBuf::from("/demo/shop.worktrees/paging"),
            branch: Some(branch.into()),
            sha: "a".repeat(40),
            is_main: false,
            locked: false,
            prunable: false,
        }];
        let pr = PullRequest {
            id: 7,
            title: "ABC-140".into(),
            source: branch.into(),
            target: "dev".into(),
            state: PrState::Open,
            url: "https://bitbucket.org/demo/shop/pull-requests/7".into(),
            author: "demo".into(),
            author_id: None,
            description: String::new(),
            reviewers: Vec::new(),
            approvals: 0,
            comments: 0,
            build: None,
            merged_at: None,
            updated_at: None,
        };
        let items = workitem::build("shop", &[], &trees, &[pr], &[]);
        let item = &items[0];
        let board = fixture::Tickets::demo();
        let mut mail = board.ticket(&TicketKey::parse("ABC-136").unwrap()).unwrap();
        mail.description = "메일".repeat(3000).into();
        let paging = board.ticket(&TicketKey::parse("ABC-140").unwrap()).unwrap();
        let repo = RepoContext { trackers: vec!["acli (Jira)"], forge: Some(ForgeRef::Bitbucket { workspace: "demo".into(), slug: "shop".into() }) };
        let text = context_packet(&[mail, paging], item, &repo);
        for expected in [
            branch,
            "/demo/shop.worktrees/paging",
            "ABC-136: Password reset mail links to staging [진행 중]",
            "ABC-140: Product list paging skips a row [리뷰 중]",
            "https://bitbucket.org/demo/shop/pull-requests/7",
            "acli (Jira)",
            "simple-pr (Bitbucket)",
            "메일",
        ] {
            assert!(text.contains(expected), "missing {expected}: {text}");
        }
        assert!(text.len() < 4096);
    }
}
