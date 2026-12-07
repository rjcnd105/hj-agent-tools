//! Stand-ins for the ticket and pull request hosts, kept in memory. Tests use
//! them, and so does the desk's demo mode, where nothing leaves the machine.

use crate::config::SummaryRules;
use crate::feed::{PrActivity, PrActivityKind, RecentTicketScope, TicketCommentEntry};
use crate::forge::{Forge, MergeStrategy, NewPullRequest, PrComment, PrState, PullRequest, ReviewState};
use crate::ticket::{
    Attachment, BodyBlock as Block, BodySpan as Span, COMMENT_ATTACHMENT_COUNT, Comment, MentionUser, Status, StatusCategory, Ticket, TicketBody, TicketKey,
    TicketParent, TicketProvider, Transition, comment_attachment,
};
use crate::time;
use anyhow::{Result, anyhow, ensure};
use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
};

pub mod demo_keys {
    macro_rules! project {
        ($name:ident = $prefix:literal; $($key:ident = $number:literal $(, $branch:ident = $slug:literal)?;)*) => {
            pub const $name: &str = $prefix;
            $(
                pub const $key: &str = concat!($prefix, "-", $number);
                $(pub const $branch: &str = concat!("feature/", $prefix, "-", $number, "-", $slug);)?
            )*
        };
    }

    project!(SHOP_PROJECT = "ABC";
        DOCUMENT_KEY = 1;
        LOGIN = 134;
        SIGNUP = 135;
        RESET_MAIL = 136, MAIL = "password-reset-mail";
        PRODUCT_PAGING = 140, PAGING = "paging";
        PRODUCT_IMAGES = 141, CACHE_IMAGES = "cache-product-images";
        WATCHED_TICKET = 149;
    );
    project!(PAY_PROJECT = "PAY";
        VAT = 19, VAT_BRANCH = "vat-rounding";
        REFUND = 21, REFUND_BRANCH = "refund-webhook-retries";
        CARD_BRAND = 22, CARD_BRAND_BRANCH = "card-brand";
    );
}

pub use demo_keys::DOCUMENT_KEY;

/// The workflow of every fixture project but `PAY`; any status can reach any other.
pub const WORKFLOW: [(&str, StatusCategory); 5] = [
    ("할 일", StatusCategory::Todo),
    ("진행 중", StatusCategory::InProgress),
    ("리뷰 중", StatusCategory::InProgress),
    ("dev 반영", StatusCategory::InProgress),
    ("완료", StatusCategory::Done),
];

/// `PAY` runs its own workflow, as two projects of a real tracker do: a `QA`
/// step the others lack, and no `리뷰 중` or `dev 반영`.
const PAY_WORKFLOW: [(&str, StatusCategory); 4] =
    [("할 일", StatusCategory::Todo), ("진행 중", StatusCategory::InProgress), ("QA", StatusCategory::InProgress), ("완료", StatusCategory::Done)];

fn workflow(project: &str) -> &'static [(&'static str, StatusCategory)] {
    if project == demo_keys::PAY_PROJECT { &PAY_WORKFLOW } else { &WORKFLOW }
}

#[derive(Default)]
pub struct Tickets {
    tickets: Mutex<Vec<Ticket>>,
    watched: Vec<Ticket>,
    comments: Mutex<Vec<(TicketKey, Comment)>>,
}

pub fn ticket(key: &str, title: &str, status: &str, sprint: Option<&str>) -> Ticket {
    let key = TicketKey::parse(key).expect("a fixture key is PROJECT-123");
    let category = workflow(key.project()).iter().find(|(name, _)| *name == status).map_or(StatusCategory::Todo, |(_, category)| *category);
    Ticket {
        url: format!("https://example.atlassian.net/browse/{key}"),
        key,
        source: None,
        title: title.into(),
        status: Status { name: status.into(), category },
        sprint: sprint.map(str::to_owned),
        kind: "Task".into(),
        priority: Some("Medium".into()),
        assignee: Some("me".into()),
        updated: "2026-12-01T09:00:00.000+0900".into(),
        description: Default::default(),
        comment_count: 0,
        parent: None,
    }
}

