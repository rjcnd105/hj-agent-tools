//! Bitbucket Cloud REST 2.0 pull requests.

use crate::ForgeAccount;
use crate::http::{Http, Method, Refused, Request, basic_auth, query};
use crate::time::{epoch_seconds, iso_utc, now};
use anyhow::{Context, Result};
use hj_desk_core::feed::{FEED_PER_CATEGORY_CAP, PrActivity, PrActivityKind, SummaryIdentityLookup};
use hj_desk_core::forge::{BuildState, Forge, ForgeRef, MergeStrategy, NewPullRequest, PrComment, PrState, PullRequest, ReviewState, Reviewer};
use serde_json::{Value, json};
use std::sync::Arc;

const ROOT: &str = "https://api.bitbucket.org/2.0";
/// Keep the raw description only; don't also download the rendered copies.
const FIELDS: &str = "%2Bvalues.participants%2C%2Bvalues.reviewers%2C%2Bvalues.merge_commit.date%2C-values.summary%2C-values.rendered";
/// How far back merged and declined pull requests are still listed.
pub const RECENT_DAYS: i64 = 14;
const MAX_PAGES: usize = 4;

pub struct Bitbucket {
    http: Arc<dyn Http>,
    forge: ForgeRef,
    /// `…/repositories/{workspace}/{slug}`
    repo: String,
    /// `…/repositories/{workspace}/{slug}/pullrequests`
    base: String,
    auth: String,
    account: ForgeAccount,
}

/// Who an email and token sign in as. A token that may not read its own
/// account still passes when it can read `repo`, and is then named after it.
/// This is the check a new token must pass before it is kept.
pub fn whoami(http: &dyn Http, email: &str, token: &str, repo: Option<(&str, &str)>) -> Result<String> {
    let get = |url: String| http.send(&Request::new(Method::Get, url).header("Authorization", basic_auth(email, token)));
    match (get(format!("{ROOT}/user")), repo) {
        (Ok(me), _) => Ok(me["display_name"].as_str().or(me["username"].as_str()).unwrap_or(email).to_owned()),
        (Err(_), Some((workspace, slug))) => get(format!("{ROOT}/repositories/{workspace}/{slug}")).map(|_| format!("{email} on {workspace}/{slug}")),
        (Err(err), None) => Err(err),
    }
}

impl Bitbucket {
    pub fn new(http: Arc<dyn Http>, workspace: &str, slug: &str, email: &str, token: &str) -> Self {
        Self {
            http,
            forge: ForgeRef::Bitbucket { workspace: workspace.into(), slug: slug.into() },
            repo: format!("{ROOT}/repositories/{workspace}/{slug}"),
            base: format!("{ROOT}/repositories/{workspace}/{slug}/pullrequests"),
            auth: basic_auth(email, token),
            account: ForgeAccount::default(),
        }
    }

    pub(crate) fn with_account(mut self, account: ForgeAccount) -> Self {
        self.account = account;
        self
    }

    fn request(&self, method: Method, url: String) -> Request {
        Request::new(method, url).header("Authorization", self.auth.clone())
    }

    fn post(&self, path: &str, body: Option<Value>) -> Result<Value> {
        let mut request = self.request(Method::Post, format!("{}{path}", self.base));
        if let Some(body) = body {
            request = request.json(body);
        }
        self.http.send(&request)
    }

    /// Open pull requests plus those merged or declined after `since`.
    pub fn pull_requests_since(&self, since: i64) -> Result<Vec<PullRequest>> {
        let q = format!(r#"state="OPEN" OR updated_on >= {}"#, iso_utc(since));
        let mut url = Some(format!("{}?state=OPEN&state=MERGED&state=DECLINED&pagelen=50&fields={FIELDS}&q={}", self.base, query(&q)));
        let mut prs = Vec::new();
        for _ in 0..MAX_PAGES {
            let Some(next) = url.take() else { break };
            let page = self.http.send(&self.request(Method::Get, next))?;
            for value in page["values"].as_array().map(Vec::as_slice).unwrap_or_default() {
                prs.push(parse_pull_request(value)?);
            }
            url = page["next"].as_str().map(str::to_owned);
        }
        Ok(prs)
    }

    /// The reviewers the repository and its project set by default, without the
    /// author: Bitbucket refuses a pull request that lists its own author. The
    /// web form adds these by itself and the API does not, so `create` does.
    /// A lookup that fails means no reviewers, never a pull request that is not made.
    fn default_reviewers(&self) -> Vec<Value> {
        let Ok(page) = self.http.send(&self.request(Method::Get, format!("{}/effective-default-reviewers?pagelen=100", self.repo))) else {
            return Vec::new();
        };
        let uuids: Vec<&str> = page["values"].as_array().map(Vec::as_slice).unwrap_or_default().iter().filter_map(|v| v["user"]["uuid"].as_str()).collect();
        if uuids.is_empty() {
            return Vec::new();
        }
        let Some(me) = self.account_id() else {
            return Vec::new();
        };
        uuids.into_iter().filter(|uuid| *uuid != me).map(|uuid| json!({ "uuid": uuid })).collect()
    }

    /// The build state of a pull request's newest commit, from its commit statuses.
    /// Kept out of `pull_requests` because it costs one call per pull request.
    pub fn build(&self, id: u64) -> Result<Option<BuildState>> {
        let page = self.http.send(&self.request(Method::Get, format!("{}/{id}/statuses?pagelen=50", self.base)))?;
        Ok(parse_build(&page))
    }
}

impl Forge for Bitbucket {
    fn id(&self) -> &str {
        "bitbucket"
    }

