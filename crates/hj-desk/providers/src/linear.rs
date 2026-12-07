//! Linear's GraphQL API, authenticated with a personal API key.

use crate::http::{Http, Method, Request};
use crate::ticket_body;
use crate::time::{epoch_seconds, iso_utc};
use anyhow::{Context, Result, anyhow, bail};
use hj_desk_core::config::SummaryRules;
use hj_desk_core::feed::{RECENT_TICKET_LIMIT, RecentTicketScope, TicketCommentEntry};
use hj_desk_core::ticket::{ATTACHMENT_LIMIT, Attachment, Comment, Status, StatusCategory, Ticket, TicketKey, TicketParent, TicketProvider, Transition};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::sync::Arc;

const ENDPOINT: &str = "https://api.linear.app/graphql";
const SEARCH_CAP: usize = 300;
const SEARCH_PAGE: usize = 100;
const ISSUE_FIELDS: &str = "identifier title description url updatedAt priority priorityLabel assignee { name } state { name type } cycle { name number } parent { identifier title url state { name type } }";

pub struct Linear {
    http: Arc<dyn Http>,
    token: String,
}

impl Linear {
    pub fn new(http: Arc<dyn Http>, token: &str) -> Self {
        Self { http, token: token.to_owned() }
    }

    fn request<T: DeserializeOwned>(&self, query: &str, vars: Value, path: &str) -> Result<T> {
        graphql(self.http.as_ref(), &self.token, query, vars, path)
    }

    fn pages<T: DeserializeOwned>(&self, query: &str, mut vars: Value, path: &str, limit: Option<usize>) -> Result<Vec<T>> {
        let mut rows = Vec::new();
        let mut seen = std::collections::BTreeSet::new();
        loop {
            if let Some(limit) = limit {
                vars["first"] = json!(SEARCH_PAGE.min(limit - rows.len()));
            }
            let page: Page<T> = self.request(query, vars.clone(), path)?;
            let empty = page.nodes.is_empty();
            rows.extend(page.nodes);
            if let Some(limit) = limit {
                rows.truncate(limit);
                if empty || rows.len() == limit {
                    return Ok(rows);
                }
            }
            if !page.page_info.has_next_page {
                return Ok(rows);
            }
            let cursor = page.page_info.end_cursor.filter(|cursor| !cursor.is_empty()).ok_or_else(|| anyhow!("Linear returned no next cursor"))?;
            if !seen.insert(cursor.clone()) {
                bail!("Linear repeated a pagination cursor");
            }
            vars["after"] = json!(cursor);
        }
    }

    fn states(&self, team: &str) -> Result<Vec<WorkflowState>> {
        let mut states: Vec<WorkflowState> = self.pages(
            "query Workflow($filter: WorkflowStateFilter!, $after: String) { workflowStates(filter: $filter, after: $after) { nodes { id name type position } pageInfo { hasNextPage endCursor } } }",
            json!({"filter": {"team": {"key": {"eq": team}}}}),
            "/workflowStates",
            None,
        )?;
        states.sort_by(|a, b| a.status.kind.category().cmp(&b.status.kind.category()).then_with(|| a.position.total_cmp(&b.position)));
        Ok(states)
    }

    fn update(&self, key: &TicketKey, input: Value) -> Result<()> {
        let success = self.request(
            "mutation UpdateIssue($id: String!, $input: IssueUpdateInput!) { issueUpdate(id: $id, input: $input) { success } }",
            json!({"id": key.as_str(), "input": input}),
            "/issueUpdate/success",
        )?;
        changed(success, "update the issue")
    }
}

fn graphql<T: DeserializeOwned>(http: &dyn Http, token: &str, query: &str, vars: Value, path: &str) -> Result<T> {
    let mut response = http.send(&Request::new(Method::Post, ENDPOINT).header("Authorization", token).json(json!({"query": query, "variables": vars})))?;
    if let Some(errors) = response.get("errors").and_then(Value::as_array).filter(|errors| !errors.is_empty()) {
        let message = errors.iter().filter_map(|error| error["message"].as_str()).collect::<Vec<_>>().join("; ");
        bail!("Linear GraphQL request failed: {message}");
    }
    let data = response.pointer_mut(&format!("/data{path}")).ok_or_else(|| anyhow!("Linear returned no data at {path}"))?;
    serde_json::from_value(data.take()).with_context(|| format!("Linear returned unexpected data at {path}"))
}