const WIDE_IMAGE: &[u8] = include_bytes!("../testdata/ticket-body/overview.png");
const TALL_IMAGE: &[u8] = include_bytes!("../testdata/ticket-body/mobile.png");

fn document_image(id: &str, name: &str, size: usize) -> Block {
    Block::Image {
        file: Attachment {
            id: Some(id.to_owned()),
            name: name.to_owned(),
            mime: "image/png".into(),
            size: Some(size as u64),
            browser_url: Some(format!("https://example.atlassian.net/secure/attachment/{id}/{name}")),
        },
    }
}

pub fn demo_document() -> (Ticket, Vec<Comment>) {
    let text = |text: &str| Span::Text { text: text.into() };
    let paragraph = |text: &str| Block::Paragraph { spans: vec![Span::Text { text: text.into() }] };
    let blocks = vec![
        Block::Heading { level: 2, spans: vec![text("Verify the reset link on staging")] },
        Block::Paragraph {
            spans: vec![
                text("The mail should send people to the "),
                Span::Strong { spans: vec![text("same environment")] },
                text(" they started in. Follow the "),
                Span::Link { label: vec![text("verification notes")], url: "https://example.test/verification".into() },
                text(" and compare the two captures."),
            ],
        },
        document_image("73", "reset-link-overview.png", WIDE_IMAGE.len()),
        Block::List {
            start: Some(1),
            items: vec![vec![paragraph("Request a reset with the fixture account.")], vec![paragraph("Open the mail and check the URL before submitting.")]],
        },
        Block::Code { text: "cargo test reset_link\n# Verify the host in both environments".into() },
        Block::Attachment {
            file: Attachment {
                id: Some("75".into()),
                name: "verification-log.csv".into(),
                mime: "text/csv".into(),
                size: Some(24_000),
                browser_url: Some("https://example.atlassian.net/secure/attachment/75/verification-log.csv".into()),
            },
        },
    ];
    let comment = |id: usize, author: &str, body: TicketBody| Comment {
        id: format!("document-{id}"),
        author: author.to_owned(),
        author_id: None,
        created: "2026-12-01T15:20:00.000+0900".into(),
        body,
    };
    let mut comments = vec![
        comment(1, "Mina", "The first capture is from the desktop run. The second one should confirm the reset page still fits at mobile width.".into()),
        comment(2, "Jun", "The follow-up run uses a different staging host to make sure a cached URL cannot hide the original problem.".into()),
    ];
    for (index, note) in [
        "The email arrives with the correct account name. The preview uses the same template as the regular flow.",
        "The sign-in page returns to the expected host after the password is saved. No second reset token was issued.",
        "On a narrow pane, the address in the capture is still legible in the viewer. The main text wraps next to the graph.",
        "I also ran the reset flow from the keyboard. Focus stayed on the form and moved to the confirmation after Save.",
        "The copy in the mail matches the help page. No other account settings changed during this pass.",
        "The desktop capture shows each step in order. The attached log contains the local run and the confirmation time.",
    ]
    .into_iter()
    .enumerate()
    {
        comments.push(comment(index + 3, if index % 2 == 0 { "Mina" } else { "Jun" }, note.into()));
    }
    comments.push(comment(
        9,
        "Mina",
        TicketBody {
            blocks: vec![
                paragraph("Mobile pass: the reset page keeps the form in view, and the address matches the host in the original mail."),
                document_image("74", "reset-page-mobile.png", TALL_IMAGE.len()),
            ],
        },
    ));
    let ticket = Ticket {
        description: TicketBody { blocks },
        comment_count: comments.len() as u32,
        ..ticket(DOCUMENT_KEY, "Verify password reset across environments", "리뷰 중", None)
    };
    (ticket, comments)
}

impl Tickets {
    pub fn new(tickets: Vec<Ticket>) -> Self {
        Self { tickets: Mutex::new(tickets), ..Self::default() }
    }

