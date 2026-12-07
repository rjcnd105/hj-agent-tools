//! Jira Cloud. Search uses v3's `search/jql`. Detail reads v2 rendered fields
//! and comments so image references can be resolved to the issue's attachments.

use crate::http::{Http, Method, Refused, Request, basic_auth, query};
use crate::ticket_body::JiraDocument;
use crate::time::epoch_seconds;
use anyhow::{Context, Result, bail, ensure};
use hj_desk_core::config::SummaryRules;
use hj_desk_core::feed::{RECENT_TICKET_LIMIT, RecentTicketScope, TicketCommentEntry};
use hj_desk_core::ticket::{
    ATTACHMENT_LIMIT, Attachment, COMMENT_ATTACHMENT_COUNT, Comment, CommentExtras, MentionUser, Status, StatusCategory, Ticket, TicketKey, TicketParent,
    TicketProvider, Transition, comment_attachment,
};
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    fs::File,
    io::Read,
    path::PathBuf,
    sync::{Arc, OnceLock},
};

pub const DEFAULT_SPRINT_FIELD: &str = "customfield_10020";
/// Maximum number of already-selected issues inspected for recent comments.
pub const RECENT_ISSUE_LIMIT: usize = 8;
/// The most tickets one search returns, so a broad query cannot stall the desk.
const SEARCH_CAP: usize = 300;
const PAGE: usize = 100;
const MENTION_LIMIT: usize = 10;

