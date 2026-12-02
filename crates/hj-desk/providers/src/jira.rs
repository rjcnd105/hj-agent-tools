//! Jira Cloud. Search uses v3's `search/jql`. Detail reads v2 rendered fields
//! and comments so image references can be resolved to the issue's attachments.

use crate::http::{Http, Method, Refused, Request, basic_auth, query};
use crate::ticket_body::JiraDocument;
use crate::time::epoch_seconds;
use anyhow::{Context, Result, bail};
use hj_desk_core::config::SummaryRules;
use hj_desk_core::feed::{RECENT_TICKET_LIMIT, RecentTicketScope, TicketCommentEntry};
use hj_desk_core::ticket::{ATTACHMENT_LIMIT, Attachment, Comment, Status, StatusCategory, Ticket, TicketKey, TicketProvider, Transition};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};

pub const DEFAULT_SPRINT_FIELD: &str = "customfield_10020";
/// Maximum number of already-selected issues inspected for recent comments.
pub const RECENT_ISSUE_LIMIT: usize = 8;
/// The most tickets one search returns, so a broad query cannot stall the desk.
const SEARCH_CAP: usize = 300;
const PAGE: usize = 100;

pub struct Jira {
    http: Arc<dyn Http>,
    host: String,
    auth: String,
    sprint_field: String,
    account_id: Mutex<Option<String>>,
}

/// Who an email and token sign in as on a site. This is the check a new token must pass before it is kept.
pub fn whoami(http: &dyn Http, host: &str, email: &str, token: &str) -> Result<String> {
    let url = format!("{}/rest/api/3/myself", host.trim().trim_end_matches('/'));
    let me = http.send(&Request::new(Method::Get, url).header("Authorization", basic_auth(email, token)))?;
    Ok(me["displayName"].as_str().or(me["emailAddress"].as_str()).context("Jira /myself names nobody")?.to_owned())
}

impl Jira {
    pub fn new(http: Arc<dyn Http>, host: &str, email: &str, token: &str, sprint_field: Option<&str>) -> Self {
        Self {
            http,
            host: host.trim().trim_end_matches('/').to_owned(),
            auth: basic_auth(email, token),
            sprint_field: sprint_field.unwrap_or(DEFAULT_SPRINT_FIELD).to_owned(),
            account_id: Mutex::new(None),
        }
    }

    fn request(&self, method: Method, path: &str) -> Request {
        Request::new(method, format!("{}{path}", self.host)).header("Authorization", self.auth.clone())
    }

    fn fields(&self, with_description: bool) -> Vec<String> {
        let mut fields: Vec<String> = ["summary", "status", "issuetype", "priority", "assignee", "updated", "comment"].map(String::from).into();
        if with_description {
            fields.extend(["description".into(), "attachment".into()]);
        }
        fields.push(self.sprint_field.clone());
        fields
    }

    fn detail_issue(&self, key: &TicketKey) -> Result<Value> {
        let path = format!("/rest/api/2/issue/{key}?fields={}&expand=renderedFields", query(&self.fields(true).join(",")));
        self.http.send(&self.request(Method::Get, &path))
    }

    fn comment_rows(&self, key: &TicketKey) -> Result<Vec<Value>> {
        let mut comments = Vec::new();
        loop {
            let path = format!("/rest/api/2/issue/{key}/comment?startAt={}&maxResults={PAGE}&expand=renderedBody", comments.len());
            let mut page = self.http.send(&self.request(Method::Get, &path))?;
            let total = page["total"].as_u64().unwrap_or(0) as usize;
            let batch = page["comments"].as_array_mut().into_iter().flatten();
            let before = comments.len();
            comments.extend(batch.map(Value::take));
            if comments.len() == before || comments.len() >= total {
                return Ok(comments);
            }
        }
    }

    fn account_id(&self) -> Result<String> {
        if let Some(id) = self.account_id.lock().unwrap().clone() {
            return Ok(id);
        }
        let me = self.http.send(&self.request(Method::Get, "/rest/api/3/myself"))?;
        let id = me["accountId"].as_str().context("Jira /myself has no accountId")?.to_owned();
        *self.account_id.lock().unwrap() = Some(id.clone());
        Ok(id)
    }
}

impl TicketProvider for Jira {
    fn id(&self) -> &str {
        "jira"
    }

    fn search_has_description(&self) -> bool {
        false
    }

    fn search_has_comment_count(&self) -> bool {
        true
    }

    fn search(&self, jql: &str) -> Result<Vec<Ticket>> {
        let mut tickets = Vec::new();
        let mut token: Option<String> = None;
        loop {
            let mut body = json!({ "jql": jql, "fields": self.fields(false), "maxResults": PAGE.min(SEARCH_CAP - tickets.len()) });
            if let Some(token) = &token {
                body["nextPageToken"] = json!(token);
            }
            let page = self.http.send(&self.request(Method::Post, "/rest/api/3/search/jql").json(body))?;
            let issues = page["issues"].as_array().map(Vec::as_slice).unwrap_or_default();
            for issue in issues {
                tickets.push(parse_issue(issue, &self.host, &self.sprint_field)?);
            }
            token = page["nextPageToken"].as_str().map(str::to_owned);
            if issues.is_empty() || page["isLast"].as_bool().unwrap_or(true) || token.is_none() || tickets.len() >= SEARCH_CAP {
                break;
            }
        }
        tickets.truncate(SEARCH_CAP);
        Ok(tickets)
    }