    /// A small board across two projects, for the demo mode.
    pub fn demo() -> Self {
        use demo_keys::*;

        let reset = TicketKey::parse(RESET_MAIL).expect("a fixture key is PROJECT-123");
        let seen = Comment {
            id: "1".into(),
            author: "qa".into(),
            author_id: None,
            created: "2026-12-01T15:20:00.000+0900".into(),
            body: "Seen again on the 2.14 build.".into(),
        };
        let board = Self::new(vec![
            ticket(LOGIN, "Fix login redirect loop", "할 일", Some("Sprint 42")),
            ticket(SIGNUP, "Signup form loses the email on error", "할 일", Some("Sprint 42")),
            Ticket {
                description: "The reset mail takes its link host from the staging settings.\n\nIt should use the host of the environment that sends it.".into(),
                comment_count: 1,
                ..ticket(RESET_MAIL, "Password reset mail links to staging", "진행 중", Some("Sprint 42"))
            },
            ticket(PRODUCT_PAGING, "Product list paging skips a row", "리뷰 중", Some("Sprint 42")),
            ticket(PRODUCT_IMAGES, "Cache product images", "dev 반영", Some("Sprint 41")),
            ticket(REFUND, "Refund webhook retries forever", "할 일", Some("Sprint 42")),
            ticket(CARD_BRAND, "Show the card brand on receipts", "진행 중", None),
            ticket(VAT, "Rounding in the VAT line", "완료", Some("Sprint 41")),
        ]);
        board.comments.lock().unwrap().push((reset, seen));
        board
    }

    /// The full document used by the desktop demo, without changing the small board used by core tests.
    pub fn with_document(mut self) -> Self {
        let (ticket, comments) = demo_document();
        let key = ticket.key.clone();
        self.tickets.get_mut().unwrap().push(ticket);
        self.comments.get_mut().unwrap().extend(comments.into_iter().map(|comment| (key.clone(), comment)));
        self
    }

    /// Link two existing demo tickets without adding another row or fetching it.
    pub fn with_story_parent(mut self, child_key: &str, parent_key: &str) -> Self {
        let tickets = self.tickets.get_mut().unwrap();
        let story = tickets.iter_mut().find(|ticket| ticket.key.as_str() == parent_key).expect("the parent Story is on the demo board");
        story.kind = "Story".into();
        let parent = TicketParent {
            key: story.key.clone(),
            title: story.title.clone(),
            kind: story.kind.clone(),
            status: Some(story.status.clone()),
            url: story.url.clone(),
        };
        tickets.iter_mut().find(|ticket| ticket.key.as_str() == child_key).expect("the child is on the demo board").parent = Some(parent);
        self
    }

    pub fn with_demo_feed(mut self, now: i64) -> Self {
        let tickets = self.tickets.get_mut().unwrap();
        let comments = self.comments.get_mut().unwrap();
        for ticket in &mut *tickets {
            ticket.updated = time::iso_utc(now - 86_400);
        }
        for (key, at) in [(DOCUMENT_KEY, now - 600), (demo_keys::RESET_MAIL, now - 4_500), (demo_keys::REFUND, now - 2_700)] {
            let Some(ticket) = tickets.iter_mut().find(|ticket| ticket.key.as_str() == key) else { continue };
            ticket.updated = time::iso_utc(at);
            if key == demo_keys::REFUND {
                comments.push((
                    ticket.key.clone(),
                    Comment {
                        id: "refund-qa".into(),
                        author: "Alex".into(),
                        author_id: None,
                        created: ticket.updated.clone(),
                        body: "Confirmed duplicate webhook deliveries stop after the idempotency key check.".into(),
                    },
                ));
                ticket.comment_count += 1;
            } else {
                for (index, (_, comment)) in comments.iter_mut().filter(|(owner, _)| *owner == ticket.key).rev().enumerate() {
                    comment.created = time::iso_utc(at - index as i64 * 90);
                }
            }
        }
        self
    }

    pub fn with_demo_watched_ticket(mut self, now: i64) -> Self {
        self.watched.push(Ticket {
            assignee: None,
            updated: time::iso_utc(now - 480),
            ..ticket(demo_keys::WATCHED_TICKET, "Confirm checkout metrics after rollout", "리뷰 중", None)
        });
        self
    }