/// Confirm that the key belongs to the named workspace before keeping it.
pub fn whoami(http: &dyn Http, workspace: &str, token: &str) -> Result<String> {
    #[derive(Deserialize)]
    struct Identity {
        viewer: Person,
        organization: Organization,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Organization {
        url_key: String,
    }
    let identity: Identity = graphql(http, token, "query Identity { viewer { name } organization { urlKey } }", json!({}), "")?;
    if identity.organization.url_key != workspace {
        bail!("this API key belongs to workspace {:?}, not {workspace:?}", identity.organization.url_key);
    }
    Ok(identity.viewer.name)
}

fn changed(success: bool, action: &str) -> Result<()> {
    if !success {
        bail!("Linear did not {action}");
    }
    Ok(())
}

impl TicketProvider for Linear {
    fn id(&self) -> &str {
        "linear"
    }

    fn search(&self, query: &str) -> Result<Vec<Ticket>> {
        let filter: Value = if query.trim().is_empty() { json!({}) } else { serde_json::from_str(query).context("Linear query must be a JSON IssueFilter")? };
        if !filter.is_object() {
            bail!("Linear query must be a JSON IssueFilter object");
        }
        let query = format!(
            "query SearchIssues($filter: IssueFilter!, $after: String, $first: Int!) {{ issues(filter: $filter, after: $after, first: $first, orderBy: updatedAt) {{ nodes {{ {ISSUE_FIELDS} }} pageInfo {{ hasNextPage endCursor }} }} }}"
        );
        let issues: Vec<Issue> = self.pages(&query, json!({"filter": filter}), "/issues", Some(SEARCH_CAP))?;
        issues.into_iter().map(Ticket::try_from).collect()
    }

    fn ticket(&self, key: &TicketKey) -> Result<Ticket> {
        let query = format!("query Issue($id: String!) {{ issue(id: $id) {{ {ISSUE_FIELDS} }} }}");
        let issue: Issue = self.request(&query, json!({"id": key.as_str()}), "/issue")?;
        issue.try_into()
    }

    fn comments(&self, key: &TicketKey) -> Result<Vec<Comment>> {
        let comments: Vec<LinearComment> = self.pages(
            "query Comments($id: String!, $after: String) { issue(id: $id) { comments(after: $after) { nodes { id user { name } createdAt body } pageInfo { hasNextPage endCursor } } } }",
            json!({"id": key.as_str()}),
            "/issue/comments",
            None,
        )?;
        Ok(comments
            .into_iter()
            .rev()
            .map(|comment| Comment {
                id: comment.id,
                author: comment.user.map_or_else(|| "Unknown author".to_owned(), |user| user.name),
                author_id: None,
                created: comment.created_at,
                body: ticket_body::linear(&comment.body),
            })
            .collect())
    }

    fn recent_summary_tickets(&self, rules: &SummaryRules, projects: &[String], since: i64) -> Result<Vec<Ticket>> {
        let scoped = |mut filter: Value| {
            if !projects.is_empty() {
                filter["team"] = json!({"key":{"in":projects}});
            }
            filter
        };
        let assigned = || scoped(json!({"assignee":{"isMe":{"eq":true}}}));
        let subscribed = || scoped(json!({"subscribers":{"some":{"isMe":{"eq":true}}}}));
        let mut filter = match (rules.include_assigned_tickets, rules.include_watched_tickets) {
            (true, true) => json!({"or":[assigned(), subscribed()]}),
            (true, false) => assigned(),
            (false, true) => subscribed(),
            (false, false) => return Ok(Vec::new()),
        };
        filter["updatedAt"] = json!({"gte":iso_utc(since)});
        let query = format!(
            "query SummaryIssues($filter: IssueFilter!, $first: Int!) {{ issues(filter: $filter, first: $first, orderBy: updatedAt) {{ nodes {{ {ISSUE_FIELDS} }} }} }}"
        );
        let rows: Vec<Issue> = self.request(&query, json!({"first": RECENT_TICKET_LIMIT, "filter": filter}), "/issues/nodes")?;
        let tickets = rows.into_iter().take(RECENT_TICKET_LIMIT).map(Ticket::try_from).collect::<Result<Vec<_>>>()?;
        Ok(tickets.into_iter().filter(|ticket| epoch_seconds(&ticket.updated).is_some_and(|at| at >= since)).collect())
    }

    fn recent_comments(&self, scope: &RecentTicketScope, since: i64, limit: usize) -> Result<Vec<TicketCommentEntry>> {
        if limit == 0 || (scope.only_candidates && scope.candidates.is_empty()) {
            return Ok(Vec::new());
        }
        let mut filter = json!({"updatedAt": {"gte": iso_utc(since)}});
        if scope.only_candidates || !scope.projects.is_empty() {
            // The issue number is only unique within its team. Build the OR of
            // exact team/number sets without looking up UUIDs one at a time.
            let mut teams = std::collections::BTreeMap::<_, std::collections::BTreeSet<_>>::new();
            for ticket in &scope.candidates {
                let (team, number) = ticket.key.as_str().split_once('-').context("Linear issue identifier has no team")?;
                teams.entry(team).or_default().insert(number.parse::<i32>().context("Linear issue identifier has an invalid number")?);
            }
            let mut issues: Vec<_> = teams.into_iter().map(|(team, numbers)| json!({"team":{"key":{"eq":team}},"number":{"in":numbers}})).collect();
            if !scope.only_candidates {
                issues.push(json!({"team":{"key":{"in":scope.projects}}}));
            }
            filter["issue"] = if issues.len() == 1 { issues.pop().unwrap() } else { json!({"or":issues}) };
        }
        let rows: Vec<RecentComment> = self.request(
            "query RecentComments($filter: CommentFilter!, $first: Int!) { comments(filter: $filter, orderBy: updatedAt, first: $first) { nodes { id body createdAt updatedAt user { name } issue { identifier title url } } } }",
            json!({"filter": filter, "first": limit.min(30)}),
            "/comments/nodes",
        )?;
        let mut entries = Vec::new();
        for row in rows.into_iter().take(limit.min(30)) {
            let Some(at) = epoch_seconds(&row.updated_at).filter(|at| *at >= since) else { continue };
            let key = TicketKey::parse(&row.issue.identifier).ok_or_else(|| anyhow!("invalid Linear issue identifier {:?}", row.issue.identifier))?;
            entries.push(TicketCommentEntry {
                key,
                ticket_title: row.issue.title,
                ticket_url: row.issue.url,
                comment: Comment {
                    id: row.id,
                    author: row.user.map_or_else(|| "Unknown author".to_owned(), |user| user.name),
                    author_id: None,
                    created: row.created_at,
                    body: ticket_body::linear(&row.body),
                },
                at,
            });
        }
        entries.sort_by_key(|entry| std::cmp::Reverse(entry.at));
        Ok(entries)
    }

    fn attachment(&self, file: &Attachment) -> Result<Vec<u8>> {
        if file.size.is_some_and(|size| size > ATTACHMENT_LIMIT) {
            bail!("Attachment exceeds the download limit");
        }
        let url = file.id.as_deref().and_then(ticket_body::linear_upload).context("Linear attachment is unavailable")?;
        self.http.get_bytes(&Request::new(Method::Get, url.as_str()).header("Authorization", &self.token), ATTACHMENT_LIMIT)
    }

    fn add_comment(&self, key: &TicketKey, body: &str) -> Result<()> {
        let id: String = self.request("query IssueId($id: String!) { issue(id: $id) { id } }", json!({"id": key.as_str()}), "/issue/id")?;
        let success = self.request(
            "mutation AddComment($input: CommentCreateInput!) { commentCreate(input: $input) { success } }",
            json!({"input": {"issueId": id, "body": body}}),
            "/commentCreate/success",
        )?;
        changed(success, "add the comment")
    }

    fn transitions(&self, key: &TicketKey) -> Result<Vec<Transition>> {
        #[derive(Deserialize)]
        struct Current {
            state: StateId,
            team: TeamKey,
        }
        #[derive(Deserialize)]
        struct StateId {
            id: String,
        }
        #[derive(Deserialize)]
        struct TeamKey {
            key: String,
        }
        let current: Current =
            self.request("query CurrentState($id: String!) { issue(id: $id) { state { id } team { key } } }", json!({"id": key.as_str()}), "/issue")?;
        Ok(self
            .states(&current.team.key)?
            .into_iter()
            .filter(|state| state.id != current.state.id)
            .map(|state| Transition { id: state.id, name: state.status.name.clone(), to: state.status.into() })
            .collect())
    }

    fn transition(&self, key: &TicketKey, transition_id: &str) -> Result<()> {
        self.update(key, json!({"stateId": transition_id}))
    }

    fn assign_to_me(&self, key: &TicketKey) -> Result<()> {
        let me: String = self.request("query Viewer { viewer { id } }", json!({}), "/viewer/id")?;
        self.update(key, json!({"assigneeId": me}))
    }

    fn statuses(&self, project: &str) -> Result<Vec<Status>> {
        Ok(self.states(project)?.into_iter().map(|state| state.status.into()).collect())
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Page<T> {
    nodes: Vec<T>,
    page_info: PageInfo,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PageInfo {
    has_next_page: bool,
    end_cursor: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RecentComment {
    id: String,
    body: String,
    created_at: String,
    updated_at: String,
    user: Option<Person>,
    issue: RecentIssue,
}

#[derive(Deserialize)]
struct RecentIssue {
    identifier: String,
    title: String,
    url: String,
}

#[derive(Deserialize)]
struct Person {
    name: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Issue {
    identifier: String,
    title: String,
    description: Option<String>,
    url: String,
    updated_at: String,
    priority: f64,
    priority_label: String,
    assignee: Option<Person>,
    state: LinearStatus,
    cycle: Option<Cycle>,
    // Invalid parent data must not prevent the child from being deserialized.
    parent: Option<Value>,
}

#[derive(Deserialize)]
struct Cycle {
    name: Option<String>,
    number: f64,
}

fn parse_parent(mut parent: Value) -> Option<TicketParent> {
    let key = TicketKey::parse(parent["identifier"].as_str()?)?;
    let status = parent.get_mut("state").and_then(|state| serde_json::from_value::<LinearStatus>(state.take()).ok()).map(Status::from);
    Some(TicketParent {
        key,
        title: parent["title"].as_str().unwrap_or_default().to_owned(),
        kind: String::new(),
        status,
        url: parent["url"].as_str().unwrap_or_default().to_owned(),
    })
}

impl TryFrom<Issue> for Ticket {
    type Error = anyhow::Error;

    fn try_from(issue: Issue) -> Result<Self> {
        Ok(Self {
            key: TicketKey::parse(&issue.identifier).ok_or_else(|| anyhow!("invalid Linear issue identifier {:?}", issue.identifier))?,
            source: None,
            title: issue.title,
            status: issue.state.into(),
            sprint: issue.cycle.map(|cycle| cycle.name.filter(|name| !name.is_empty()).unwrap_or_else(|| format!("Cycle {}", cycle.number))),
            kind: String::new(),
            priority: (issue.priority > 0.0).then_some(issue.priority_label),
            assignee: issue.assignee.map(|person| person.name),
            url: issue.url,
            updated: issue.updated_at,
            description: ticket_body::linear(issue.description.as_deref().unwrap_or_default()),
            comment_count: 0, // The list API has no comment count; detail reads the actual comments.
            parent: issue.parent.and_then(parse_parent),
        })
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LinearComment {
    id: String,
    user: Option<Person>,
    created_at: String,
    body: String,
}

#[derive(Deserialize)]
struct WorkflowState {
    id: String,
    position: f64,
    #[serde(flatten)]
    status: LinearStatus,
}

#[derive(Deserialize)]
struct LinearStatus {
    name: String,
    #[serde(rename = "type")]
    kind: StateKind,
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum StateKind {
    Started,
    Completed,
    Canceled,
    Duplicate,
    #[serde(other)]
    Todo,
}

impl StateKind {
    fn category(&self) -> StatusCategory {
        match self {
            Self::Todo => StatusCategory::Todo,
            Self::Started => StatusCategory::InProgress,
            Self::Completed | Self::Canceled | Self::Duplicate => StatusCategory::Done,
        }
    }
}

impl From<LinearStatus> for Status {
    fn from(state: LinearStatus) -> Self {
        Self { name: state.name, category: state.kind.category() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::testing::Fake;
    use hj_desk_core::ticket::{GroupBy, group};

    #[test]
    fn summary_discovery_includes_assigned_issues_with_optional_subscriptions() {
        let assigned = json!({"assignee":{"isMe":{"eq":true}}});
        let scoped = json!({"assignee":{"isMe":{"eq":true}}, "team":{"key":{"in":["SYN", "ZED"]}}});
        let subscribed = json!({"subscribers":{"some":{"isMe":{"eq":true}}}});
        let scoped_subscribed = json!({"subscribers":{"some":{"isMe":{"eq":true}}}, "team":{"key":{"in":["SYN", "ZED"]}}});
        for (include_watched_tickets, projects, mut expected) in [
            (false, Vec::new(), assigned.clone()),
            (false, vec!["SYN".into(), "ZED".into()], scoped.clone()),
            (true, Vec::new(), json!({"or":[assigned, subscribed]})),
            (true, vec!["SYN".into(), "ZED".into()], json!({"or":[scoped, scoped_subscribed]})),
        ] {
            let row = issue("SYN-1", "Open", "unstarted", Value::Null);
            let fake = Arc::new(Fake::new([json!({"data":{"issues":page(json!([row]), Some("do-not-follow"))}})]));
            let linear = Linear::new(fake.clone(), "token");
            let rules = SummaryRules { include_assigned_tickets: true, include_watched_tickets, ..SummaryRules::default() };
            assert_eq!(linear.recent_summary_tickets(&rules, &projects, 0).unwrap().len(), 1);
            let calls = fake.calls();
            assert_eq!(calls.len(), 1);
            let variables = &calls[0].2.as_ref().unwrap()["variables"];
            expected["updatedAt"] = json!({"gte":iso_utc(0)});
            assert_eq!(variables, &json!({"first":RECENT_TICKET_LIMIT,"filter":expected}));
        }
    }

    #[test]
    fn summary_discovery_uses_the_viewer_subscriber_filter_without_widening_on_failure() {
        let row = issue("XYZ-12", "In Progress", "started", Value::Null);
        let mut watched = vec![row; RECENT_TICKET_LIMIT];
        watched.insert(1, issue("Q-12", "Open", "unstarted", Value::Null));
        let fake = Arc::new(Fake::new([
            json!({"data": {"issues": page(json!(watched), Some("do-not-follow"))}}),
            json!({"data": {"comments": {"nodes": [{
                "id":"watched-comment", "body":"Watched issue has a comment", "createdAt":"2026-09-21T08:09:10Z", "updatedAt":"2026-09-21T08:09:10Z",
                "user":{"name":"Jamie"}, "issue":{"identifier":"XYZ-12", "title":"Customer search", "url":"https://linear.app/acme/issue/XYZ-12"}
            }]}}}),
            json!({"errors": [{"message": "subscriptions unavailable"}]}),
        ]));
        let linear = Linear::new(fake.clone(), "token");
        let rules = SummaryRules {
            include_assigned_tickets: false,
            include_watched_tickets: false,
            extra_jql: Some("project = ABC".into()),
            ..SummaryRules::default()
        };
        let projects = ["SYN".into()];
        assert!(linear.recent_summary_tickets(&rules, &projects, 0).unwrap().is_empty());
        assert!(fake.calls().is_empty(), "Jira JQL is never sent to Linear");
        let rules = SummaryRules { include_watched_tickets: true, ..rules };
        let rows = linear.recent_summary_tickets(&rules, &projects, 0).unwrap();
        assert_eq!(rows.len(), RECENT_TICKET_LIMIT);
        let scope = RecentTicketScope { only_candidates: true, ..Default::default() };
        assert!(linear.recent_comments(&scope, 0, 30).unwrap().is_empty());
        assert_eq!(fake.calls().len(), 1, "empty watched candidates never broaden the comment read");
        let scope = RecentTicketScope { candidates: rows[..2].to_vec(), ..scope };
        let comments = linear.recent_comments(&scope, 0, 30).unwrap();
        assert_eq!(comments.len(), 1);
        assert_eq!((comments[0].key.as_str(), comments[0].comment.id.as_str()), ("XYZ-12", "watched-comment"));
        assert!(linear.recent_summary_tickets(&rules, &projects, 0).is_err());
        let calls = fake.calls();
        assert_eq!(calls.len(), 3);
        let body = calls[0].2.as_ref().unwrap();
        assert_eq!(body["variables"]["first"], RECENT_TICKET_LIMIT);
        assert_eq!(
            body["variables"]["filter"],
            json!({"updatedAt":{"gte":iso_utc(0)},"subscribers":{"some":{"isMe":{"eq":true}}},"team":{"key":{"in":["SYN"]}}})
        );
        assert!(body["query"].as_str().unwrap().starts_with("query SummaryIssues"));
        assert_eq!(
            calls[1].2.as_ref().unwrap()["variables"]["filter"]["issue"],
            json!({"or":[
                {"team":{"key":{"eq":"Q"}}, "number":{"in":[12]}},
                {"team":{"key":{"eq":"XYZ"}}, "number":{"in":[12]}}
            ]})
        );
    }

    #[test]
    fn recent_comments_use_one_bounded_read_and_filter_dates() {
        let row = |id: &str, updated: &str| {
            json!({
                "id": id, "body": "hello", "createdAt": "1970-01-01T00:00:01Z", "updatedAt": updated,
                "user": {"name":"Kim"}, "issue": {"identifier":"A-1", "title":"Title", "url":"https://linear.app/a"}
            })
        };
        let fake = Arc::new(Fake::new([json!({"data":{"comments":{"nodes":[
            row("edge", "1970-01-01T00:00:10Z"), row("new", "1970-01-01T00:00:12Z"),
            row("old", "1970-01-01T00:00:09Z"), row("bad", "bad")
        ], "pageInfo":{"hasNextPage":true,"endCursor":"more"}}}})]));
        let scope = RecentTicketScope { projects: vec!["A".into(), "B".into()], ..Default::default() };
        let entries = Linear::new(fake.clone(), "token").recent_comments(&scope, 10, 100).unwrap();
        assert_eq!(entries.iter().map(|e| e.comment.id.as_str()).collect::<Vec<_>>(), ["new", "edge"]);
        assert_eq!((entries[0].at, entries[0].key.as_str(), entries[0].ticket_title.as_str()), (12, "A-1", "Title"));
        let calls = fake.calls();
        assert_eq!(calls.len(), 1);
        assert_eq!((calls[0].0, calls[0].1.as_str()), (Method::Post, ENDPOINT));
        let body = calls[0].2.as_ref().unwrap();
        assert_eq!(body["variables"], json!({"first":30,"filter":{"updatedAt":{"gte":"1970-01-01T00:00:10+00:00"},"issue":{"team":{"key":{"in":["A","B"]}}}}}));
        let query = body["query"].as_str().unwrap();
        assert!(query.starts_with("query RecentComments"));
        assert!(!query.contains("mutation") && !query.contains("after") && !query.contains("pageInfo"));
    }

    #[test]
    fn recent_comments_without_projects_or_limit() {
        let fake = Arc::new(Fake::new([json!({"data":{"comments":{"nodes":[]}}})]));
        let linear = Linear::new(fake.clone(), "token");
        let scope = RecentTicketScope::default();
        assert!(linear.recent_comments(&scope, 0, 0).unwrap().is_empty());
        assert!(fake.calls().is_empty());
        assert!(linear.recent_comments(&scope, 0, 2).unwrap().is_empty());
        assert_eq!(fake.calls()[0].2.as_ref().unwrap()["variables"], json!({"first":2,"filter":{"updatedAt":{"gte":"1970-01-01T00:00:00+00:00"}}}));
    }

    fn issue(key: &str, state: &str, kind: &str, cycle: Value) -> Value {
        json!({
            "identifier": key, "title": "Customer search", "description": "Index the catalog", "url": format!("https://linear.app/acme/issue/{key}"),
            "updatedAt": "2026-09-21T08:09:10.111Z", "priority": 2, "priorityLabel": "High", "assignee": {"name": "Jamie"},
            "state": {"name": state, "type": kind}, "cycle": cycle
        })
    }

    fn page(nodes: Value, cursor: Option<&str>) -> Value {
        json!({"nodes": nodes, "pageInfo": {"hasNextPage": cursor.is_some(), "endCursor": cursor}})
    }

    fn variables(http: &Fake, at: usize) -> Value {
        http.calls()[at].2.as_ref().unwrap()["variables"].clone()
    }

    #[test]
    fn search_and_ticket_preserve_valid_parents_without_requiring_them() {
        let mut child = issue("ABC-20", "Open", "unstarted", Value::Null);
        child["parent"] = json!({"identifier":"ABC-10", "title":"Parent issue", "url":"https://linear.app/demo/issue/ABC-10",
            "state":{"name":"Started", "type":"started"}});
        let absent = issue("ABC-21", "Open", "unstarted", Value::Null);
        let mut invalid_key = issue("ABC-22", "Open", "unstarted", Value::Null);
        invalid_key["parent"] = json!({"identifier":"not-a-key"});
        let mut invalid_shape = issue("ABC-23", "Open", "unstarted", Value::Null);
        invalid_shape["parent"] = json!([1, 2]);
        let mut explicit_null = issue("ABC-24", "Open", "unstarted", Value::Null);
        explicit_null["parent"] = Value::Null;
        let fake = Arc::new(Fake::new([
            json!({"data":{"issues":page(json!([child, absent, invalid_key, invalid_shape, explicit_null]), None)}}),
            json!({"data":{"issue":child}}),
        ]));
        let linear = Linear::new(fake.clone(), "token");
        let rows = linear.search("{}").unwrap();
        assert_eq!(rows.len(), 5);
        let detail = linear.ticket(&rows[0].key).unwrap();
        let parent = json!({"key":"ABC-10", "title":"Parent issue", "kind":"", "url":"https://linear.app/demo/issue/ABC-10",
            "status":{"name":"Started", "category":"in-progress"}});
        for row in [&rows[0], &detail] {
            assert_eq!(serde_json::to_value(row).unwrap().get("parent"), Some(&parent));
        }
        for row in &rows[1..] {
            assert_eq!(serde_json::to_value(row).unwrap().get("parent"), Some(&Value::Null));
        }
        for (_, _, body) in fake.calls() {
            assert!(body.unwrap()["query"].as_str().unwrap().contains("parent { identifier title url state { name type } }"));
        }
    }

    #[test]
    fn searches_and_groups_a_paginated_issue_filter_by_state_and_cycle() {
        let http = Arc::new(Fake::new([
            json!({"data": {"issues": page(json!([issue("XYZ-12", "In Progress", "started", json!({"name": "Cycle 9", "number": 9}))]), Some("a"))}}),
            json!({"data": {"issues": page(json!([
                issue("XYZ-7", "Queue", "backlog", json!({"name": null, "number": 10})),
                issue("XYZ-5", "Canceled", "canceled", Value::Null)
            ]), None)}}),
        ]));
        let linear = Linear::new(http.clone(), "personal-key");
        let filter = json!({"team": {"key": {"eq": "XYZ"}}});
        let tickets = linear.search(&filter.to_string()).unwrap();
        assert_eq!(tickets[0].assignee.as_deref(), Some("Jamie"));
        assert_eq!(tickets[0].priority.as_deref(), Some("High"));
        assert_eq!(tickets[0].url, "https://linear.app/acme/issue/XYZ-12");
        let groups = |by| group(&tickets, by).into_iter().map(|group| (group.title, group.tickets[0].key.as_str())).collect::<Vec<_>>();
        assert_eq!(groups(GroupBy::Status), [("Queue".into(), "XYZ-7"), ("In Progress".into(), "XYZ-12"), ("Canceled".into(), "XYZ-5")]);
        // The unnamed cycle falls back to its number; an absent cycle is a separate group.
        assert_eq!(groups(GroupBy::Sprint), [("Cycle 10".into(), "XYZ-7"), ("Cycle 9".into(), "XYZ-12"), ("No sprint".into(), "XYZ-5")]);
        assert_eq!(variables(&http, 0), json!({"filter": filter, "first": 100}));
        assert_eq!(variables(&http, 1), json!({"filter": filter, "first": 100, "after": "a"}));
        assert_eq!(http.header(0, "Authorization").as_deref(), Some("personal-key"));
        assert!(http.calls().iter().all(|(method, url, _)| *method == Method::Post && url == ENDPOINT));
    }

    #[test]
    fn broad_search_stops_at_300_even_when_there_is_another_page() {
        let answer = |keys: std::ops::RangeInclusive<usize>, cursor| {
            let issues = keys.map(|n| issue(&format!("ABC-{n}"), "Open", "unstarted", Value::Null)).collect::<Vec<_>>();
            json!({"data": {"issues": page(json!(issues), cursor)}})
        };
        let http = Arc::new(Fake::new([
            answer(1..=60, Some("a")),
            answer(61..=160, Some("b")),
            answer(161..=260, Some("c")),
            answer(261..=300, Some("d")),
            answer(301..=301, None),
        ]));
        let linear = Linear::new(http.clone(), "key");
        let rows = linear.search("").unwrap();
        assert_eq!(rows.len(), 300);
        assert_eq!(rows.last().unwrap().key.as_str(), "ABC-300");
        assert_eq!(http.calls().len(), 4);
        assert_eq!(variables(&http, 0), json!({"filter": {}, "first": 100}));
        assert_eq!(variables(&http, 3), json!({"filter": {}, "first": 40, "after": "c"}));
    }

    #[test]
    fn comments_and_assignment_use_issue_and_viewer_ids() {
        let http = Arc::new(Fake::new([
            json!({"data":{"issue":{"comments":page(json!([
                {"id":"newer","user":null,"createdAt":"2026-09-22T00:00:00Z","body":"Later"},
                {"id":"earlier","user":{"name":"Jamie"},"createdAt":"2026-09-21T00:00:00Z","body":"First"}
            ]),None)}}}),
            json!({"data":{"issue":{"id":"issue-uuid"}}}),
            json!({"data":{"commentCreate":{"success":true}}}),
            json!({"data":{"viewer":{"id":"user-uuid"}}}),
            json!({"data":{"issueUpdate":{"success":true}}}),
        ]));
        let linear = Linear::new(http.clone(), "key");
        let key = TicketKey::parse("XYZ-12").unwrap();
        let comments = linear.comments(&key).unwrap();
        assert_eq!((&*comments[0].id, &*comments[0].author, comments[0].body.plain_text().as_str()), ("earlier", "Jamie", "First"));
        assert_eq!(&comments[1].author, "Unknown author");
        linear.add_comment(&key, "**Fixed**").unwrap();
        linear.assign_to_me(&key).unwrap();
        assert_eq!(variables(&http, 0), json!({"id": "XYZ-12"}));
        assert_eq!(variables(&http, 2), json!({"input": {"issueId": "issue-uuid", "body": "**Fixed**"}}));
        assert_eq!(variables(&http, 4), json!({"id": "XYZ-12", "input": {"assigneeId": "user-uuid"}}));
    }

    #[test]
    fn linear_description_and_comments_share_the_document_and_upload_boundary() {
        use hj_desk_core::ticket::BodyBlock;

        const UPLOAD: &str = "https://uploads.linear.app/team/file/overview.png";
        let mut row = issue("ABC-1", "Open", "unstarted", Value::Null);
        row["description"] = json!(format!("# Review\n\n- See **notes**\n\n```sh\necho ok\n```\n\n![Preview]({UPLOAD}?token=hidden)"));
        let http = Arc::new(
            Fake::new([
                json!({"data":{"issue":row}}),
                json!({"data":{"issue":{"comments":page(json!([{
                "id": "first", "user": {"name": "QA"}, "createdAt": "2026-09-21T00:00:00Z", "body": format!("![Screenshot]({UPLOAD})")
            }]),None)}}}),
            ])
            .with_files([vec![1, 2, 3]]),
        );
        let linear = Linear::new(http.clone(), "personal-key");
        let (ticket, comments) = linear.ticket_with_comments(&TicketKey::parse("ABC-1").unwrap()).unwrap();
        assert_eq!(ticket.description.plain_text(), "Review\n\n- See notes\n\necho ok\n\n[Attachment: overview.png]");
        let BodyBlock::Image { file } = &ticket.description.blocks[3] else { panic!("expected the uploaded image") };
        assert_eq!(file.id.as_deref(), Some(UPLOAD));
        assert_eq!(ticket.description.blocks[3], comments[0].body.blocks[0]);
        assert_eq!(linear.attachment(file).unwrap(), [1, 2, 3]);
        assert_eq!(http.calls()[2], (Method::Get, UPLOAD.into(), None));
        assert_eq!(http.header(2, "Authorization").as_deref(), Some("personal-key"));

        let impostor = Attachment { id: Some("https://uploads.linear.app.example.org/file.png".into()), ..file.clone() };
        let big = Attachment { size: Some(25 * 1024 * 1024), ..file.clone() };
        assert!(linear.attachment(&impostor).is_err());
        assert!(linear.attachment(&big).is_err());
        assert_eq!(http.calls().len(), 3);
    }

    #[test]
    fn resolves_status_names_in_the_issues_team_and_excludes_its_current_status() {
        let current = json!({"data":{"issue":{"state":{"id":"queue"},"team":{"key":"XYZ"}}}});
        let statuses = json!({"data":{"workflowStates":page(json!([
            {"id":"done","type":"completed","name":"Shipped","position":1},
            {"id":"doing","type":"started","name":"In Progress","position":2},
            {"id":"queue","type":"unstarted","name":"Queue","position":3}
        ]), None)}});
        let http =
            Arc::new(Fake::new([statuses.clone(), current.clone(), statuses.clone(), json!({"data":{"issueUpdate":{"success":true}}}), current, statuses]));
        let linear = Linear::new(http.clone(), "key");
        let key = TicketKey::parse("XYZ-12").unwrap();
        assert_eq!(linear.statuses("XYZ").unwrap().iter().map(|status| status.name.as_str()).collect::<Vec<_>>(), ["Queue", "In Progress", "Shipped"]);
        assert!(linear.transition_to(&key, " In Progress ").unwrap());
        assert!(!linear.transition_to(&key, "Queue").unwrap());
        assert_eq!(variables(&http, 2), json!({"filter": {"team": {"key": {"eq": "XYZ"}}}}));
        assert_eq!(variables(&http, 3), json!({"id": "XYZ-12", "input": {"stateId": "doing"}}));
        assert_eq!(http.calls().len(), 6);
    }

    #[test]
    fn rejects_non_object_filters_partial_responses_and_unsuccessful_mutations() {
        let http = Arc::new(Fake::new([
            json!({"data":{"issue":issue("XYZ-1","Queue","unstarted",Value::Null)},"errors":[{"message":"not allowed"}]}),
            json!({"data":{"issueUpdate":{"success":false}}}),
        ]));
        let linear = Linear::new(http.clone(), "key");
        assert!(linear.search("[]").unwrap_err().to_string().contains("IssueFilter object"));
        assert!(http.calls().is_empty());
        let key = TicketKey::parse("XYZ-1").unwrap();
        assert!(linear.ticket(&key).unwrap_err().to_string().contains("not allowed"));
        assert!(linear.transition(&key, "done").unwrap_err().to_string().contains("did not update"));
    }
}