    fn ticket(&self, key: &TicketKey) -> Result<Ticket> {
        parse_issue(&self.detail_issue(key)?, &self.host, &self.sprint_field)
    }

    fn comments(&self, key: &TicketKey) -> Result<Vec<Comment>> {
        let rows = self.comment_rows(key)?;
        let files = if rows.iter().any(comment_may_link_attachment) {
            let path = format!("/rest/api/2/issue/{key}?fields=attachment");
            let issue = self.http.send(&self.request(Method::Get, &path))?;
            attachments(&issue["fields"]["attachment"], &self.host)
        } else {
            Vec::new()
        };
        let issue_url = format!("{}/browse/{key}", self.host);
        let mut document = JiraDocument::new(&self.host, &issue_url, &files);
        Ok(parse_comments(&rows, &mut document))
    }

    fn recent_summary_tickets(&self, rules: &SummaryRules, since: i64) -> Result<Vec<Ticket>> {
        let watcher = "watcher = currentUser()";
        let filter = match (rules.include_watched_tickets, rules.extra_jql()) {
            (true, Some(extra)) => format!("({watcher} OR ({extra}))"),
            (true, None) => watcher.into(),
            (false, Some(extra)) => format!("({extra})"),
            (false, None) => return Ok(Vec::new()),
        };
        let jql = format!("{filter} AND updated >= -{}d ORDER BY updated DESC", rules.days());
        let body = json!({"jql": jql, "fields": self.fields(false), "maxResults": RECENT_TICKET_LIMIT});
        // This POST is read-only search. Do not follow nextPageToken.
        let page = self.http.send(&self.request(Method::Post, "/rest/api/3/search/jql").json(body))?;
        let rows = page["issues"].as_array().context("Jira Summary search has no issues list")?;
        let tickets = rows.iter().take(RECENT_TICKET_LIMIT).map(|issue| parse_issue(issue, &self.host, &self.sprint_field)).collect::<Result<Vec<_>>>()?;
        Ok(tickets.into_iter().filter(|ticket| epoch_seconds(&ticket.updated).is_some_and(|at| at >= since)).collect())
    }

    fn recent_comments(&self, scope: &RecentTicketScope, since: i64, limit: usize) -> Result<Vec<TicketCommentEntry>> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let mut entries = Vec::new();
        for ticket in scope.candidates.iter().take(RECENT_ISSUE_LIMIT) {
            let path = format!("/rest/api/2/issue/{}/comment?orderBy=-created&maxResults=3", ticket.key);
            let page = self.http.send(&self.request(Method::Get, &path))?;
            let rows = page["comments"].as_array().map(Vec::as_slice).unwrap_or_default();
            let mut document = JiraDocument::new(&self.host, &ticket.url, &[]);
            for comment in parse_comments(&rows[..rows.len().min(3)], &mut document) {
                if let Some(at) = epoch_seconds(&comment.created).filter(|at| *at >= since) {
                    entries.push(TicketCommentEntry {
                        key: ticket.key.clone(),
                        ticket_title: ticket.title.clone(),
                        ticket_url: ticket.url.clone(),
                        comment,
                        at,
                    });
                }
            }
        }
        entries.sort_by_key(|entry| std::cmp::Reverse(entry.at));
        entries.truncate(limit);
        Ok(entries)
    }

    fn ticket_with_comments(&self, key: &TicketKey) -> Result<(Ticket, Vec<Comment>)> {
        let issue = self.detail_issue(key)?;
        let comments = self.comment_rows(key)?;
        parse_issue_with_comments(&issue, &comments, &self.host, &self.sprint_field)
    }

    fn attachment(&self, file: &Attachment) -> Result<Vec<u8>> {
        if file.size.is_some_and(|size| size > ATTACHMENT_LIMIT) {
            bail!("Attachment exceeds the download limit");
        }
        let id = file.id.as_deref().filter(|id| attachment_id(id)).context("Jira attachment is unavailable")?;
        let path = format!("/rest/api/2/attachment/content/{id}?redirect=false");
        self.http.get_bytes(&self.request(Method::Get, &path), ATTACHMENT_LIMIT)
    }

    fn add_comment(&self, key: &TicketKey, body: &str) -> Result<()> {
        let path = format!("/rest/api/2/issue/{key}/comment");
        self.http.send(&self.request(Method::Post, &path).json(json!({ "body": body }))).map(drop)
    }

    fn transitions(&self, key: &TicketKey) -> Result<Vec<Transition>> {
        let path = format!("/rest/api/3/issue/{key}/transitions");
        Ok(parse_transitions(&self.http.send(&self.request(Method::Get, &path))?))
    }

    fn transition(&self, key: &TicketKey, transition_id: &str) -> Result<()> {
        let path = format!("/rest/api/3/issue/{key}/transitions");
        self.http.send(&self.request(Method::Post, &path).json(json!({ "transition": { "id": transition_id } }))).map(drop)
    }

    fn assign_to_me(&self, key: &TicketKey) -> Result<()> {
        let account_id = self.account_id()?;
        let path = format!("/rest/api/3/issue/{key}/assignee");
        self.http.send(&self.request(Method::Put, &path).json(json!({ "accountId": account_id }))).map(drop)
    }

    fn statuses(&self, project: &str) -> Result<Vec<Status>> {
        let path = format!("/rest/api/3/project/{}/statuses", query(project));
        match self.http.send(&self.request(Method::Get, &path)) {
            Ok(page) => Ok(parse_project_statuses(&page)),
            // Jira answers 404 both for a key the site lacks and for one this account may not see.
            Err(err) if err.downcast_ref::<Refused>().is_some_and(|refused| refused.status == 404) => {
                bail!("{} has no project {project}, or this account cannot see it", self.host.trim_start_matches("https://"))
            }
            Err(err) => Err(err),
        }
    }
}