    fn with<T>(&self, key: &TicketKey, change: impl FnOnce(&mut Ticket) -> T) -> Result<T> {
        let mut tickets = self.tickets.lock().unwrap();
        tickets.iter_mut().find(|t| &t.key == key).map(change).ok_or_else(|| anyhow!("no ticket {key}"))
    }
}

impl TicketProvider for Tickets {
    fn id(&self) -> &str {
        "fixture"
    }

    /// The query is a list of words; a ticket matches when its key, title,
    /// status or sprint holds every one. An empty query matches all.
    fn search(&self, query: &str) -> Result<Vec<Ticket>> {
        let words: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
        let tickets = self.tickets.lock().unwrap();
        Ok(tickets
            .iter()
            .filter(|t| {
                let hay = format!("{} {} {} {}", t.key, t.title, t.status.name, t.sprint.as_deref().unwrap_or("")).to_lowercase();
                words.iter().all(|word| hay.contains(word))
            })
            .cloned()
            .collect())
    }

    fn ticket(&self, key: &TicketKey) -> Result<Ticket> {
        if let Some(ticket) = self.watched.iter().find(|ticket| &ticket.key == key) {
            return Ok(ticket.clone());
        }
        self.with(key, |t| t.clone())
    }

    fn recent_summary_tickets(&self, rules: &SummaryRules, projects: &[String], since: i64) -> Result<Vec<Ticket>> {
        let tickets = self.tickets.lock().unwrap();
        let assigned = tickets.iter().filter(|ticket| rules.include_assigned_tickets && ticket.assignee.as_deref() == Some("me"));
        let watched = self.watched.iter().filter(|_| rules.include_watched_tickets);
        let in_projects = |ticket: &&Ticket| projects.is_empty() || projects.iter().any(|project| project == ticket.key.project());
        let mut recent: Vec<_> = assigned
            .chain(watched)
            .filter(in_projects)
            .filter_map(|ticket| time::epoch_seconds(&ticket.updated).filter(|at| *at >= since).map(|at| (at, ticket)))
            .collect();
        recent.sort_by_key(|(at, _)| std::cmp::Reverse(*at));
        Ok(recent.into_iter().take(crate::feed::RECENT_TICKET_LIMIT).map(|(_, ticket)| ticket.clone()).collect())
    }

    fn comments(&self, key: &TicketKey) -> Result<Vec<Comment>> {
        Ok(self.comments.lock().unwrap().iter().filter(|(k, _)| k == key).map(|(_, c)| c.clone()).collect())
    }

    fn recent_comments(&self, scope: &RecentTicketScope, since: i64, limit: usize) -> Result<Vec<TicketCommentEntry>> {
        let comments = self.comments.lock().unwrap();
        let mut entries = Vec::new();
        for ticket in &scope.candidates {
            let mut newest: Vec<_> = comments
                .iter()
                .filter(|(key, _)| *key == ticket.key)
                .filter_map(|(_, comment)| {
                    let at = time::epoch_seconds(&comment.created).filter(|at| *at >= since)?;
                    Some((at, comment))
                })
                .collect();
            newest.sort_by_key(|(at, _)| std::cmp::Reverse(*at));
            entries.extend(newest.into_iter().take(3).map(|(at, comment)| TicketCommentEntry {
                key: ticket.key.clone(),
                ticket_title: ticket.title.clone(),
                ticket_url: ticket.url.clone(),
                comment: comment.clone(),
                at,
            }));
        }
        entries.sort_by_key(|entry| std::cmp::Reverse(entry.at));
        entries.truncate(limit);
        Ok(entries)
    }

    fn attachment(&self, file: &Attachment) -> Result<Vec<u8>> {
        match file.id.as_deref() {
            Some("73") => Ok(WIDE_IMAGE.to_vec()),
            Some("74") => Ok(TALL_IMAGE.to_vec()),
            _ => Err(anyhow!("No fixture attachment bytes")),
        }
    }