pub struct Jira {
    http: Arc<dyn Http>,
    host: String,
    auth: String,
    sprint_field: String,
    account_id: OnceLock<String>,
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
            account_id: OnceLock::new(),
        }
    }

    fn request(&self, method: Method, path: &str) -> Request {
        Request::new(method, format!("{}{path}", self.host)).header("Authorization", self.auth.clone())
    }

    fn fields(&self, with_description: bool) -> Vec<String> {
        let mut fields: Vec<String> = ["summary", "status", "issuetype", "priority", "assignee", "updated", "comment", "parent"].map(String::from).into();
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

    fn resolve_account_id(&self) -> Result<&str> {
        if let Some(id) = self.cached_account_id() {
            return Ok(id);
        }
        let me = self.http.send(&self.request(Method::Get, "/rest/api/3/myself"))?;
        let id = me["accountId"].as_str().context("Jira /myself has no accountId")?;
        Ok(self.account_id.get_or_init(|| id.to_owned()))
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
        let issue_url = browse_url(&self.host, key);
        let mut document = JiraDocument::new(&self.host, &issue_url, &files);
        Ok(parse_comments(&rows, &mut document))
    }

    fn recent_summary_tickets(&self, rules: &SummaryRules, projects: &[String], since: i64) -> Result<Vec<Ticket>> {
        let keys = projects.iter().map(|project| json!(project).to_string()).collect::<Vec<_>>().join(", ");
        let scoped = |rule: &str| if projects.is_empty() { rule.to_owned() } else { format!("({rule} AND project in ({keys}))") };
        let mut clauses = Vec::new();
        if rules.include_assigned_tickets {
            clauses.push(scoped("assignee = currentUser()"));
        }
        if rules.include_watched_tickets {
            clauses.push(scoped("watcher = currentUser()"));
        }
        if let Some(extra) = rules.extra_jql() {
            clauses.push(format!("({extra})"));
        }
        if clauses.is_empty() {
            return Ok(Vec::new());
        }
        let jql = format!("({}) AND updated >= -{}d ORDER BY updated DESC", clauses.join(" OR "), rules.days());
        let body = json!({"jql": jql, "fields": self.fields(false), "maxResults": RECENT_TICKET_LIMIT});
        // This POST is read-only search. Do not follow nextPageToken.
        let page = self.http.send(&self.request(Method::Post, "/rest/api/3/search/jql").json(body))?;
        let rows = page["issues"].as_array().context("Jira Summary search has no issues list")?;
        let tickets = rows.iter().take(RECENT_TICKET_LIMIT).map(|issue| parse_issue(issue, &self.host, &self.sprint_field)).collect::<Result<Vec<_>>>()?;
        Ok(tickets.into_iter().filter(|ticket| epoch_seconds(&ticket.updated).is_some_and(|at| at >= since)).collect())
    }

    fn cached_account_id(&self) -> Option<&str> {
        self.account_id.get().map(String::as_str)
    }

    fn account_id(&self) -> Option<&str> {
        self.resolve_account_id().ok()
    }

    fn recent_comments(&self, scope: &RecentTicketScope, since: i64, limit: usize) -> Result<Vec<TicketCommentEntry>> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let mut entries = Vec::new();
        let viewer = std::cell::OnceCell::new();
        for ticket in scope.candidates.iter().take(RECENT_ISSUE_LIMIT) {
            let path = format!("/rest/api/2/issue/{}/comment?orderBy=-created&maxResults=3&expand=renderedBody", ticket.key);
            let page = self.http.send(&self.request(Method::Get, &path))?;
            let rows = page["comments"].as_array().map(Vec::as_slice).unwrap_or_default();
            let mut document = JiraDocument::new(&self.host, &ticket.url, &[]);
            for comment in parse_comments(&rows[..rows.len().min(3)], &mut document) {
                let Some(at) = epoch_seconds(&comment.created).filter(|at| *at >= since) else { continue };
                if let Some(id) = comment.author_id.as_deref() {
                    match *viewer.get_or_init(|| scope.identity_lookup.resolve(self.cached_account_id(), || self.account_id())) {
                        Ok(Some(me)) if id == me => continue,
                        Err(_) => continue,
                        _ => {}
                    }
                }
                entries.push(TicketCommentEntry { key: ticket.key.clone(), ticket_title: ticket.title.clone(), ticket_url: ticket.url.clone(), comment, at });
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

    fn mention_candidates(&self, key: &TicketKey, input: &str) -> Result<Vec<MentionUser>> {
        let params = format!("query={}&maxResults={MENTION_LIMIT}", query(input));
        let path = format!("/rest/api/3/user/assignable/search?issueKey={key}&{params}");
        match self.http.send(&self.request(Method::Get, &path)) {
            Ok(value) => {
                let users = mention_users(&value)?;
                if !users.is_empty() {
                    return Ok(users);
                }
            }
            Err(err) if err.downcast_ref::<Refused>().is_some_and(|refused| refused.status == 404) => {}
            Err(err) => return Err(err),
        }
        let path = format!("/rest/api/3/user/search?{params}");
        mention_users(&self.http.send(&self.request(Method::Get, &path))?)
    }

    fn supports_comment_attachments(&self) -> bool {
        true
    }

    fn add_comment(&self, key: &TicketKey, body: &str) -> Result<()> {
        let path = format!("/rest/api/2/issue/{key}/comment");
        self.http.send(&self.request(Method::Post, &path).json(json!({ "body": body }))).map(drop)
    }

    fn add_comment_with_attachments(&self, key: &TicketKey, body: &str, paths: &[PathBuf]) -> Result<()> {
        if paths.is_empty() {
            return self.add_comment(key, body);
        }
        ensure!(paths.len() <= COMMENT_ATTACHMENT_COUNT, "Too many attachments");
        let mut names = BTreeSet::new();
        let files = paths
            .iter()
            .map(|path| {
                let file = comment_attachment(path)?;
                // Wiki references cannot quote these delimiters reliably. Compare
                // the resulting upload names before making any remote writes.
                let name: String = file.name.chars().map(|c| if wiki_filename_char(c) { c } else { '_' }).collect();
                ensure!(names.insert(name.to_lowercase()), "Attachments must have distinct filenames: {name}");
                Ok((file, name))
            })
            .collect::<Result<Vec<_>>>()?;
        names.clear();
        let mut body = body.trim_end().to_owned();
        let endpoint = format!("/rest/api/3/issue/{key}/attachments");
        for (path, (file, name)) in paths.iter().zip(files) {
            let source = File::open(path).with_context(|| format!("Could not open {}", file.name))?;
            ensure!(source.metadata()?.is_file(), "{} is not a regular file", file.name);
            let mut bytes = Vec::new();
            source.take(ATTACHMENT_LIMIT + 1).read_to_end(&mut bytes).with_context(|| format!("Could not read {}", file.name))?;
            ensure!(bytes.len() as u64 <= ATTACHMENT_LIMIT, "{} exceeds the 20 MiB attachment limit", file.name);
            let request = self.request(Method::Post, &endpoint).header("X-Atlassian-Token", "no-check").multipart_file(&name, &file.mime, bytes)?;
            let uploaded = self.http.send(&request).with_context(|| format!("Could not upload {}", file.name))?;
            let name = uploaded
                .get(0)
                .and_then(|item| item["filename"].as_str())
                .filter(|name| !name.is_empty() && name.chars().all(wiki_filename_char))
                .context("Jira did not return a usable attachment filename")?;
            ensure!(names.insert(name.to_lowercase()), "Jira returned the same filename for more than one attachment: {name}");
            if !body.is_empty() {
                body.push('\n');
            }
            use std::fmt::Write as _;
            if file.mime.starts_with("image/") {
                write!(&mut body, "!{name}|thumbnail!").expect("writing to a String cannot fail");
            } else {
                write!(&mut body, "[^{name}]").expect("writing to a String cannot fail");
            }
        }
        self.add_comment(key, &body)
    }

    fn add_comment_draft(&self, key: &TicketKey, body: &str, extras: &CommentExtras) -> Result<()> {
        ensure!(extras.mentions.iter().all(|mention| mention_account_id(&mention.account_id)), "Invalid Jira mention account ID");
        let body = extras.render_mentions(body, |mention| format!("[~accountid:{}]", mention.account_id))?;
        self.add_comment_with_attachments(key, &body, &extras.attachments)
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
        let account_id = self.resolve_account_id()?;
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

fn mention_account_id(id: &str) -> bool {
    !id.is_empty() && id.bytes().all(|byte| byte.is_ascii_alphanumeric() || b":_-".contains(&byte))
}

fn mention_users(value: &Value) -> Result<Vec<MentionUser>> {
    Ok(value
        .as_array()
        .context("Jira user search did not return a list")?
        .iter()
        .filter_map(|user| {
            let account_id = user["accountId"].as_str().filter(|id| mention_account_id(id))?;
            let display_name = user["displayName"].as_str()?.trim();
            if display_name.is_empty() || user["active"] == false {
                return None;
            }
            Some(MentionUser { account_id: account_id.into(), display_name: display_name.into(), email: user["emailAddress"].as_str().map(str::to_owned) })
        })
        .take(MENTION_LIMIT)
        .collect())
}

fn wiki_filename_char(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, ' ' | '.' | '_' | '-')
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

fn browse_url(host: &str, key: &TicketKey) -> String {
    format!("{host}/browse/{key}")
}

fn parse_parent(parent: &Value, host: &str) -> Option<TicketParent> {
    let key = TicketKey::parse(parent["key"].as_str()?)?;
    let fields = &parent["fields"];
    let status = &fields["status"];
    Some(TicketParent {
        url: browse_url(host, &key),
        key,
        title: fields["summary"].as_str().unwrap_or_default().trim().to_owned(),
        kind: text(&fields["issuetype"]["name"]),
        status: status["name"].as_str().filter(|name| !name.trim().is_empty()).map(|_| parse_status(status)),
    })
}

pub fn parse_issue(issue: &Value, host: &str, sprint_field: &str) -> Result<Ticket> {
    parse_issue_with_comments(issue, &[], host, sprint_field).map(|(ticket, _)| ticket)
}

fn parse_issue_with_comments(issue: &Value, rows: &[Value], host: &str, sprint_field: &str) -> Result<(Ticket, Vec<Comment>)> {
    let key_text = issue["key"].as_str().context("Jira issue without a key")?;
    let key = TicketKey::parse(key_text).with_context(|| format!("Jira returned an odd key {key_text:?}"))?;
    let fields = &issue["fields"];
    let url = browse_url(host, &key);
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
            parent: parse_parent(&fields["parent"], host),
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
            author_id: row["author"]["accountId"].as_str().filter(|id| !id.is_empty()).map(str::to_owned),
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
    fn search_and_ticket_preserve_parent_metadata_without_requiring_it() {
        let keys = ["ABC-20", "ABC-21", "ABC-22", "ABC-23", "ABC-24", "ABC-25"];
        let mut page = search_page(&keys, None);
        let issues = page["issues"].as_array_mut().unwrap();
        issues[0]["fields"]["parent"] = json!({"key":"ABC-10", "fields":{
            "summary":"  A parent Story  ", "issuetype":{"name":"Story"},
            "status":{"name":"In Progress", "statusCategory":{"key":"indeterminate"}}
        }});
        issues[2]["fields"]["parent"] = json!({"key":"not-a-key"});
        issues[3]["fields"]["parent"] = json!(["unexpected"]);
        issues[4]["fields"]["parent"] = json!({"key":"ABC-11"});
        issues[5]["fields"]["parent"] = Value::Null;
        let detail_rows = issues.clone();
        let fake = Arc::new(Fake::new(std::iter::once(page).chain(detail_rows)));
        let jira = jira(&fake);
        let expected = [
            json!({"key":"ABC-10", "title":"A parent Story", "kind":"Story", "status":{"name":"In Progress", "category":"in-progress"},
                "url":format!("{HOST}/browse/ABC-10")}),
            Value::Null,
            Value::Null,
            Value::Null,
            json!({"key":"ABC-11", "title":"", "kind":"", "status":null, "url":format!("{HOST}/browse/ABC-11")}),
            Value::Null,
        ];
        let found = jira.search("project = ABC").unwrap();
        assert_eq!(found.len(), keys.len());
        for ((row, expected), key) in found.into_iter().zip(expected).zip(keys.map(self::key)) {
            assert_eq!(row.key, key);
            let detail = jira.ticket(&key).unwrap();
            assert_eq!(detail.key, key);
            for ticket in [row, detail] {
                assert_eq!(serde_json::to_value(ticket).unwrap().get("parent"), Some(&expected));
            }
        }
    }

    #[test]
    fn summary_discovery_combines_enabled_ticket_rules_in_one_bounded_read() {
        let disabled = SummaryRules { include_assigned_tickets: false, include_watched_tickets: false, ..SummaryRules::default() };
        let fake = Arc::new(Fake::default());
        assert!(jira(&fake).recent_summary_tickets(&disabled, &[], 0).unwrap().is_empty());
        assert!(fake.calls().is_empty());
        for (include_assigned_tickets, include_watched_tickets, extra, keys, filter) in [
            (true, false, None, &[][..], "(assignee = currentUser())"),
            (false, true, None, &[][..], "(watcher = currentUser())"),
            (false, true, None, &["SYN"], r#"((watcher = currentUser() AND project in ("SYN")))"#),
            (true, false, None, &["SYN"], r#"((assignee = currentUser() AND project in ("SYN")))"#),
            (
                true,
                true,
                Some(" project = JQL "),
                &["SYN", "ZED"],
                r#"((assignee = currentUser() AND project in ("SYN", "ZED")) OR (watcher = currentUser() AND project in ("SYN", "ZED")) OR (project = JQL))"#,
            ),
        ] {
            let fake = Arc::new(Fake::new([search_page(&["SYN-1"; RECENT_TICKET_LIMIT + 1], Some("do-not-follow"))]));
            let rules = SummaryRules { include_assigned_tickets, include_watched_tickets, days: 7, extra_jql: extra.map(str::to_owned), ..disabled.clone() };
            let projects: Vec<_> = keys.iter().copied().map(str::to_owned).collect();
            let rows = jira(&fake).recent_summary_tickets(&rules, &projects, 0).unwrap();
            assert_eq!(rows.len(), RECENT_TICKET_LIMIT);
            assert_eq!(rows[0].key.as_str(), "SYN-1");
            let calls = fake.calls();
            assert_eq!(calls.len(), 1);
            assert_eq!((calls[0].0, calls[0].1.as_str()), (Method::Post, "https://acme.atlassian.net/rest/api/3/search/jql"));
            let body = calls[0].2.as_ref().unwrap();
            assert_eq!(body["jql"], format!("{filter} AND updated >= -7d ORDER BY updated DESC"));
            assert_eq!(body["maxResults"], RECENT_TICKET_LIMIT);
            assert!(body.get("nextPageToken").is_none());
        }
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
            {"id":"new", "created":"1970-01-01T00:00:12Z", "author":{"displayName":"Fixture Author"},
                "body":"[~accountid:opaque-id] {code}verify{code} !capture.png|thumbnail!",
                "renderedBody":"<p><a class='user-hover' data-account-id='opaque-id'>@알림봇(alert-bot)</a> <strong>verify</strong></p><p><img alt='capture.png'></p>"},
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
        let body = &entries[0].comment.body;
        assert_eq!(body.plain_text(), "@알림봇(alert-bot) verify\n\n[Attachment: capture.png]");
        assert!(matches!(body.blocks.first(), Some(hj_desk_core::ticket::BodyBlock::Paragraph { spans }) if matches!(
            spans.as_slice(),
            [hj_desk_core::ticket::BodySpan::Mention { .. }, _, hj_desk_core::ticket::BodySpan::Strong { .. }]
        )));
        let calls = fake.calls();
        assert_eq!(calls.len(), RECENT_ISSUE_LIMIT);
        for (i, (method, url, body)) in calls.iter().enumerate() {
            assert_eq!(*method, Method::Get);
            assert_eq!(*url, format!("{HOST}/rest/api/2/issue/A-{}/comment?orderBy=-created&maxResults=3&expand=renderedBody", i + 1));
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
    fn summary_excludes_my_jira_comments_but_detail_keeps_them() {
        let issue = search_page(&["A-1"], None)["issues"][0].clone();
        let ticket = parse_issue(&issue, HOST, DEFAULT_SPRINT_FIELD).unwrap();
        let comments = json!({"total":3,"comments":[
            {"id":"mine","created":"1970-01-01T00:00:12Z","author":{"accountId":"my-account","displayName":"Same name"}},
            {"id":"other","created":"1970-01-01T00:00:11Z","author":{"accountId":"other-account","displayName":"Same name"}},
            {"id":"unknown","created":"1970-01-01T00:00:10Z","author":{"displayName":"Same name"}}
        ]});
        let fake = Arc::new(Fake::new([comments.clone(), json!({"accountId":"my-account"}), issue, comments]));
        let jira = jira(&fake);
        let scope = RecentTicketScope {
            candidates: vec![ticket.clone()],
            identity_lookup: hj_desk_core::feed::SummaryIdentityLookup::reserved(),
            ..Default::default()
        };
        let rows = jira.recent_comments(&scope, 10, 40).unwrap();
        assert_eq!(rows.iter().map(|row| row.comment.id.as_str()).collect::<Vec<_>>(), ["other", "unknown"]);
        let (_, detail) = jira.ticket_with_comments(&ticket.key).unwrap();
        assert_eq!(detail.iter().map(|comment| comment.id.as_str()).collect::<Vec<_>>(), ["mine", "other", "unknown"]);
        assert_eq!(fake.calls().iter().filter(|(_, url, _)| url.ends_with("/myself")).count(), 1);
    }

    #[test]
    fn summary_does_not_look_up_jira_identity_for_empty_or_old_comments() {
        let issue = search_page(&["A-1"], None)["issues"][0].clone();
        let scope = RecentTicketScope {
            candidates: vec![parse_issue(&issue, HOST, DEFAULT_SPRINT_FIELD).unwrap()],
            identity_lookup: hj_desk_core::feed::SummaryIdentityLookup::reserved(),
            ..Default::default()
        };
        let fake = Arc::new(Fake::new([
            json!({"comments":[]}),
            json!({"comments":[
                {"id":"old","created":"1970-01-01T00:00:09Z","author":{"accountId":"my-account"}}
            ]}),
        ]));
        let jira = jira(&fake);
        assert!(jira.recent_comments(&scope, 10, 40).unwrap().is_empty());
        assert!(jira.recent_comments(&scope, 10, 40).unwrap().is_empty());
        assert_eq!(fake.calls().len(), 2);
        assert!(fake.calls().iter().all(|(_, url, _)| !url.ends_with("/myself")));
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
        assert_eq!(first["fields"], json!(["summary", "status", "issuetype", "priority", "assignee", "updated", "comment", "parent", "customfield_10020"]));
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
            "https://acme.atlassian.net/rest/api/2/issue/A-7?fields=summary%2Cstatus%2Cissuetype%2Cpriority%2Cassignee%2Cupdated%2Ccomment%2Cparent%2Cdescription%2Cattachment%2Ccustomfield_10020&expand=renderedFields"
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
            Comment {
                id: "1".into(),
                author: "Bartłomiej".into(),
                author_id: Some("5c1".into()),
                created: "2021-06-07T02:01:07.003-0500".into(),
                body: "Any news?\n\nCheers".into()
            }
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
    fn mention_search_is_issue_scoped_and_falls_back_on_empty_or_missing() {
        use hj_desk_core::ticket::MentionUser;
        for first in [Ok(json!([])), crate::http::parse_response("assignable search", 404, "")] {
            let fake =
                Arc::new(Fake::of([first, Ok(json!([{"accountId":"tenant:42", "displayName":"Demo Reviewer", "emailAddress":"demo@example.invalid"} ]))]));
            let users = jira(&fake).mention_candidates(&key("A-1"), "demo+qa").unwrap();
            assert_eq!(
                users,
                [MentionUser { account_id: "tenant:42".into(), display_name: "Demo Reviewer".into(), email: Some("demo@example.invalid".into()) }]
            );
            let calls = fake.calls();
            assert_eq!(calls.len(), 2);
            assert_eq!(calls[0].0, Method::Get);
            assert!(calls[0].1.ends_with("/rest/api/3/user/assignable/search?issueKey=A-1&query=demo%2Bqa&maxResults=10"));
            assert_eq!(calls[1].0, Method::Get);
            assert!(calls[1].1.ends_with("/rest/api/3/user/search?query=demo%2Bqa&maxResults=10"));
        }
    }

    #[test]
    fn mention_search_caps_results_and_does_not_fall_back_on_permission_errors() {
        let users: Vec<_> = (0..16).map(|n| json!({"accountId": format!("demo-{n}"), "displayName": format!("Demo {n}")})).collect();
        let fake = Arc::new(Fake::new([json!(users)]));
        let users = jira(&fake).mention_candidates(&key("A-1"), "").unwrap();
        assert_eq!(users.len(), 10);
        assert!(users.iter().all(|user| user.email.is_none()));
        assert_eq!(fake.calls().len(), 1);
        assert!(fake.calls()[0].1.ends_with("issueKey=A-1&query=&maxResults=10"));

        let fake = Arc::new(Fake::of([crate::http::parse_response("assignable search", 403, "forbidden")]));
        assert!(jira(&fake).mention_candidates(&key("A-1"), "demo").is_err());
        assert_eq!(fake.calls().len(), 1);
    }

    #[test]
    fn comment_draft_renders_only_the_selected_mention() {
        use hj_desk_core::ticket::{CommentExtras, CommentMention};
        let fake = Arc::new(Fake::new([Value::Null]));
        let label = "@Demo Reviewer";
        let prefix = "✅ @Demo Reviewer / ";
        let body = format!("{prefix}{label} !");
        let extras = CommentExtras {
            mentions: vec![CommentMention {
                range: prefix.len()..prefix.len() + label.len(),
                display_name: "Demo Reviewer".into(),
                account_id: "tenant:42".into(),
            }],
            ..CommentExtras::default()
        };
        jira(&fake).add_comment_draft(&key("A-1"), &body, &extras).unwrap();
        assert_eq!(fake.calls()[0].2, Some(json!({"body":"✅ @Demo Reviewer / [~accountid:tenant:42] !"})));
    }

    fn with_comment_files(test: impl FnOnce(&[std::path::PathBuf])) {
        struct Dir(std::path::PathBuf);
        impl Drop for Dir {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let id = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!("hj-desk-upload-{}-{id}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        let root = Dir(root);
        let paths = [root.0.join("demo image.png"), root.0.join("demo video.webm")];
        for path in &paths {
            std::fs::write(path, b"\x00\xff\r\nexample").unwrap();
        }
        test(&paths);
    }

    #[test]
    fn comment_uploads_multipart_files_before_posting_references() {
        with_comment_files(|paths| {
            let fake = Arc::new(Fake::new([json!([{"filename":"demo image.png"}]), json!([{"filename":"renamed.webm"}]), Value::Null]));
            jira(&fake).add_comment_with_attachments(&key("A-1"), "", paths).unwrap();
            let calls = fake.calls();
            assert_eq!(calls.len(), 3);
            for (ix, (name, mime)) in [("demo image.png", "image/png"), ("demo video.webm", "video/webm")].into_iter().enumerate() {
                assert_eq!(calls[ix].0, Method::Post);
                assert!(calls[ix].1.ends_with("/rest/api/3/issue/A-1/attachments"));
                assert_eq!(fake.header(ix, "X-Atlassian-Token").as_deref(), Some("no-check"));
                let content_type = fake.header(ix, "Content-Type").unwrap();
                let boundary = content_type.strip_prefix("multipart/form-data; boundary=").unwrap();
                let mut expected =
                    format!("--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{name}\"\r\nContent-Type: {mime}\r\n\r\n").into_bytes();
                expected.extend_from_slice(b"\x00\xff\r\nexample");
                expected.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
                assert_eq!(fake.multipart(ix).unwrap(), expected);
            }
            assert!(calls[2].1.ends_with("/rest/api/2/issue/A-1/comment"));
            assert_eq!(calls[2].2, Some(json!({"body":"!demo image.png|thumbnail!\n[^renamed.webm]"})));
        });
    }

    #[test]
    fn unsupported_comment_attachments_never_reach_jira() {
        with_comment_files(|paths| {
            for name in ["notes.txt", "archive.zip"] {
                let unsupported = paths[0].with_file_name(name);
                std::fs::write(&unsupported, b"unsupported file").unwrap();
                for draft in [vec![unsupported.clone()], vec![paths[0].clone(), unsupported]] {
                    let fake = Arc::new(Fake::default());
                    let result = jira(&fake).add_comment_with_attachments(&key("A-1"), "Draft", &draft);
                    assert!(fake.calls().is_empty(), "all selected formats must be validated before any upload");
                    assert!(result.unwrap_err().to_string().contains("Unsupported attachment type"));
                }
            }
        });
    }

    #[test]
    fn colliding_comment_attachment_names_never_reach_jira() {
        with_comment_files(|paths| {
            let nested = paths[0].with_file_name("nested");
            std::fs::create_dir(&nested).unwrap();
            let same_name = nested.join(paths[0].file_name().unwrap());
            let sanitized = paths[0].with_file_name("demo_image.png");
            let punctuation = nested.join("demo?image.png");
            for path in [&same_name, &sanitized, &punctuation] {
                std::fs::write(path, b"fixture bytes").unwrap();
            }
            for pair in [[paths[0].clone(), same_name], [sanitized, punctuation]] {
                let fake = Arc::new(Fake::default());
                let result = jira(&fake).add_comment_with_attachments(&key("A-1"), "Draft", &pair);
                assert!(fake.calls().is_empty(), "all wiki filenames must be distinct before any upload");
                assert!(result.unwrap_err().to_string().contains("distinct filenames"));
            }
        });
    }

    #[test]
    fn repeated_server_filename_never_reaches_comment_post() {
        with_comment_files(|paths| {
            let fake = Arc::new(Fake::new([json!([{"filename":"duplicate.png"}]), json!([{"filename":"duplicate.png"}]), Value::Null]));
            assert!(jira(&fake).add_comment_with_attachments(&key("A-1"), "Draft", paths).is_err());
            assert_eq!(fake.calls().len(), 2);
            assert!(fake.calls().iter().all(|(_, url, _)| url.ends_with("/attachments")));
        });
    }

    #[test]
    fn failed_or_oversized_upload_never_posts_the_comment() {
        with_comment_files(|paths| {
            let fake = Arc::new(Fake::of([Ok(json!([{"filename":"demo image.png"}])), crate::http::parse_response("upload", 413, "too large")]));
            assert!(jira(&fake).add_comment_with_attachments(&key("A-1"), "Draft", paths).is_err());
            assert_eq!(fake.calls().len(), 2);
            assert!(fake.calls().iter().all(|(_, url, _)| url.ends_with("/attachments")));

            std::fs::OpenOptions::new().write(true).open(&paths[1]).unwrap().set_len(ATTACHMENT_LIMIT + 1).unwrap();
            let fake = Arc::new(Fake::default());
            assert!(jira(&fake).add_comment_with_attachments(&key("A-1"), "Draft", paths).is_err());
            assert!(fake.calls().is_empty(), "a bad local file is caught before any upload");
        });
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