    fn cached_account_id(&self) -> Option<&str> {
        self.account.cached()
    }

    fn account_id(&self) -> Option<&str> {
        self.account.resolve(|| {
            let user = self.http.send(&self.request(Method::Get, format!("{ROOT}/user"))).ok()?;
            account_id(&user)
        })
    }

    fn pull_requests(&self) -> Result<Vec<PullRequest>> {
        self.pull_requests_since(now() - RECENT_DAYS * 86_400)
    }

    fn pr_comments(&self, id: u64) -> Result<Vec<PrComment>> {
        let endpoint = format!("{}/{id}/comments", self.base);
        let mut next = Some(format!("{endpoint}?pagelen=50&sort=-created_on"));
        let mut entries = Vec::new();
        for _ in 0..2 {
            let Some(url) = next.take() else { break };
            let page = self.http.send(&self.request(Method::Get, url))?;
            let values = page["values"].as_array().context("Bitbucket comments page has no values list")?;
            entries.extend(values.iter().take(50).filter_map(parse_comment));
            // Never forward credentials to a URL outside this thread.
            next = page["next"].as_str().filter(|url| url.starts_with(&format!("{endpoint}?"))).map(str::to_owned);
        }
        entries.sort_by_key(|comment| comment.created.parse::<jiff::Timestamp>().ok());
        Ok(entries)
    }

    fn pr_comment(&self, pr: u64, comment: &str, _: bool) -> Result<Option<PrComment>> {
        let Ok(id) = comment.parse::<u64>() else { return Ok(None) };
        let entry = match self.http.send(&self.request(Method::Get, format!("{}/{pr}/comments/{id}", self.base))) {
            Err(err) if err.downcast_ref::<Refused>().is_some_and(|refused| refused.status == 404) => return Ok(None),
            result => result?,
        };
        if entry["deleted"].as_bool() == Some(true) {
            return Ok(None);
        }
        Ok(Some(parse_comment(&entry).filter(|entry| entry.id == comment).context("Bitbucket response did not contain the requested comment")?))
    }