    fn mention_candidates(&self, key: &TicketKey, query: &str) -> Result<Vec<MentionUser>> {
        self.ticket(key)?;
        let query = query.to_lowercase();
        Ok([("demo-review", "Demo Reviewer"), ("demo-qa", "Demo QA"), ("demo-build", "Build Maintainer")]
            .into_iter()
            .filter(|(_, display_name)| display_name.to_lowercase().contains(&query))
            .map(|(id, name)| MentionUser { account_id: id.into(), display_name: name.into(), email: None })
            .collect())
    }

    fn supports_comment_attachments(&self) -> bool {
        true
    }

    fn add_comment(&self, key: &TicketKey, body: &str) -> Result<()> {
        self.add_comment_with_attachments(key, body, &[])
    }

    fn add_comment_with_attachments(&self, key: &TicketKey, text: &str, attachments: &[PathBuf]) -> Result<()> {
        ensure!(attachments.len() <= COMMENT_ATTACHMENT_COUNT, "Too many attachments");
        let mut body = TicketBody::from(text);
        // The demo records what was attached without keeping local file bytes in memory.
        for path in attachments {
            body.blocks.push(Block::Attachment { file: comment_attachment(path)? });
        }
        let created = time::iso_utc(time::now());
        self.with(key, |ticket| {
            ticket.comment_count += 1;
            ticket.updated.clone_from(&created);
        })?;
        let mut comments = self.comments.lock().unwrap();
        let id = (comments.len() + 1).to_string();
        comments.push((key.clone(), Comment { id, author: "me".into(), author_id: None, created, body }));
        Ok(())
    }

    fn transitions(&self, key: &TicketKey) -> Result<Vec<Transition>> {
        let now = self.ticket(key)?.status.name;
        Ok(workflow(key.project())
            .iter()
            .enumerate()
            .filter(|(_, (name, _))| *name != now)
            .map(|(index, (name, category))| Transition {
                id: index.to_string(),
                name: (*name).into(),
                to: Status { name: (*name).into(), category: *category },
            })
            .collect())
    }

    fn transition(&self, key: &TicketKey, transition_id: &str) -> Result<()> {
        let (name, category) =
            transition_id.parse::<usize>().ok().and_then(|index| workflow(key.project()).get(index)).ok_or_else(|| anyhow!("no transition {transition_id}"))?;
        self.with(key, |t| t.status = Status { name: (*name).into(), category: *category })
    }

    fn assign_to_me(&self, key: &TicketKey) -> Result<()> {
        self.with(key, |ticket| {
            ticket.assignee = Some("me".into());
            ticket.updated = time::iso_utc(time::now());
        })
    }

    fn statuses(&self, project: &str) -> Result<Vec<Status>> {
        Ok(workflow(project).iter().map(|(name, category)| Status { name: (*name).into(), category: *category }).collect())
    }
}

/// Clones share one set of pull requests.
#[derive(Clone, Default)]
pub struct Prs {
    prs: Arc<Mutex<Vec<PullRequest>>>,
    pub comments: Arc<Mutex<Vec<(u64, String)>>>,
    activities: Arc<Mutex<Vec<PrActivity>>>,
}

impl Prs {
    pub fn new(prs: Vec<PullRequest>) -> Self {
        Self { prs: Arc::new(Mutex::new(prs)), ..Self::default() }
    }

    pub fn with_activities(self, entries: Vec<PrActivity>) -> Self {
        self.activities.lock().unwrap().extend(entries);
        self
    }

    fn change(&self, id: u64, excerpt: &str, update: impl FnOnce(&mut PullRequest, i64, &str) -> PrActivityKind) -> Result<()> {
        let mut prs = self.prs.lock().unwrap();
        let pr = prs.iter_mut().find(|pr| pr.id == id).ok_or_else(|| anyhow!("no pull request #{id}"))?;
        let at = time::now();
        let mut activities = self.activities.lock().unwrap();
        let id = format!("demo-write-{}", activities.len());
        let kind = update(pr, at, &id);
        pr.updated_at = Some(at);
        activities.push(PrActivity {
            id,
            pr_id: pr.id,
            pr_title: pr.title.clone(),
            source_branch: pr.source.clone(),
            url: pr.url.clone(),
            author: "me".into(),
            at,
            kind,
            excerpt: excerpt.into(),
            location: None,
        });
        Ok(())
    }
}