fn category(key: &str) -> StatusCategory {
    match key {
        "indeterminate" => StatusCategory::InProgress,
        "done" => StatusCategory::Done,
        _ => StatusCategory::Todo,
    }
}

fn parse_status(status: &Value) -> Status {
    Status { name: text(&status["name"]), category: category(status["statusCategory"]["key"].as_str().unwrap_or("new")) }
}

fn text(value: &Value) -> String {
    value.as_str().unwrap_or_default().to_owned()
}

fn some_text(value: &Value) -> Option<String> {
    value.as_str().filter(|s| !s.is_empty()).map(str::to_owned)
}

/// The active sprint's name, else the last one listed.
fn sprint_name(field: &Value) -> Option<String> {
    let sprints = field.as_array()?;
    let active = sprints.iter().find(|s| s["state"].as_str().is_some_and(|state| state.eq_ignore_ascii_case("active")));
    some_text(&active.or(sprints.last())?["name"])
}

pub fn parse_issue(issue: &Value, host: &str, sprint_field: &str) -> Result<Ticket> {
    parse_issue_with_comments(issue, &[], host, sprint_field).map(|(ticket, _)| ticket)
}

fn parse_issue_with_comments(issue: &Value, rows: &[Value], host: &str, sprint_field: &str) -> Result<(Ticket, Vec<Comment>)> {
    let key_text = issue["key"].as_str().context("Jira issue without a key")?;
    let key = TicketKey::parse(key_text).with_context(|| format!("Jira returned an odd key {key_text:?}"))?;
    let fields = &issue["fields"];
    let url = format!("{host}/browse/{key}");
    let files = attachments(&fields["attachment"], host);
    let mut document = JiraDocument::new(host, &url, &files);
    let mut description = document.body(issue["renderedFields"]["description"].as_str(), fields["description"].as_str().unwrap_or_default());
    let comments = parse_comments(rows, &mut document);
    description.blocks.extend(document.unreferenced());
    Ok((
        Ticket {
            url,
            key,
            source: None,
            title: text(&fields["summary"]),
            status: parse_status(&fields["status"]),
            sprint: sprint_name(&fields[sprint_field]),
            kind: text(&fields["issuetype"]["name"]),
            priority: some_text(&fields["priority"]["name"]),
            assignee: some_text(&fields["assignee"]["displayName"]),
            updated: text(&fields["updated"]),
            description,
            comment_count: fields["comment"]["total"].as_u64().unwrap_or(0) as u32,
        },
        comments,
    ))
}

fn comment_may_link_attachment(row: &Value) -> bool {
    if let Some(html) = row["renderedBody"].as_str() {
        ["<img", "data-attachment-id", "/secure/attachment/", "/attachment/content/"].iter().any(|pattern| html.contains(pattern))
    } else {
        row["body"].as_str().is_some_and(|wiki| wiki.bytes().filter(|byte| *byte == b'!').take(2).count() == 2)
    }
}

fn attachment_id(id: &str) -> bool {
    !id.is_empty() && id.bytes().all(|byte| byte.is_ascii_digit())
}

fn attachments(field: &Value, host: &str) -> Vec<Attachment> {
    field
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|row| {
            let id = row["id"].as_str().map(str::to_owned).or_else(|| row["id"].as_u64().map(|id| id.to_string()))?;
            if !attachment_id(&id) {
                return None;
            }
            let name = some_text(&row["filename"]).unwrap_or_else(|| format!("Attachment {id}"));
            let browser_url = Some(format!("{host}/secure/attachment/{id}/{}", query(&name)));
            Some(Attachment { id: Some(id), name, mime: text(&row["mimeType"]), size: row["size"].as_u64(), browser_url })
        })
        .collect()
}