    fn recent_activity(&self, prs: &[PullRequest], since: i64, limit: usize, identity: &SummaryIdentityLookup) -> Result<Vec<PrActivity>> {
        if limit == 0 || prs.is_empty() {
            return Ok(Vec::new());
        }
        let page = self.http.send(&self.request(Method::Get, format!("{}/activity?pagelen={FEED_PER_CATEGORY_CAP}", self.base)))?;
        let mut activities = Vec::new();
        let viewer = std::cell::OnceCell::new();
        for item in page["values"].as_array().into_iter().flatten().take(FEED_PER_CATEGORY_CAP) {
            let (entry, kind_name) = ["comment", "approval", "changes_requested", "update"]
                .into_iter()
                .find_map(|key| item.get(key).filter(|v| v.is_object()).map(|v| (v, key)))
                .unwrap_or((&Value::Null, ""));
            let Some(at) = entry["date"].as_str().or_else(|| entry["created_on"].as_str()).and_then(epoch_seconds) else { continue };
            if at < since {
                continue;
            }
            let Some(id) = entry["pull_request"]["id"].as_u64() else { continue };
            let Some(pr) = prs.iter().find(|pr| pr.id == id) else { continue };
            let comment_id = entry["id"].as_u64().map(|id| id.to_string()).or_else(|| entry["id"].as_str().map(str::to_owned));
            let kind = match kind_name {
                "comment" if entry["deleted"].as_bool() != Some(true) => {
                    let Some(comment_id) = comment_id else { continue };
                    let author_id = account_id(&entry["user"]).or_else(|| account_id(&entry["author"]));
                    if let Some(id) = author_id.as_deref() {
                        match *viewer.get_or_init(|| identity.resolve(self.cached_account_id(), || self.account_id())) {
                            Ok(Some(me)) if id == me => continue,
                            Err(_) => continue,
                            _ => {}
                        }
                    }
                    PrActivityKind::Comment { comment_id, inline: entry["inline"].is_object() }
                }
                "approval" => PrActivityKind::Review { state: ReviewState::Approved },
                "changes_requested" => PrActivityKind::Review { state: ReviewState::ChangesRequested },
                "update" => PrActivityKind::State {
                    state: match entry["state"].as_str() {
                        Some("MERGED") => PrState::Merged,
                        Some("DECLINED" | "SUPERSEDED") => PrState::Declined,
                        _ => pr.state,
                    },
                },
                _ => continue,
            };
            let author = entry["user"]["display_name"].as_str().or_else(|| entry["author"]["display_name"].as_str()).unwrap_or_default().to_owned();
            let event_id = match &kind {
                PrActivityKind::Comment { comment_id, .. } => format!("comment:{comment_id}"),
                _ => format!("{kind_name}:{id}:{author}:{at}"),
            };
            let location = inline_location(&entry["inline"]);
            activities.push(PrActivity {
                id: event_id,
                pr_id: id,
                pr_title: pr.title.clone(),
                source_branch: pr.source.clone(),
                url: entry["links"]["html"]["href"].as_str().unwrap_or(&pr.url).to_owned(),
                author,
                at,
                kind,
                excerpt: PullRequest::description_excerpt(entry["content"]["raw"].as_str().unwrap_or_default()),
                location,
            });
        }
        activities.sort_by(|a, b| b.at.cmp(&a.at).then_with(|| a.id.cmp(&b.id)));
        activities.truncate(limit.min(FEED_PER_CATEGORY_CAP));
        Ok(activities)
    }

    fn create(&self, new: &NewPullRequest) -> Result<PullRequest> {
        let mut body = json!({
            "title": new.title,
            "description": new.body,
            "source": { "branch": { "name": new.source } },
            "destination": { "branch": { "name": new.target } },
            "close_source_branch": false,
            "draft": new.draft,
        });
        let reviewers = self.default_reviewers();
        if !reviewers.is_empty() {
            body["reviewers"] = Value::Array(reviewers);
        }
        parse_pull_request(&self.post("", Some(body))?)
    }

    fn merge(&self, id: u64, strategy: MergeStrategy) -> Result<()> {
        let strategy = match strategy {
            MergeStrategy::Merge => "merge_commit",
            MergeStrategy::Squash => "squash",
            MergeStrategy::FastForward => "fast_forward",
        };
        self.post(&format!("/{id}/merge"), Some(json!({ "merge_strategy": strategy }))).map(drop)
    }

    fn approve(&self, id: u64) -> Result<()> {
        self.post(&format!("/{id}/approve"), None).map(drop)
    }

    fn decline(&self, id: u64) -> Result<()> {
        self.post(&format!("/{id}/decline"), None).map(drop)
    }

    fn comment(&self, id: u64, body: &str) -> Result<()> {
        self.post(&format!("/{id}/comments"), Some(json!({ "content": { "raw": body } }))).map(drop)
    }