impl Forge for Prs {
    fn cached_account_id(&self) -> Option<&str> {
        Some("demo-account")
    }

    fn id(&self) -> &str {
        "fixture"
    }

    fn pull_requests(&self) -> Result<Vec<PullRequest>> {
        Ok(self.prs.lock().unwrap().clone())
    }

    fn create(&self, new: &NewPullRequest) -> Result<PullRequest> {
        let mut prs = self.prs.lock().unwrap();
        let id = prs.iter().map(|pr| pr.id).max().unwrap_or(0) + 1;
        let pr = PullRequest {
            id,
            title: new.title.clone(),
            source: new.source.clone(),
            target: new.target.clone(),
            state: if new.draft { PrState::Draft } else { PrState::Open },
            url: format!("https://example.test/pull-requests/{id}"),
            author: "me".into(),
            author_id: self.account_id().map(str::to_owned),
            description: PullRequest::description_excerpt(&new.body),
            reviewers: Vec::new(),
            approvals: 0,
            comments: 0,
            build: None,
            merged_at: None,
            updated_at: None,
        };
        prs.push(pr.clone());
        Ok(pr)
    }

    fn pr_comments(&self, id: u64) -> Result<Vec<PrComment>> {
        let entries = self.activities.lock().unwrap();
        let mut comments = entries
            .iter()
            .filter_map(|entry| {
                let PrActivityKind::Comment { comment_id, inline } = &entry.kind else { return None };
                (entry.pr_id == id).then(|| {
                    (
                        entry.at,
                        PrComment {
                            id: comment_id.clone(),
                            author: entry.author.clone(),
                            created: time::iso_utc(entry.at),
                            body: entry.excerpt.clone(),
                            location: entry.location.clone(),
                            inline: *inline,
                        },
                    )
                })
            })
            .collect::<Vec<_>>();
        comments.sort_by_key(|(at, _)| *at);
        let start = comments.len().saturating_sub(100);
        Ok(comments.into_iter().skip(start).map(|(_, comment)| comment).collect())
    }

    fn recent_activity(&self, prs: &[PullRequest], since: i64, limit: usize, _identity: &crate::feed::SummaryIdentityLookup) -> Result<Vec<PrActivity>> {
        let mut entries: Vec<_> =
            self.activities.lock().unwrap().iter().filter(|entry| entry.at >= since && prs.iter().any(|pr| pr.id == entry.pr_id)).cloned().collect();
        entries.sort_by_key(|entry| std::cmp::Reverse(entry.at));
        entries.truncate(limit);
        Ok(entries)
    }

    fn merge(&self, id: u64, _: MergeStrategy) -> Result<()> {
        self.change(id, "", |pr, _, _| {
            pr.state = PrState::Merged;
            // Deploy fixtures replay a deterministic message after this merge.
            pr.merged_at = Some(1_800_000_000);
            PrActivityKind::State { state: pr.state }
        })
    }

    fn approve(&self, id: u64) -> Result<()> {
        self.change(id, "", |pr, _, _| {
            pr.approvals += 1;
            PrActivityKind::Review { state: ReviewState::Approved }
        })
    }

    fn decline(&self, id: u64) -> Result<()> {
        self.change(id, "", |pr, _, _| {
            pr.state = PrState::Declined;
            PrActivityKind::State { state: pr.state }
        })
    }

    fn comment(&self, id: u64, body: &str) -> Result<()> {
        self.change(id, body, |pr, _, id| {
            pr.comments += 1;
            PrActivityKind::Comment { comment_id: id.into(), inline: false }
        })?;
        self.comments.lock().unwrap().push((id, body.into()));
        Ok(())
    }

    fn compare_url(&self, source: &str, target: &str) -> String {
        format!("https://example.test/compare/{target}...{source}")
    }
}