fn parse_comments(rows: &[Value], document: &mut JiraDocument<'_>) -> Vec<Comment> {
    rows.iter()
        .map(|row| Comment {
            id: text(&row["id"]),
            author: text(&row["author"]["displayName"]),
            created: text(&row["created"]),
            body: document.body(row["renderedBody"].as_str(), row["body"].as_str().unwrap_or_default()),
        })
        .collect()
}

/// Jira lists a project's statuses once per issue type and in no workflow
/// order: each name is kept once, to do first and done last.
pub fn parse_project_statuses(page: &Value) -> Vec<Status> {
    let mut statuses: Vec<Status> = Vec::new();
    for kind in page.as_array().map(Vec::as_slice).unwrap_or_default() {
        for status in kind["statuses"].as_array().map(Vec::as_slice).unwrap_or_default() {
            let status = parse_status(status);
            if !statuses.iter().any(|seen| seen.name == status.name) {
                statuses.push(status);
            }
        }
    }
    statuses.sort_by_key(|status| status.category);
    statuses
}

pub fn parse_transitions(page: &Value) -> Vec<Transition> {
    let transitions = page["transitions"].as_array().map(Vec::as_slice).unwrap_or_default();
    transitions.iter().map(|t| Transition { id: text(&t["id"]), name: text(&t["name"]), to: parse_status(&t["to"]) }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::testing::Fake;

    const HOST: &str = "https://acme.atlassian.net";

    fn jira(fake: &Arc<Fake>) -> Jira {
        Jira::new(fake.clone(), "https://acme.atlassian.net/", "me@acme.com", "tok", None)
    }

    fn key(text: &str) -> TicketKey {
        TicketKey::parse(text).unwrap()
    }

    // Shape taken from a live `GET /rest/api/3/search/jql` response on a public Jira Cloud site.
    fn search_page(keys: &[&str], next: Option<&str>) -> Value {
        let issues: Vec<Value> = keys
            .iter()
            .map(|k| {
                json!({
                    "expand": "renderedFields,names,schema,operations,editmeta,changelog,versionedRepresentations",
                    "id": "349673",
                    "self": "https://acme.atlassian.net/rest/api/3/issue/349673",
                    "key": k,
                    "fields": {
                        "summary": format!("Summary of {k}"),
                        "issuetype": { "id": "1", "name": "Bug", "subtask": false, "hierarchyLevel": 0 },
                        "comment": { "self": "x", "maxResults": 1, "total": 3, "startAt": 0, "comments": [] },
                        "assignee": { "accountId": "abc", "displayName": "Kim Hoe" },
                        "priority": { "id": "3", "name": "Major" },
                        "updated": "2026-11-30T10:20:30.000+0900",
                        "status": { "name": "진행 중", "statusCategory": { "id": 4, "key": "indeterminate", "name": "In Progress" } },
                        "customfield_10020": [
                            { "id": 11, "name": "Sprint 11", "state": "closed", "boardId": 2 },
                            { "id": 12, "name": "Sprint 12", "state": "active", "boardId": 2 },
                            { "id": 13, "name": "Sprint 13", "state": "future", "boardId": 2 }
                        ]
                    }
                })
            })
            .collect();
        match next {
            Some(token) => json!({ "issues": issues, "nextPageToken": token, "isLast": false }),
            None => json!({ "issues": issues, "isLast": true }),
        }
    }

    #[test]
    fn summary_discovery_combines_watched_and_extra_jql_in_one_bounded_read() {
        let fake = Arc::new(Fake::new([search_page(&["ABC-149"; RECENT_TICKET_LIMIT + 1], Some("do-not-follow"))]));
        let jira = jira(&fake);
        assert!(jira.recent_summary_tickets(&SummaryRules::default(), 0).unwrap().is_empty());
        assert!(fake.calls().is_empty());
        let rules = SummaryRules { include_watched_tickets: true, days: 7, extra_jql: Some(" project = ABC ".into()), ..SummaryRules::default() };
        let rows = jira.recent_summary_tickets(&rules, 0).unwrap();
        assert_eq!(rows.len(), RECENT_TICKET_LIMIT);
        assert_eq!(rows[0].key.as_str(), "ABC-149");
        let calls = fake.calls();
        assert_eq!(calls.len(), 1);
        assert_eq!((calls[0].0, calls[0].1.as_str()), (Method::Post, "https://acme.atlassian.net/rest/api/3/search/jql"));
        let body = calls[0].2.as_ref().unwrap();
        assert_eq!(body["jql"], "(watcher = currentUser() OR (project = ABC)) AND updated >= -7d ORDER BY updated DESC");
        assert_eq!(body["maxResults"], RECENT_TICKET_LIMIT);
        assert!(body.get("nextPageToken").is_none());
    }

    #[test]
    fn recent_comments_are_bounded_filtered_and_never_paginated() {
        let candidates = (1..=10)
            .map(|n| {
                let page = search_page(&[&format!("A-{n}")], None);
                parse_issue(&page["issues"][0], HOST, DEFAULT_SPRINT_FIELD).unwrap()
            })
            .collect();
        let scope = RecentTicketScope { projects: vec![], candidates, ..Default::default() };
        let response = json!({"total": 99, "comments": [
            {"id":"new", "created":"1970-01-01T00:00:12Z", "author":{"displayName":"Kim"}, "body":"hello"},
            {"id":"edge", "created":"1970-01-01T00:00:10Z", "body":"boundary"},
            {"id":"old", "created":"1970-01-01T00:00:09Z", "body":"old"},
            {"id":"extra", "created":"1970-01-01T00:00:15Z", "body":"extra"}
        ]});
        let fake = Arc::new(Fake::new(std::iter::repeat_n(response, RECENT_ISSUE_LIMIT)));
        let entries = jira(&fake).recent_comments(&scope, 10, 3).unwrap();
        assert_eq!(entries.len(), 3);
        assert!(entries.iter().all(|e| e.at == 12 && e.comment.id == "new"));
        assert_eq!(entries[0].ticket_title, "Summary of A-1");
        assert_eq!(entries[0].ticket_url, format!("{HOST}/browse/A-1"));
        let calls = fake.calls();
        assert_eq!(calls.len(), RECENT_ISSUE_LIMIT);
        for (i, (method, url, body)) in calls.iter().enumerate() {
            assert_eq!(*method, Method::Get);
            assert_eq!(*url, format!("{HOST}/rest/api/2/issue/A-{}/comment?orderBy=-created&maxResults=3", i + 1));
            assert!(body.is_none());
        }
        let empty = Arc::new(Fake::default());
        assert!(jira(&empty).recent_comments(&scope, 10, 0).unwrap().is_empty());
        assert!(empty.calls().is_empty());
        let fake = Arc::new(Fake::new([json!({"comments":[
            {"id":"bad", "created":"bad"}, {"id":"edge", "created":"1970-01-01T00:00:10Z"},
            {"id":"old", "created":"1970-01-01T00:00:09Z"}
        ]})]));
        let one = RecentTicketScope { candidates: vec![scope.candidates[0].clone()], ..Default::default() };
        let entries = jira(&fake).recent_comments(&one, 10, 10).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].comment.id, "edge");
    }

    #[test]
    fn parses_a_search_issue() {
        let ticket = parse_issue(&search_page(&["ABC-134"], None)["issues"][0], HOST, DEFAULT_SPRINT_FIELD).unwrap();
        assert_eq!(ticket.key.as_str(), "ABC-134");
        assert_eq!(ticket.status, Status { name: "진행 중".into(), category: StatusCategory::InProgress });
        assert_eq!(ticket.sprint.as_deref(), Some("Sprint 12"));
        assert_eq!((ticket.kind.as_str(), ticket.priority.as_deref(), ticket.assignee.as_deref()), ("Bug", Some("Major"), Some("Kim Hoe")));
        assert_eq!(ticket.url, "https://acme.atlassian.net/browse/ABC-134");
        assert_eq!(ticket.updated, "2026-11-30T10:20:30.000+0900");
        assert_eq!(ticket.comment_count, 3);
    }

    #[test]
    fn sprint_falls_back_to_the_last_one_and_categories_map() {
        assert_eq!(sprint_name(&json!([{ "name": "A", "state": "closed" }, { "name": "B", "state": "closed" }])).as_deref(), Some("B"));
        assert_eq!(sprint_name(&Value::Null), None);
        assert_eq!(category("new"), StatusCategory::Todo);
        assert_eq!(category("done"), StatusCategory::Done);
        let bare = parse_issue(
            &json!({ "key": "A-1", "fields": { "summary": "s", "status": { "name": "Open" }, "assignee": null, "priority": null } }),
            HOST,
            DEFAULT_SPRINT_FIELD,
        )
        .unwrap();
        assert_eq!((bare.assignee, bare.priority, bare.status.category), (None, None, StatusCategory::Todo));
    }

    #[test]
    fn search_posts_jql_and_follows_the_page_token() {
        let fake = Arc::new(Fake::new([search_page(&["A-1", "A-2"], Some("tok2")), search_page(&["A-3"], None)]));
        let tickets = jira(&fake).search("project = A").unwrap();
        assert_eq!(tickets.len(), 3);
        let calls = fake.calls();
        assert_eq!(calls.len(), 2);
        assert_eq!((calls[0].0, calls[0].1.as_str()), (Method::Post, "https://acme.atlassian.net/rest/api/3/search/jql"));
        let first = calls[0].2.clone().unwrap();
        assert_eq!(first["jql"], "project = A");
        assert_eq!(first["maxResults"], 100);
        assert!(first.get("nextPageToken").is_none());
        assert_eq!(first["fields"], json!(["summary", "status", "issuetype", "priority", "assignee", "updated", "comment", "customfield_10020"]));
        assert_eq!(calls[1].2.as_ref().unwrap()["nextPageToken"], "tok2");
        assert_eq!(fake.header(0, "Authorization").as_deref(), Some("Basic bWVAYWNtZS5jb206dG9r"));
    }

    #[test]
    fn search_stops_at_the_cap() {
        let full: Vec<String> = (1..=100).map(|n| format!("A-{n}")).collect();
        let keys: Vec<&str> = full.iter().map(String::as_str).collect();
        let fake = Arc::new(Fake::new((0..5).map(|_| search_page(&keys, Some("more")))));
        assert_eq!(jira(&fake).search("x").unwrap().len(), SEARCH_CAP);
        assert_eq!(fake.calls().len(), 3);
    }

    #[test]
    fn ticket_reads_v2_with_description() {
        let mut issue = search_page(&["A-7"], None)["issues"][0].clone();
        issue["fields"]["description"] = json!("h3. Summary\n\nPlain text, not ADF.");
        let fake = Arc::new(Fake::new([issue]));
        let ticket = jira(&fake).ticket(&key("A-7")).unwrap();
        assert_eq!(ticket.description.plain_text(), "h3. Summary\n\nPlain text, not ADF.");
        let calls = fake.calls();
        assert_eq!(calls[0].0, Method::Get);
        assert_eq!(
            calls[0].1,
            "https://acme.atlassian.net/rest/api/2/issue/A-7?fields=summary%2Cstatus%2Cissuetype%2Cpriority%2Cassignee%2Cupdated%2Ccomment%2Cdescription%2Cattachment%2Ccustomfield_10020&expand=renderedFields"
        );
    }

    #[test]
    fn ticket_document_requests_rendered_fields_and_attachment_metadata() {
        let issue = search_page(&["ABC-1"], None)["issues"][0].clone();
        let http = Arc::new(Fake::new([issue]));
        jira(&http).ticket(&key("ABC-1")).unwrap();
        let calls = http.calls();
        assert_eq!(calls[0].0, Method::Get);
        assert!(calls[0].1.contains("expand=renderedFields"));
        assert!(calls[0].1.contains("%2Cattachment%2C"));
    }

    #[test]
    fn parse_issue_preserves_table_attachment_identity() {
        use hj_desk_core::ticket::BodyBlock;

        let mut issue = search_page(&["ABC-1"], None)["issues"][0].clone();
        issue["fields"]["attachment"] = json!([
            {"id": "73", "filename": "shot.png", "mimeType": "image/png", "size": 500},
            {"id": "74", "filename": "second.png", "mimeType": "image/png", "size": 600}
        ]);
        issue["renderedFields"]["description"] = json!(
            r#"<p>Before</p><table><tr><td><img src="/secure/attachment/73/shot.png"></td><td><blockquote><ul><li><img src="/secure/attachment/74/second.png"></li></ul></blockquote></td></tr></table><p>After</p>"#
        );
        let ticket = parse_issue(&issue, HOST, DEFAULT_SPRINT_FIELD).unwrap();
        let blocks = &ticket.description.blocks;
        assert!(
            matches!(&blocks[..], [BodyBlock::Paragraph { .. }, BodyBlock::Table { .. }, BodyBlock::Image { file: first }, BodyBlock::Image { file: second }, BodyBlock::Paragraph { .. }] if first.id.as_deref() == Some("73") && second.id.as_deref() == Some("74")),
            "{blocks:#?}"
        );
    }

    #[test]
    fn parse_issue_preserves_unrelated_link_with_attachment_basename() {
        use hj_desk_core::ticket::{BodyBlock, BodySpan};

        let mut issue = search_page(&["ABC-1"], None)["issues"][0].clone();
        issue["fields"]["attachment"] = json!([{"id": "73", "filename": "shot.png", "mimeType": "image/png", "size": 500}]);
        issue["renderedFields"]["description"] = json!(r#"<p><a href="https://example.org/docs/shot.png">Design reference</a></p>"#);
        let ticket = parse_issue(&issue, HOST, DEFAULT_SPRINT_FIELD).unwrap();
        let blocks = &ticket.description.blocks;
        assert!(
            matches!(&blocks[..], [BodyBlock::Paragraph { spans }, BodyBlock::Attachment { file }] if matches!(&spans[..], [BodySpan::Link { url, label }] if url == "https://example.org/docs/shot.png" && matches!(&label[..], [BodySpan::Text { text }] if text == "Design reference")) && file.id.as_deref() == Some("73")),
            "{blocks:#?}"
        );
    }

    #[test]
    fn parse_issue_only_resolves_links_on_jira_attachment_paths() {
        use hj_desk_core::ticket::{BodyBlock, BodySpan};

        let mut issue = search_page(&["ABC-1"], None)["issues"][0].clone();
        issue["fields"]["attachment"] = json!([{"id": "73", "filename": "shot.png", "mimeType": "image/png", "size": 500}]);
        issue["renderedFields"]["description"] = json!(
            r#"<p><a href="https://example.org/secure/attachment/73/shot.png">External</a></p><p><a href="/docs/shot.png">Docs</a></p><p><a href="/rest/api/2/other/attachment/content/73">Other</a></p><p><a href="/secure/attachment/73/shot.png">Jira file</a></p>"#
        );
        let ticket = parse_issue(&issue, HOST, DEFAULT_SPRINT_FIELD).unwrap();
        let blocks = &ticket.description.blocks;
        assert!(
            matches!(&blocks[..], [BodyBlock::Paragraph { spans: a }, BodyBlock::Paragraph { spans: b }, BodyBlock::Paragraph { spans: c }, BodyBlock::Attachment { file }] if matches!(&a[..], [BodySpan::Link { url, .. }] if url == "https://example.org/secure/attachment/73/shot.png") && matches!(&b[..], [BodySpan::Link { url, .. }] if url == "https://acme.atlassian.net/docs/shot.png") && matches!(&c[..], [BodySpan::Link { url, .. }] if url == "https://acme.atlassian.net/rest/api/2/other/attachment/content/73") && file.id.as_deref() == Some("73")),
            "{blocks:#?}"
        );
    }

    #[test]
    fn renders_jira_documents_and_downloads_only_a_known_small_image() {
        use hj_desk_core::ticket::BodyBlock;

        let mut issue = search_page(&["ABC-1"], None)["issues"][0].clone();
        issue["fields"]["description"] = json!("Fallback wiki");
        issue["fields"]["attachment"] = json!([
            {"id": "73", "filename": "overview.png", "mimeType": "image/png", "size": 500},
            {"id": "74", "filename": "detail.png", "mimeType": "image/png", "size": 25 * 1024 * 1024},
        ]);
        issue["renderedFields"]["description"] = json!(
            r#"<h3>Review</h3><ul><li>Check view</li></ul><pre><code>cargo test &amp;&amp; echo ok</code></pre><p>First<img src="/secure/thumbnail/73/overview.png?token=hidden" alt="overview.png">Last</p>"#
        );
        let comments = json!({"total": 1, "comments": [{
            "id": "3", "author": {"displayName": "QA"}, "renderedBody": "<p><img data-attachment-id='74' alt='detail.png'></p><p><img alt='missing.png'></p>"
        }]});
        let fake = Arc::new(Fake::new([issue, comments]).with_files([vec![3, 2, 1]]));
        let jira = jira(&fake);
        let (ticket, comments) = jira.ticket_with_comments(&key("ABC-1")).unwrap();
        let blocks = &ticket.description.blocks;
        assert!(matches!(&blocks[0], BodyBlock::Heading { level: 3, .. }));
        assert!(matches!(&blocks[1], BodyBlock::List { start: None, items } if items.len() == 1));
        assert!(matches!(&blocks[2], BodyBlock::Code { text } if text == "cargo test && echo ok"));
        assert_eq!(ticket.description.plain_text(), "Review\n\n- Check view\n\ncargo test && echo ok\n\nFirst\n\n[Attachment: overview.png]\n\nLast");
        let BodyBlock::Image { file: small } = &blocks[4] else { panic!("expected the inline image") };
        assert_eq!(small.id.as_deref(), Some("73"));
        assert_eq!(small.browser_url.as_deref(), Some("https://acme.atlassian.net/secure/attachment/73/overview.png"));
        assert!(!serde_json::to_string(&ticket).unwrap().contains("hidden"));
        assert!(fake.calls()[1].1.ends_with("&expand=renderedBody"));
        assert_eq!(jira.attachment(small).unwrap(), [3, 2, 1]);
        assert_eq!(fake.calls()[2], (Method::Get, "https://acme.atlassian.net/rest/api/2/attachment/content/73?redirect=false".into(), None));
        assert_eq!(fake.header(2, "Authorization").as_deref(), Some("Basic bWVAYWNtZS5jb206dG9r"));

        let BodyBlock::Image { file: big } = &comments[0].body.blocks[0] else { panic!("expected comment image") };
        assert_eq!(big.id.as_deref(), Some("74"));
        let BodyBlock::Image { file: missing } = &comments[0].body.blocks[1] else { panic!("expected missing file reference") };
        assert_eq!(missing.name, "missing.png");
        for file in [big, missing] {
            assert!(!file.can_preview());
            assert!(jira.attachment(file).is_err());
        }
        assert_eq!(fake.calls().len(), 3);
    }

    // Shape taken from a live `GET /rest/api/2/issue/{key}/comment` response.
    #[test]
    fn comments_page_through_v2() {
        let comment = |id: &str| json!({ "id": id, "author": { "accountId": "5c1", "displayName": "Bartłomiej" }, "body": "Any news?\n\nCheers", "created": "2021-06-07T02:01:07.003-0500", "updated": "2021-06-07T02:01:07.003-0500" });
        let fake = Arc::new(Fake::new([
            json!({ "startAt": 0, "maxResults": 2, "total": 3, "comments": [comment("1"), comment("2")] }),
            json!({ "startAt": 2, "maxResults": 2, "total": 3, "comments": [comment("3")] }),
        ]));
        let comments = jira(&fake).comments(&key("A-1")).unwrap();
        assert_eq!(comments.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(), ["1", "2", "3"]);
        assert_eq!(
            comments[0],
            Comment { id: "1".into(), author: "Bartłomiej".into(), created: "2021-06-07T02:01:07.003-0500".into(), body: "Any news?\n\nCheers".into() }
        );
        let urls: Vec<String> = fake.calls().into_iter().map(|c| c.1).collect();
        assert_eq!(
            urls,
            [
                "https://acme.atlassian.net/rest/api/2/issue/A-1/comment?startAt=0&maxResults=100&expand=renderedBody",
                "https://acme.atlassian.net/rest/api/2/issue/A-1/comment?startAt=2&maxResults=100&expand=renderedBody"
            ]
        );
    }

    #[test]
    fn add_comment_posts_plain_body_to_v2() {
        let fake = Arc::new(Fake::default());
        jira(&fake).add_comment(&key("A-1"), "배포했습니다").unwrap();
        assert_eq!(
            fake.calls(),
            [(Method::Post, "https://acme.atlassian.net/rest/api/2/issue/A-1/comment".to_owned(), Some(json!({ "body": "배포했습니다" })))]
        );
    }

    #[test]
    fn transitions_parse_and_post_the_id() {
        let page = json!({ "expand": "transitions", "transitions": [
            { "id": "21", "name": "Start", "hasScreen": false, "to": { "name": "진행 중", "id": "3", "statusCategory": { "key": "indeterminate" } } },
            { "id": "31", "name": "Done", "to": { "name": "완료", "statusCategory": { "key": "done" } } }
        ] });
        let fake = Arc::new(Fake::new([page]));
        let provider = jira(&fake);
        assert!(provider.transition_to(&key("A-1"), "완료").unwrap());
        let calls = fake.calls();
        assert_eq!((calls[0].0, calls[0].1.as_str()), (Method::Get, "https://acme.atlassian.net/rest/api/3/issue/A-1/transitions"));
        assert_eq!(
            calls[1],
            (Method::Post, "https://acme.atlassian.net/rest/api/3/issue/A-1/transitions".to_owned(), Some(json!({ "transition": { "id": "31" } })))
        );
    }

    #[test]
    fn parses_transition_targets() {
        let page = json!({ "transitions": [{ "id": "21", "name": "Start", "to": { "name": "진행 중", "statusCategory": { "key": "indeterminate" } } }] });
        assert_eq!(
            parse_transitions(&page),
            [Transition { id: "21".into(), name: "Start".into(), to: Status { name: "진행 중".into(), category: StatusCategory::InProgress } }]
        );
    }

    #[test]
    fn a_project_the_site_lacks_is_named_instead_of_the_404() {
        let fake = Arc::new(Fake::of([crate::http::parse_response("GET u", 404, r#"{"errorMessages":["No project could be found with key 'OPS'."]}"#)]));
        let err = jira(&fake).statuses("OPS").unwrap_err().to_string();
        assert_eq!(err, "acme.atlassian.net has no project OPS, or this account cannot see it");
        let fake = Arc::new(Fake::of([crate::http::parse_response("GET u", 403, "no")]));
        assert_eq!(jira(&fake).statuses("OPS").unwrap_err().to_string(), "GET u returned 403: no");
    }

    #[test]
    fn a_project_lists_each_status_once_in_workflow_order() {
        let status = |name: &str, key: &str| json!({ "name": name, "statusCategory": { "key": key } });
        let page = json!([
            { "name": "Task", "statuses": [status("진행 중", "indeterminate"), status("개발 완료", "indeterminate"), status("완료", "done"), status("할 일", "new")] },
            { "name": "QA", "statuses": [status("진행 중", "indeterminate"), status("보류", "new")] },
        ]);
        let fake = Arc::new(Fake::new([page]));
        let names: Vec<String> = jira(&fake).statuses("ABC").unwrap().into_iter().map(|status| status.name).collect();
        assert_eq!(names, ["할 일", "보류", "진행 중", "개발 완료", "완료"]);
        assert_eq!(fake.calls()[0].1, "https://acme.atlassian.net/rest/api/3/project/ABC/statuses");
    }

    #[test]
    fn assign_to_me_looks_up_the_account_once() {
        let fake = Arc::new(Fake::new([json!({ "accountId": "557058:abc", "displayName": "Me" })]));
        let provider = jira(&fake);
        provider.assign_to_me(&key("A-1")).unwrap();
        provider.assign_to_me(&key("A-2")).unwrap();
        let calls = fake.calls();
        assert_eq!(calls.len(), 3);
        assert_eq!((calls[0].0, calls[0].1.as_str()), (Method::Get, "https://acme.atlassian.net/rest/api/3/myself"));
        assert_eq!(calls[2], (Method::Put, "https://acme.atlassian.net/rest/api/3/issue/A-2/assignee".to_owned(), Some(json!({ "accountId": "557058:abc" }))));
    }
}