    fn compare_url(&self, source: &str, target: &str) -> String {
        self.forge.compare_url(source, target)
    }
}

fn text(value: &Value) -> String {
    value.as_str().unwrap_or_default().to_owned()
}

fn account_id(user: &Value) -> Option<String> {
    user["uuid"].as_str().filter(|id| !id.is_empty()).map(str::to_owned)
}

pub fn parse_pull_request(value: &Value) -> Result<PullRequest> {
    let id = value["id"].as_u64().context("Bitbucket pull request without an id")?;
    let state = match value["state"].as_str().unwrap_or_default() {
        "MERGED" => PrState::Merged,
        "DECLINED" | "SUPERSEDED" => PrState::Declined,
        _ if value["draft"].as_bool() == Some(true) => PrState::Draft,
        _ => PrState::Open,
    };
    let participants = value["participants"].as_array().map(Vec::as_slice).unwrap_or_default();
    Ok(PullRequest {
        id,
        title: text(&value["title"]),
        source: text(&value["source"]["branch"]["name"]),
        target: text(&value["destination"]["branch"]["name"]),
        state,
        url: text(&value["links"]["html"]["href"]),
        author: text(&value["author"]["display_name"]),
        author_id: account_id(&value["author"]),
        description: PullRequest::description_excerpt(value["description"].as_str().unwrap_or_default()),
        reviewers: parse_reviewers(value, participants),
        approvals: participants.iter().filter(|p| p["approved"].as_bool() == Some(true)).count() as u32,
        comments: value["comment_count"].as_u64().unwrap_or(0) as u32,
        build: None,
        // The merge commit's date is the merge. A later comment moves `updated_on`, so it only stands in when the date is missing.
        merged_at: (state == PrState::Merged)
            .then(|| [&value["merge_commit"]["date"], &value["updated_on"]].into_iter().find_map(|at| at.as_str().and_then(epoch_seconds)))
            .flatten(),
        updated_at: value["updated_on"].as_str().and_then(epoch_seconds),
    })
}

fn parse_reviewers(value: &Value, participants: &[Value]) -> Vec<Reviewer> {
    let participants = participants.iter().filter(|participant| participant["role"] == "REVIEWER");
    let reviewers = value["reviewers"].as_array().map(Vec::as_slice).unwrap_or_default();
    let mut entries = Vec::new();
    for (user, state) in participants
        .map(|participant| {
            let state = match participant["state"].as_str() {
                Some("approved") => Some(ReviewState::Approved),
                Some("changes_requested") => Some(ReviewState::ChangesRequested),
                _ if participant["approved"] == true => Some(ReviewState::Approved),
                _ => None,
            };
            (&participant["user"], state)
        })
        .chain(reviewers.iter().map(|user| (user, None)))
    {
        let Some(name) = user["display_name"].as_str().filter(|name| !name.is_empty()) else { continue };
        let account_id = account_id(user);
        if !entries.iter().any(|seen: &Reviewer| {
            account_id.as_ref().map_or_else(|| seen.account_id.is_none() && seen.name == name, |id| seen.account_id.as_ref() == Some(id))
        }) {
            entries.push(Reviewer { name: name.to_owned(), account_id, state });
        }
    }
    entries
}

/// Statuses of the newest commit only: older commits' builds no longer matter.
pub fn inline_location(inline: &Value) -> Option<String> {
    let path = inline["path"].as_str()?;
    Some(match inline["to"].as_u64().or_else(|| inline["from"].as_u64()) {
        Some(line) => format!("{path}:{line}"),
        None => path.to_owned(),
    })
}

fn parse_comment(entry: &Value) -> Option<PrComment> {
    if entry["deleted"].as_bool() == Some(true) {
        return None;
    }
    Some(PrComment {
        id: entry["id"].as_u64().map(|id| id.to_string()).or_else(|| entry["id"].as_str().map(str::to_owned))?,
        author: entry["user"]["display_name"].as_str().unwrap_or_default().to_owned(),
        created: entry["created_on"].as_str()?.to_owned(),
        body: entry["content"]["raw"].as_str().unwrap_or_default().to_owned(),
        location: inline_location(&entry["inline"]),
        inline: entry["inline"].is_object(),
    })
}

fn parse_build(page: &Value) -> Option<BuildState> {
    let statuses = page["values"].as_array()?;
    let newest = statuses.iter().max_by_key(|s| s["created_on"].as_str().and_then(epoch_seconds).unwrap_or(i64::MIN))?;
    let commit = &newest["commit"]["hash"];
    let states: Vec<&str> = statuses.iter().filter(|s| &s["commit"]["hash"] == commit).filter_map(|s| s["state"].as_str()).collect();
    if states.iter().any(|s| matches!(*s, "FAILED" | "STOPPED")) {
        Some(BuildState::Failed)
    } else if states.contains(&"INPROGRESS") {
        Some(BuildState::Running)
    } else {
        Some(BuildState::Passed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::testing::Fake;

    const BASE: &str = "https://api.bitbucket.org/2.0/repositories/ws/repo/pullrequests";

    fn bitbucket(fake: &Arc<Fake>) -> Bitbucket {
        Bitbucket::new(fake.clone(), "ws", "repo", "me@acme.com", "tok")
    }

    #[test]
    fn account_uses_one_get_for_repositories_on_the_same_sign_in() {
        let fake = Arc::new(Fake::new([json!({"uuid":"{4321}","display_name":"Demo Person"})]));
        let user = format!("{ROOT}/user");
        let account = ForgeAccount::default();
        let a = bitbucket(&fake).with_account(account.clone());
        let b = Bitbucket::new(fake.clone(), "ws", "other", "me@acme.com", "tok").with_account(account);
        assert_eq!(a.account_id(), Some("{4321}"));
        assert_eq!(b.account_id(), Some("{4321}"));
        assert_eq!(a.account_id(), Some("{4321}"));
        assert_eq!(fake.calls(), [(Method::Get, user, None)]);
    }

    #[test]
    fn account_recovers_after_a_failed_lookup() {
        let fake = Arc::new(Fake::of([Err(anyhow::anyhow!("GET /user returned 503")), Ok(json!({"uuid":"{4321}"}))]));
        let account = ForgeAccount::default();
        let a = bitbucket(&fake).with_account(account.clone());
        let b = Bitbucket::new(fake.clone(), "ws", "other", "me@acme.com", "tok").with_account(account);

        assert_eq!(a.account_id(), None);
        assert_eq!(b.account_id(), Some("{4321}"));
        assert_eq!(a.account_id(), Some("{4321}"));
        assert_eq!(b.account_id(), Some("{4321}"));
        let get = (Method::Get, format!("{ROOT}/user"), None);
        assert_eq!(fake.calls(), [get.clone(), get]);
    }

    // Trimmed from a live `GET /2.0/repositories/{ws}/{slug}/pullrequests` response.
    fn pr(id: u64, state: &str, draft: bool) -> Value {
        json!({
            "comment_count": 7, "task_count": 0, "type": "pullrequest", "id": id,
            "title": "ABC-134 add settings", "description": "Update the Desk settings.", "state": state, "draft": draft,
            "merge_commit": null, "close_source_branch": false,
            "author": { "display_name": "Vincent Nguyen", "type": "user", "uuid": "{8921}", "nickname": "Vincent" },
            "created_on": "2025-08-21T07:23:15.940561+00:00",
            "updated_on": "2026-11-24T01:36:13.977170+00:00",
            "destination": { "branch": { "name": "dev" }, "commit": { "hash": "9c5c85803bfb", "type": "commit" } },
            "source": { "branch": { "name": "feature/ABC-134-settings", "links": {} }, "commit": { "hash": "7f9d4e6279c8", "type": "commit" } },
            "links": { "html": { "href": format!("https://bitbucket.org/ws/repo/pull-requests/{id}") } },
            "participants": [
                { "type": "participant", "role": "PARTICIPANT", "approved": false, "state": null, "user": { "display_name": "A" } },
                { "type": "participant", "role": "REVIEWER", "approved": true, "state": "approved", "user": { "display_name": "B", "uuid": "{B}" } },
                { "type": "participant", "role": "REVIEWER", "approved": true, "state": "approved", "user": { "display_name": "C" } },
                { "type": "participant", "role": "REVIEWER", "approved": false, "state": "changes_requested", "user": { "display_name": "D" } }
            ],
            "reviewers": [{ "display_name": "B", "uuid": "{B}" }, { "display_name": "E", "uuid": "{E}" }]
        })
    }

    #[test]
    fn pr_comments_read_only_thread_follows_two_pages_and_preserves_dates_and_locations() {
        let page2 = format!("{BASE}/12/comments?page=2");
        let page3 = format!("{BASE}/12/comments?page=3");
        let general = json!({"id":7, "user":{"display_name":"Mina"}, "created_on":"2026-01-04T13:00:00.1+09:00", "content":{"raw":"First"}});
        let inline = json!({"id":9, "user":{"display_name":"Lee"}, "created_on":"2026-01-04T04:00:00.2Z", "content":{"raw":"Later"},
                            "inline":{"path":"src/backoff.rs", "from":48}});
        let deleted = json!({"id":8, "deleted":true, "created_on":"2026-01-04T04:00:00Z"});
        let fake = Arc::new(Fake::new([json!({"values":[inline, deleted], "next":page2}), json!({"values":[general], "next":page3})]));
        let forge = hj_desk_core::forge::ReadOnlyForge::new(Box::new(bitbucket(&fake)), "repo");
        let comments = forge.pr_comments(12).unwrap();
        assert_eq!(comments.iter().map(|comment| comment.id.as_str()).collect::<Vec<_>>(), ["7", "9"]);
        assert_eq!((&comments[0].author[..], &comments[0].body[..], comments[0].inline), ("Mina", "First", false));
        assert_eq!((comments[1].location.as_deref(), comments[1].inline), (Some("src/backoff.rs:48"), true));
        assert_eq!(fake.calls(), [(Method::Get, format!("{BASE}/12/comments?pagelen=50&sort=-created_on"), None), (Method::Get, page2, None)]);
    }

    #[test]
    fn pr_comment_reads_one_scoped_id_and_ignores_deleted_rows() {
        let fake = Arc::new(Fake::new([
            json!({"id":9,"created_on":"2026-01-04T04:00:00Z","content":{"raw":"Older"}}),
            json!({"id":8,"deleted":true,"created_on":"2026-01-04T04:00:00Z"}),
        ]));
        let forge = bitbucket(&fake);
        assert_eq!(forge.pr_comment(12, "9", false).unwrap().unwrap().body, "Older");
        assert!(forge.pr_comment(12, "8", false).unwrap().is_none());
        assert_eq!(fake.calls(), [(Method::Get, format!("{BASE}/12/comments/9"), None), (Method::Get, format!("{BASE}/12/comments/8"), None)]);
    }

    #[test]
    fn pr_comment_distinguishes_an_http_miss_from_a_failed_read() {
        let fake = Arc::new(Fake::of([
            crate::http::parse_response("GET comment", 404, "{}"),
            crate::http::parse_response("GET comment", 503, "{}"),
            Err(anyhow::anyhow!("request timed out")),
        ]));
        let forge = bitbucket(&fake);
        assert!(forge.pr_comment(12, "9", false).unwrap().is_none());
        assert!(forge.pr_comment(12, "9", false).is_err());
        assert!(forge.pr_comment(12, "9", false).is_err());
        assert_eq!(fake.calls().len(), 3);
    }

    #[test]
    fn pr_comments_does_not_follow_off_host_links() {
        let fake = Arc::new(Fake::new([json!({"values":[], "next":"https://example.invalid/comments?pagelen=50"})]));
        assert!(bitbucket(&fake).pr_comments(12).unwrap().is_empty());
        assert_eq!(fake.calls().len(), 1);
    }

    #[test]
    fn recent_activity_uses_one_page_filters_and_bounds_results() {
        let page = json!({"values": [
            {"comment": {"id": 3, "created_on":"2026-01-05T00:00:00Z", "pull_request":{"id":1}, "content":{"raw":"hello"}, "inline":{"path":"src/a.rs","to":7}, "user":{"display_name":"A"}}},
            {"approval": {"date":"2026-01-04T00:00:00Z", "pull_request":{"id":1}, "user":{"display_name":"B"}}},
            {"comment": {"id": 4, "created_on":"2026-01-06T00:00:00Z", "pull_request":{"id":1}, "deleted":true}},
            {"comment": {"id": 5, "created_on":"2026-01-06T00:00:00Z", "pull_request":{"id":9}}},
            {"update": {"date":"2025-01-01T00:00:00Z", "pull_request":{"id":1}}}
        ], "next":"https://example.invalid/next"});
        let fake = Arc::new(Fake::new([page]));
        let forge = bitbucket(&fake);
        let prs = [parse_pull_request(&pr(1, "OPEN", false)).unwrap()];
        assert!(forge.recent_activity(&prs, 0, 0, &SummaryIdentityLookup::reserved()).unwrap().is_empty());
        let activity = forge.recent_activity(&prs, epoch_seconds("2026-01-01T00:00:00Z").unwrap(), 1, &SummaryIdentityLookup::reserved()).unwrap();
        assert_eq!(activity.len(), 1);
        assert_eq!(activity[0].location.as_deref(), Some("src/a.rs:7"));
        assert!(matches!(activity[0].kind, PrActivityKind::Comment { inline: true, .. }));
        assert_eq!(fake.calls(), [(Method::Get, format!("{BASE}/activity?pagelen=40"), None)]);
    }

    #[test]
    fn summary_excludes_my_bitbucket_comments_but_keeps_approvals() {
        let page = json!({"values": [
            {"comment":{"id":9,"created_on":"2026-01-05T00:00:00Z","pull_request":{"id":1},"user":{"uuid":"{mine}","display_name":"Same name"}}},
            {"comment":{"id":8,"created_on":"2026-01-04T00:00:00Z","pull_request":{"id":1},"author":{"uuid":"{mine}"},"inline":{"path":"a.rs","to":1}}},
            {"comment":{"id":7,"created_on":"2026-01-03T00:00:00Z","pull_request":{"id":1},"author":{"uuid":"{theirs}","display_name":"Same name"}}},
            {"approval":{"date":"2026-01-02T00:00:00Z","pull_request":{"id":1},"user":{"uuid":"{mine}"}}}
        ]});
        let fake = Arc::new(Fake::new([page, json!({"uuid":"{mine}"})]));
        let prs = [parse_pull_request(&pr(1, "OPEN", false)).unwrap()];
        let items = bitbucket(&fake).recent_activity(&prs, 0, 40, &SummaryIdentityLookup::reserved()).unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].id, "comment:7");
        assert!(matches!(items[1].kind, PrActivityKind::Review { state: ReviewState::Approved }));
        assert_eq!(fake.calls(), [(Method::Get, format!("{BASE}/activity?pagelen=40"), None), (Method::Get, format!("{ROOT}/user"), None)]);
    }

    #[test]
    fn recent_activity_maps_reviews_updates_and_propagates_errors() {
        let page = json!({"values": [
            {"changes_requested":{"date":"2026-01-05T00:00:00Z","pull_request":{"id":1},"user":{"display_name":"A"}}},
            {"update":{"date":"2026-01-04T00:00:00Z","pull_request":{"id":1},"state":"MERGED"}},
            {"approval":{"date":"2026-01-03T00:00:00Z","pull_request":{"id":1}}},
            {"comment":{"id":25,"created_on":"2026-01-03T00:00:00Z","pull_request":{"id":9},"user":{"uuid":"{mine}"}}}
        ]});
        let fake = Arc::new(Fake::of([Ok(page), Err(anyhow::anyhow!("unavailable"))]));
        let forge = bitbucket(&fake);
        let prs = [parse_pull_request(&pr(1, "OPEN", false)).unwrap()];
        assert!(forge.recent_activity(&[], 0, 5, &SummaryIdentityLookup::reserved()).unwrap().is_empty());
        let activity = forge.recent_activity(&prs, 0, 50, &SummaryIdentityLookup::reserved()).unwrap();
        assert_eq!(activity.len(), 3);
        assert!(matches!(activity[0].kind, PrActivityKind::Review { state: ReviewState::ChangesRequested }));
        assert!(matches!(activity[1].kind, PrActivityKind::State { state: PrState::Merged }));
        assert!(matches!(activity[2].kind, PrActivityKind::Review { state: ReviewState::Approved }));
        assert!(forge.recent_activity(&prs, 0, 1, &SummaryIdentityLookup::reserved()).is_err());
        assert_eq!(fake.calls().len(), 2);
    }

    #[test]
    fn parses_a_pull_request() {
        let merged = parse_pull_request(&pr(552, "MERGED", false)).unwrap();
        assert_eq!(merged.id, 552);
        assert_eq!((merged.source.as_str(), merged.target.as_str()), ("feature/ABC-134-settings", "dev"));
        assert_eq!((merged.state, merged.approvals, merged.comments), (PrState::Merged, 2, 7));
        assert_eq!(merged.author, "Vincent Nguyen");
        assert_eq!(merged.url, "https://bitbucket.org/ws/repo/pull-requests/552");
        assert_eq!(merged.merged_at, epoch_seconds("2026-11-24T01:36:13+00:00"));
        let mut commented = pr(552, "MERGED", false);
        commented["merge_commit"] = json!({ "hash": "9c5c85803bfb", "date": "2026-11-20T09:00:00+00:00" });
        assert_eq!(parse_pull_request(&commented).unwrap().merged_at, epoch_seconds("2026-11-20T09:00:00+00:00"), "a comment after the merge does not move it");
        assert_eq!(parse_pull_request(&pr(1, "OPEN", true)).unwrap().state, PrState::Draft);
        assert_eq!(parse_pull_request(&pr(1, "OPEN", false)).unwrap().merged_at, None);
        assert_eq!(parse_pull_request(&pr(1, "DECLINED", false)).unwrap().state, PrState::Declined);
    }

    #[test]
    fn lists_with_a_recent_window_and_follows_next_up_to_four_pages() {
        let page = |next: Option<String>| json!({ "values": [pr(1, "OPEN", false)], "pagelen": 50, "page": 1, "next": next });
        let pages = (2..=6).map(|n| page(Some(format!("{BASE}?page={n}"))));
        let fake = Arc::new(Fake::new(pages));
        let since = epoch_seconds("2026-11-18T00:00:00Z").unwrap();
        let prs = bitbucket(&fake).pull_requests_since(since).unwrap();
        assert_eq!(prs.len(), 4);
        assert_eq!(prs[0].description, "Update the Desk settings.");
        assert_eq!(
            prs[0].reviewers.iter().map(|r| (r.name.as_str(), r.state)).collect::<Vec<_>>(),
            [("B", Some(ReviewState::Approved)), ("C", Some(ReviewState::Approved)), ("D", Some(ReviewState::ChangesRequested)), ("E", None)]
        );
        let urls: Vec<String> = fake.calls().into_iter().map(|c| c.1).collect();
        assert_eq!(
            urls[0],
            format!(
                "{BASE}?state=OPEN&state=MERGED&state=DECLINED&pagelen=50&fields=%2Bvalues.participants%2C%2Bvalues.reviewers%2C%2Bvalues.merge_commit.date%2C-values.summary%2C-values.rendered&q=state%3D%22OPEN%22%20OR%20updated_on%20%3E%3D%202026-11-18T00%3A00%3A00%2B00%3A00"
            )
        );
        assert_eq!(&urls[1..], [format!("{BASE}?page=2"), format!("{BASE}?page=3"), format!("{BASE}?page=4")]);
        assert_eq!(fake.header(0, "Authorization").as_deref(), Some("Basic bWVAYWNtZS5jb206dG9r"));
    }

    #[test]
    fn create_sends_branches_draft_and_keeps_the_source() {
        let fake = Arc::new(Fake::new([json!({ "values": [] }), pr(9, "OPEN", true)]));
        let new = NewPullRequest { title: "ABC-134 settings".into(), body: "why".into(), source: "feature/ABC-134".into(), target: "dev".into(), draft: true };
        let created = bitbucket(&fake).create(&new).unwrap();
        assert_eq!((created.id, created.state), (9, PrState::Draft));
        let body = json!({
            "title": "ABC-134 settings", "description": "why",
            "source": { "branch": { "name": "feature/ABC-134" } }, "destination": { "branch": { "name": "dev" } },
            "close_source_branch": false, "draft": true
        });
        assert_eq!(fake.calls()[1], (Method::Post, BASE.to_owned(), Some(body)));
        assert_eq!(fake.calls().len(), 2, "no default reviewers, so nobody asks who the author is");
    }

    #[test]
    fn create_adds_the_default_reviewers_except_the_author() {
        let reviewer = |uuid: &str, kind: &str| json!({ "type": "default_reviewer_and_type", "reviewer_type": kind, "user": { "type": "user", "uuid": uuid, "display_name": "x" } });
        let defaults = json!({ "pagelen": 100, "values": [reviewer("{me}", "repository"), reviewer("{b}", "repository"), reviewer("{c}", "project")] });
        let fake = Arc::new(Fake::new([defaults, json!({ "uuid": "{me}", "display_name": "Me" }), pr(9, "OPEN", false)]));
        let new = NewPullRequest { title: "t".into(), body: String::new(), source: "feature/ABC-134".into(), target: "dev".into(), draft: false };
        bitbucket(&fake).create(&new).unwrap();
        let calls = fake.calls();
        assert_eq!(calls[0].1, "https://api.bitbucket.org/2.0/repositories/ws/repo/effective-default-reviewers?pagelen=100");
        assert_eq!(calls[1].1, "https://api.bitbucket.org/2.0/user");
        assert_eq!(calls[2].2.as_ref().unwrap()["reviewers"], json!([{ "uuid": "{b}" }, { "uuid": "{c}" }]));
    }

    #[test]
    fn actions_post_to_their_endpoints() {
        let fake = Arc::new(Fake::default());
        let forge = bitbucket(&fake);
        forge.merge(5, MergeStrategy::Merge).unwrap();
        forge.merge(5, MergeStrategy::Squash).unwrap();
        forge.merge(5, MergeStrategy::FastForward).unwrap();
        forge.approve(5).unwrap();
        forge.decline(5).unwrap();
        forge.comment(5, "LGTM").unwrap();
        let expected = [
            ("/5/merge", Some(json!({ "merge_strategy": "merge_commit" }))),
            ("/5/merge", Some(json!({ "merge_strategy": "squash" }))),
            ("/5/merge", Some(json!({ "merge_strategy": "fast_forward" }))),
            ("/5/approve", None),
            ("/5/decline", None),
            ("/5/comments", Some(json!({ "content": { "raw": "LGTM" } }))),
        ]
        .map(|(path, body)| (Method::Post, format!("{BASE}{path}"), body));
        assert_eq!(fake.calls(), expected);
        assert_eq!(forge.compare_url("feature/A-1", "dev"), "https://bitbucket.org/ws/repo/pull-requests/new?source=feature/A-1&dest=dev");
    }

    // Shape from a live `GET .../pullrequests/{id}/statuses` response.
    #[test]
    fn build_reads_only_the_newest_commit() {
        let status = |hash: &str, state: &str, created: &str| json!({ "key": "default", "type": "build", "state": state, "name": "Pipeline", "commit": { "hash": hash, "type": "commit" }, "created_on": created, "updated_on": created });
        let page = json!({ "values": [
            status("old", "FAILED", "2026-11-23T10:00:00.000000+00:00"),
            status("new", "SUCCESSFUL", "2026-11-23T12:50:54.584937+00:00"),
            status("new", "INPROGRESS", "2026-11-23T12:51:00.000000+00:00")
        ] });
        assert_eq!(parse_build(&page), Some(BuildState::Running));
        assert_eq!(parse_build(&json!({ "values": [status("a", "SUCCESSFUL", "2026-11-23T12:50:54+00:00")] })), Some(BuildState::Passed));
        assert_eq!(parse_build(&json!({ "values": [status("a", "STOPPED", "2026-11-23T12:50:54+00:00")] })), Some(BuildState::Failed));
        assert_eq!(parse_build(&json!({ "values": [] })), None);
        let fake = Arc::new(Fake::new([page]));
        assert_eq!(bitbucket(&fake).build(7).unwrap(), Some(BuildState::Running));
        assert_eq!(fake.calls()[0].1, format!("{BASE}/7/statuses?pagelen=50"));
    }
}
