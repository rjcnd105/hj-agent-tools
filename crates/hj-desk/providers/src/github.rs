//! GitHub through the `gh` CLI, which already holds the person's login.

use crate::time::{epoch_seconds, iso_utc, now};
use anyhow::{Context, Result};
use hj_desk_core::feed::{PrActivity, PrActivityKind, SummaryIdentityLookup};
use hj_desk_core::forge::{BuildState, Forge, ForgeRef, MergeStrategy, NewPullRequest, PrComment, PrState, PullRequest, ReviewState, Reviewer};
use hj_desk_core::run::{Cmd, Runner};
use serde_json::Value;
use std::sync::{Arc, Mutex};

use crate::ForgeAccount;

const LIST_FIELDS: &str = "number,title,headRefName,baseRefName,state,isDraft,url,author,body,reviewRequests,latestReviews,reviewDecision,comments,statusCheckRollup,mergedAt,closedAt,updatedAt";
// GitHub's per-issue REST listing orders by ascending ID and does not offer
// reverse pagination. Ask for the newest page of conversation comments directly.
const GENERAL_COMMENTS: &str = "query($owner:String!,$repo:String!,$id:Int!){repository(owner:$owner,name:$repo){pullRequest(number:$id){comments(last:100){nodes{id author{login} createdAt body}}}}}";
const GENERAL_COMMENT: &str = "query($id:ID!){node(id:$id){... on IssueComment{id author{login} createdAt body issue{number} repository{nameWithOwner}}}}";
/// How far back merged and closed pull requests are still listed.
pub const RECENT_DAYS: i64 = 14;

pub struct Github {
    runner: Arc<dyn Runner>,
    forge: ForgeRef,
    repo: String,
    account: ForgeAccount,
    activity: Mutex<Vec<PrActivity>>,
}

impl Github {
    pub fn new(runner: Arc<dyn Runner>, owner: &str, repo: &str) -> Self {
        Self {
            runner,
            forge: ForgeRef::Github { owner: owner.into(), repo: repo.into() },
            repo: format!("{owner}/{repo}"),
            account: ForgeAccount::default(),
            activity: Mutex::new(Vec::new()),
        }
    }

    pub(crate) fn with_account(mut self, account: ForgeAccount) -> Self {
        self.account = account;
        self
    }

    fn gh(&self, args: &[&str]) -> Cmd {
        Cmd::new("gh").args(["pr"]).args(args.iter().copied()).args(["--repo", self.repo.as_str()])
    }

    fn run(&self, cmd: Cmd) -> Result<String> {
        self.runner.run(&cmd)?.ok().with_context(|| format!("`{}` failed", cmd.display()))
    }
}

impl Forge for Github {
    fn id(&self) -> &str {
        "github"
    }

    fn cached_account_id(&self) -> Option<&str> {
        self.account.cached()
    }

    fn account_id(&self) -> Option<&str> {
        self.account.resolve(|| {
            let out = self.run(Cmd::new("gh").args(["api", "--hostname", "github.com", "user"])).ok()?;
            let user: Value = serde_json::from_str(&out).ok()?;
            login(&user)
        })
    }

    fn pull_requests(&self) -> Result<Vec<PullRequest>> {
        let out = self.run(self.gh(&["list", "--state", "all", "--limit", "60", "--json", LIST_FIELDS]))?;
        let prs = parse_list(&out, now() - RECENT_DAYS * 86_400)?;
        let values: Vec<Value> = serde_json::from_str(&out).context("gh pr list did not print a JSON list")?;
        let mut activity = Vec::new();
        for value in values.iter().take(60) {
            let Some(pr) = prs.iter().find(|pr| Some(pr.id) == value["number"].as_u64()) else { continue };
            for comment in value["comments"].as_array().into_iter().flatten().take(60) {
                let Some(id) = comment["id"].as_str().filter(|id| !id.is_empty()) else { continue };
                let Some(at) = comment["createdAt"].as_str().and_then(epoch_seconds) else { continue };
                activity.push(make_activity(pr, format!("comment:{id}"), at, PrActivityKind::Comment { comment_id: id.to_owned(), inline: false }, comment));
            }
            for review in value["latestReviews"].as_array().into_iter().flatten().take(60) {
                let state = match review["state"].as_str() {
                    Some("APPROVED") => ReviewState::Approved,
                    Some("CHANGES_REQUESTED") => ReviewState::ChangesRequested,
                    Some("COMMENTED") => ReviewState::Commented,
                    Some("DISMISSED") => ReviewState::Dismissed,
                    _ => continue,
                };
                let Some(at) = review["submittedAt"].as_str().and_then(epoch_seconds) else { continue };
                let author = review["author"]["login"].as_str().unwrap_or_default();
                activity.push(make_activity(pr, format!("review:{}:{author}:{state:?}:{at}", pr.id), at, PrActivityKind::Review { state }, review));
            }
            for check in value["statusCheckRollup"].as_array().into_iter().flatten().take(60) {
                if parse_checks(&Value::Array(vec![check.clone()])) != Some(BuildState::Failed) {
                    continue;
                }
                let Some(at) = check["completedAt"].as_str().or_else(|| check["createdAt"].as_str()).and_then(epoch_seconds) else { continue };
                activity.push(make_activity(
                    pr,
                    format!("build:{}:{}:{at}", pr.id, text(&check["name"])),
                    at,
                    PrActivityKind::Build { state: BuildState::Failed },
                    check,
                ));
            }
        }
        activity.sort_by(|a, b| b.at.cmp(&a.at).then_with(|| a.id.cmp(&b.id)));
        activity.truncate(180);
        *self.activity.lock().unwrap() = activity;
        Ok(prs)
    }

    fn pr_comments(&self, id: u64) -> Result<Vec<PrComment>> {
        let (owner, repo) = self.repo.split_once('/').context("GitHub repository must include its owner")?;
        let out = self.run(Cmd::new("gh").args([
            "api",
            "graphql",
            "-f",
            &format!("query={GENERAL_COMMENTS}"),
            "-f",
            &format!("owner={owner}"),
            "-f",
            &format!("repo={repo}"),
            "-F",
            &format!("id={id}"),
        ]))?;
        let general: Value = serde_json::from_str(&out).context("gh api did not print a GraphQL result")?;
        let nodes = general["data"]["repository"]["pullRequest"]["comments"]["nodes"].as_array().context("GitHub response has no PR comments")?;
        let mut entries: Vec<_> = nodes.iter().take(100).filter_map(parse_general_comment).collect();
        for page in 1..=2 {
            let endpoint = format!("repos/{}/pulls/{id}/comments?sort=created&direction=desc&per_page=50&page={page}", self.repo);
            let out = self.run(Cmd::new("gh").args(["api", &endpoint]))?;
            let values: Vec<Value> = serde_json::from_str(&out).context("gh api did not print a comments list")?;
            entries.extend(values.iter().take(50).filter_map(parse_inline_comment));
            if values.len() < 50 {
                break;
            }
        }
        entries.sort_by_cached_key(|comment| comment.created.parse::<jiff::Timestamp>().ok());
        Ok(entries)
    }

    fn pr_comment(&self, pr: u64, comment: &str, inline: bool) -> Result<Option<PrComment>> {
        let entry = if inline {
            let Ok(id) = comment.parse::<u64>() else { return Ok(None) };
            let cmd = Cmd::new("gh").args(["api", "--include", &format!("repos/{}/pulls/comments/{id}", self.repo)]);
            let out = self.runner.run(&cmd)?;
            // gh prints the HTTP status even on nonzero exit. Only a real 404 is a confirmed miss.
            if out.stdout.lines().next().and_then(|line| line.strip_prefix("HTTP/")).and_then(|line| line.split_ascii_whitespace().nth(1)) == Some("404") {
                return Ok(None);
            }
            let out = out.ok().with_context(|| format!("`{}` failed", cmd.display()))?;
            let (_, body) = out.split_once("\n\r\n").or_else(|| out.split_once("\n\n")).context("gh api did not print response headers")?;
            let entry: Value = serde_json::from_str(body).context("gh api did not print a review comment")?;
            let expected = format!("{}/pulls/{pr}", self.repo);
            let parent = entry["pull_request_url"].as_str().and_then(|url| url.rsplit_once("/repos/").map(|(_, path)| path));
            if !parent.is_some_and(|path| path.eq_ignore_ascii_case(&expected)) {
                return Ok(None);
            }
            parse_inline_comment(&entry)
        } else {
            let out = self.run(Cmd::new("gh").args(["api", "graphql", "-f", &format!("query={GENERAL_COMMENT}"), "-f", &format!("id={comment}")]))?;
            let response: Value = serde_json::from_str(&out).context("gh api did not print a GraphQL result")?;
            anyhow::ensure!(response["errors"].is_null(), "gh api returned a GraphQL error for the comment");
            let entry = response["data"].get("node").context("GitHub response has no comment node")?;
            if entry["issue"]["number"].as_u64() != Some(pr)
                || !entry["repository"]["nameWithOwner"].as_str().is_some_and(|repo| repo.eq_ignore_ascii_case(&self.repo))
            {
                return Ok(None);
            }
            parse_general_comment(entry)
        };
        Ok(Some(entry.filter(|entry| entry.id == comment).context("GitHub response did not contain the requested comment")?))
    }

    fn recent_activity(&self, prs: &[PullRequest], since: i64, limit: usize, identity: &SummaryIdentityLookup) -> Result<Vec<PrActivity>> {
        if limit == 0 || prs.is_empty() {
            return Ok(Vec::new());
        }
        let mut activity: Vec<_> =
            self.activity.lock().unwrap().iter().filter(|item| item.at >= since && prs.iter().any(|pr| pr.id == item.pr_id)).cloned().collect();
        let since = iso_utc(since).replace("+00:00", "Z");
        let endpoint = format!("repos/{}/pulls/comments?sort=updated&direction=desc&per_page=20&since={since}", self.repo);
        let out = self.run(Cmd::new("gh").args(["api", &endpoint]))?;
        let comments: Vec<Value> = serde_json::from_str(&out).context("gh api did not print a JSON list")?;
        let since = epoch_seconds(&since).unwrap_or(i64::MIN);
        for comment in comments.iter().take(20) {
            let Some(id) = rest_comment_id(comment) else { continue };
            let Some(pr_id) = comment["pull_request_url"].as_str().and_then(|url| url.rsplit('/').next()).and_then(|n| n.parse::<u64>().ok()) else { continue };
            let Some(pr) = prs.iter().find(|pr| pr.id == pr_id) else { continue };
            let Some(at) = comment["updated_at"].as_str().or_else(|| comment["created_at"].as_str()).and_then(epoch_seconds).filter(|at| *at >= since) else {
                continue;
            };
            let mut item = make_activity(pr, format!("inline:{id}"), at, PrActivityKind::Comment { comment_id: id, inline: true }, comment);
            item.author = text(&comment["user"]["login"]);
            item.url = comment["html_url"].as_str().unwrap_or(&pr.url).to_owned();
            item.location = inline_location(comment);
            activity.push(item);
        }
        let is_attributed_comment = |item: &PrActivity| matches!(item.kind, PrActivityKind::Comment { .. }) && !item.author.is_empty();
        if activity.iter().any(is_attributed_comment) {
            match identity.resolve(self.cached_account_id(), || self.account_id()) {
                Ok(Some(viewer)) => activity.retain(|item| !is_attributed_comment(item) || !item.author.eq_ignore_ascii_case(viewer)),
                Err(_) => activity.retain(|item| !is_attributed_comment(item)),
                Ok(None) => {}
            }
        }
        activity.sort_by(|a, b| b.at.cmp(&a.at).then_with(|| a.id.cmp(&b.id)));
        activity.truncate(limit.min(200));
        Ok(activity)
    }

    fn create(&self, new: &NewPullRequest) -> Result<PullRequest> {
        let mut args = vec!["create", "--title", &new.title, "--body-file", "-", "--base", &new.target, "--head", &new.source];
        if new.draft {
            args.push("--draft");
        }
        // The body goes through stdin so its length and characters never meet argv limits.
        let out = self.run(self.gh(&args).stdin(new.body.clone()))?;
        let url = out.lines().rev().map(str::trim).find(|line| line.contains("/pull/")).context("gh pr create printed no pull request URL")?;
        let id = url.rsplit('/').next().and_then(|n| n.parse().ok()).with_context(|| format!("no number in {url}"))?;
        Ok(PullRequest {
            id,
            title: new.title.clone(),
            source: new.source.clone(),
            target: new.target.clone(),
            state: if new.draft { PrState::Draft } else { PrState::Open },
            url: url.to_owned(),
            author: String::new(),
            author_id: None,
            description: PullRequest::description_excerpt(&new.body),
            reviewers: Vec::new(),
            approvals: 0,
            comments: 0,
            build: None,
            merged_at: None,
            updated_at: None,
        })
    }

    fn merge(&self, id: u64, strategy: MergeStrategy) -> Result<()> {
        // GitHub has no fast-forward merge; rebase is the closest linear history.
        let flag = match strategy {
            MergeStrategy::Merge => "--merge",
            MergeStrategy::Squash => "--squash",
            MergeStrategy::FastForward => "--rebase",
        };
        self.run(self.gh(&["merge", &id.to_string(), flag])).map(drop)
    }

    fn approve(&self, id: u64) -> Result<()> {
        self.run(self.gh(&["review", &id.to_string(), "--approve"])).map(drop)
    }

    fn decline(&self, id: u64) -> Result<()> {
        self.run(self.gh(&["close", &id.to_string()])).map(drop)
    }

    fn comment(&self, id: u64, body: &str) -> Result<()> {
        self.run(self.gh(&["comment", &id.to_string(), "--body-file", "-"]).stdin(body)).map(drop)
    }

    fn compare_url(&self, source: &str, target: &str) -> String {
        self.forge.compare_url(source, target)
    }
}

fn inline_location(comment: &Value) -> Option<String> {
    let path = comment["path"].as_str()?;
    Some(match comment["line"].as_u64().or_else(|| comment["original_line"].as_u64()) {
        Some(line) => format!("{path}:{line}"),
        None => path.to_owned(),
    })
}

fn parse_general_comment(value: &Value) -> Option<PrComment> {
    Some(PrComment {
        id: value["id"].as_str()?.to_owned(),
        author: text(&value["author"]["login"]),
        created: value["createdAt"].as_str()?.to_owned(),
        body: text(&value["body"]),
        location: None,
        inline: false,
    })
}

fn parse_inline_comment(value: &Value) -> Option<PrComment> {
    Some(PrComment {
        id: rest_comment_id(value)?,
        author: text(&value["user"]["login"]),
        created: value["created_at"].as_str()?.to_owned(),
        body: text(&value["body"]),
        location: inline_location(value),
        inline: true,
    })
}

fn rest_comment_id(value: &Value) -> Option<String> {
    value["id"].as_u64().map(|id| id.to_string()).or_else(|| value["id"].as_str().map(str::to_owned))
}

fn make_activity(pr: &PullRequest, id: String, at: i64, kind: PrActivityKind, value: &Value) -> PrActivity {
    PrActivity {
        id,
        pr_id: pr.id,
        pr_title: pr.title.clone(),
        source_branch: pr.source.clone(),
        url: value["url"].as_str().unwrap_or(&pr.url).to_owned(),
        author: text(&value["author"]["login"]),
        at,
        kind,
        excerpt: PullRequest::description_excerpt(value["body"].as_str().unwrap_or_default()),
        location: None,
    }
}

fn text(value: &Value) -> String {
    value.as_str().unwrap_or_default().to_owned()
}

fn login(user: &Value) -> Option<String> {
    user["login"].as_str().filter(|name| !name.is_empty()).map(str::to_ascii_lowercase)
}

/// Open pull requests, plus merged or closed ones that ended after `since`.
pub fn parse_list(json: &str, since: i64) -> Result<Vec<PullRequest>> {
    let list: Vec<Value> = serde_json::from_str(json).context("gh pr list did not print a JSON list")?;
    let recent = |value: &Value| value.as_str().and_then(epoch_seconds).is_some_and(|t| t >= since);
    let mut prs = Vec::new();
    for value in &list {
        let state = match value["state"].as_str().unwrap_or_default() {
            "MERGED" => PrState::Merged,
            "CLOSED" => PrState::Declined,
            _ if value["isDraft"].as_bool() == Some(true) => PrState::Draft,
            _ => PrState::Open,
        };
        let keep = match state {
            PrState::Open | PrState::Draft => true,
            PrState::Merged => recent(&value["mergedAt"]),
            PrState::Declined => recent(&value["closedAt"]),
        };
        if !keep {
            continue;
        }
        prs.push(PullRequest {
            id: value["number"].as_u64().context("gh pull request without a number")?,
            title: text(&value["title"]),
            source: text(&value["headRefName"]),
            target: text(&value["baseRefName"]),
            state,
            url: text(&value["url"]),
            author: text(&value["author"]["login"]),
            author_id: login(&value["author"]),
            description: PullRequest::description_excerpt(value["body"].as_str().unwrap_or_default()),
            reviewers: parse_reviewers(value),
            // `gh pr list` has no approval count; an approved decision counts as one.
            approvals: u32::from(value["reviewDecision"] == "APPROVED"),
            comments: value["comments"].as_array().map_or(0, Vec::len) as u32,
            build: parse_checks(&value["statusCheckRollup"]),
            merged_at: value["mergedAt"].as_str().and_then(epoch_seconds),
            updated_at: value["updatedAt"].as_str().and_then(epoch_seconds),
        })
    }
    Ok(prs)
}

fn parse_reviewers(pr: &Value) -> Vec<Reviewer> {
    let mut reviewers = Vec::new();
    for review in pr["latestReviews"].as_array().into_iter().flatten() {
        let Some(login) = review["author"]["login"].as_str().filter(|login| !login.is_empty()) else { continue };
        let state = match review["state"].as_str() {
            Some("APPROVED") => Some(ReviewState::Approved),
            Some("CHANGES_REQUESTED") => Some(ReviewState::ChangesRequested),
            Some("COMMENTED") => Some(ReviewState::Commented),
            Some("DISMISSED") => Some(ReviewState::Dismissed),
            Some("PENDING") => Some(ReviewState::Pending),
            _ => None,
        };
        reviewers.push(Reviewer { name: login.to_owned(), account_id: Some(login.to_ascii_lowercase()), state });
    }
    for request in pr["reviewRequests"].as_array().into_iter().flatten() {
        // gh flattens requestedReviewer to a user (login) or a team (slug).
        let reviewer = request.get("requestedReviewer").unwrap_or(request);
        let Some(name) = reviewer["login"].as_str().or_else(|| reviewer["slug"].as_str()).filter(|name| !name.is_empty()) else { continue };
        let account_id = login(reviewer);
        if !reviewers.iter().any(|reviewer| reviewer.name.eq_ignore_ascii_case(name) && reviewer.account_id == account_id) {
            reviewers.push(Reviewer { name: name.to_owned(), account_id, state: None });
        }
    }
    reviewers
}

/// Folds check runs (`status` + `conclusion`) and commit statuses (`state`) into one state.
pub fn parse_checks(rollup: &Value) -> Option<BuildState> {
    let checks = rollup.as_array().filter(|c| !c.is_empty())?;
    let mut running = false;
    for check in checks {
        let failed = match check["__typename"].as_str() {
            Some("StatusContext") => {
                let state = check["state"].as_str().unwrap_or_default();
                running |= matches!(state, "PENDING" | "EXPECTED");
                matches!(state, "FAILURE" | "ERROR")
            }
            _ => {
                running |= check["status"].as_str().is_some_and(|s| s != "COMPLETED");
                matches!(check["conclusion"].as_str().unwrap_or_default(), "FAILURE" | "TIMED_OUT" | "CANCELLED" | "ACTION_REQUIRED" | "STARTUP_FAILURE")
            }
        };
        if failed {
            return Some(BuildState::Failed);
        }
    }
    Some(if running { BuildState::Running } else { BuildState::Passed })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::secret::testing::FakeRunner;
    use serde_json::json;

    #[test]
    fn recent_activity_reuses_list_and_fetches_one_bounded_inline_page() {
        let list = r#"[{"number":7,"state":"OPEN","title":"Title","headRefName":"feature","url":"https://github.com/o/r/pull/7","comments":[{"id":"C1","body":"hello","createdAt":"2026-01-02T00:00:00Z","author":{"login":"a"}}],"latestReviews":[{"state":"APPROVED","submittedAt":"2026-01-03T00:00:00Z","author":{"login":"b"}}],"statusCheckRollup":[{"conclusion":"FAILURE","completedAt":"2026-01-04T00:00:00Z","name":"ci"}]}]"#;
        let inline = r#"[{"id":22,"pull_request_url":"https://api.github.com/repos/o/r/pulls/7","updated_at":"2026-01-05T00:00:00Z","body":"inline","path":"src/a.rs","line":4,"user":{"login":"c"},"html_url":"https://github.com/o/r/pull/7#discussion_r22"},{"id":23,"pull_request_url":"https://api.github.com/repos/o/r/pulls/99","updated_at":"2026-01-05T00:00:00Z"}]"#;
        let runner = Arc::new(FakeRunner::new([(0, list), (0, inline), (0, r#"{"login":"viewer"}"#)]));
        let forge = github(&runner);
        let prs = forge.pull_requests().unwrap();
        assert!(forge.recent_activity(&prs, 0, 0, &SummaryIdentityLookup::reserved()).unwrap().is_empty());
        let activity = forge.recent_activity(&prs, epoch_seconds("2026-01-03T00:00:00Z").unwrap(), 2, &SummaryIdentityLookup::reserved()).unwrap();
        assert_eq!(activity.len(), 2);
        assert_eq!(activity[0].location.as_deref(), Some("src/a.rs:4"));
        assert!(matches!(activity[0].kind, PrActivityKind::Comment { inline: true, .. }));
        assert!(matches!(activity[1].kind, PrActivityKind::Build { state: BuildState::Failed }));
        let calls = runner.argvs();
        assert_eq!(calls.len(), 3);
        assert_eq!(calls[1], ["gh", "api", "repos/o/r/pulls/comments?sort=updated&direction=desc&per_page=20&since=2026-01-03T00:00:00Z"]);
        assert_eq!(calls[2], ["gh", "api", "--hostname", "github.com", "user"]);
    }

    #[test]
    fn summary_excludes_my_github_conversation_and_inline_comments_case_insensitively() {
        let date = "2026-01-05T00:00:00Z";
        let discussion = |id, login| json!({"id":id,"createdAt":date,"author":{"login":login}});
        let list = json!([{
            "number":7, "state":"OPEN", "comments":[discussion("mine","ME"), discussion("other","Lee")],
            "latestReviews":[{"state":"APPROVED","submittedAt":date,"author":{"login":"ME"}}]
        }])
        .to_string();
        let inline = |id, login| json!({"id":id,"updated_at":date,"user":{"login":login},"pull_request_url":"https://api.github.com/repos/o/r/pulls/7"});
        let comments = json!([inline(10, "mE"), inline(11, "Lee")]).to_string();
        let runner = Arc::new(FakeRunner::new([(0, list), (0, comments), (0, r#"{"login":"Me"}"#.to_owned())]));
        let forge = github(&runner);
        let prs = forge.pull_requests().unwrap();
        let items = forge.recent_activity(&prs, 0, 40, &SummaryIdentityLookup::reserved()).unwrap();
        assert_eq!(items.len(), 3);
        assert!(items.iter().any(|item| item.id == "comment:other"));
        assert!(items.iter().any(|item| item.id == "inline:11"));
        assert!(items.iter().any(|item| matches!(item.kind, PrActivityKind::Review { state: ReviewState::Approved }) && item.author == "ME"));
        assert_eq!(runner.argvs().iter().filter(|args| args.last().is_some_and(|arg| arg == "user")).count(), 1);
    }

    #[test]
    fn pr_comments_merge_bounded_read_only_pages_and_use_summary_ids() {
        let general = json!({"data":{"repository":{"pullRequest":{"comments":{"nodes":[
            {"id":"IC_1","author":{"login":"Mina"},"createdAt":"2026-01-03T03:00:00Z","body":"Note"}
        ]}}}}})
        .to_string();
        let inline = |id: u64| {
            json!({"id":id,"node_id":format!("PRRC_{id}"),"user":{"login":"Lee"},"created_at":"2026-01-05T00:00:00Z",
                                      "body":"Change this line","path":"src/backoff.rs","line":null,"original_line":48})
        };
        let first = serde_json::to_string(&(250..300).map(inline).collect::<Vec<_>>()).unwrap();
        let second = serde_json::to_string(&(300..350).map(inline).collect::<Vec<_>>()).unwrap();
        let runner = Arc::new(FakeRunner::new([(0, general), (0, first), (0, second)]));
        let forge = hj_desk_core::forge::ReadOnlyForge::new(Box::new(github(&runner)), "repo");
        let comments = forge.pr_comments(12).unwrap();
        assert_eq!(comments.len(), 101);
        assert_eq!((comments[0].id.as_str(), comments[0].author.as_str(), comments[0].inline), ("IC_1", "Mina", false));
        assert_eq!((comments[100].id.as_str(), comments[100].location.as_deref(), comments[100].inline), ("349", Some("src/backoff.rs:48"), true));
        let calls = runner.argvs();
        assert_eq!(calls[0], ["gh", "api", "graphql", "-f", &format!("query={GENERAL_COMMENTS}"), "-f", "owner=o", "-f", "repo=r", "-F", "id=12"]);
        assert_eq!(
            &calls[1..],
            [
                ["gh", "api", "repos/o/r/pulls/12/comments?sort=created&direction=desc&per_page=50&page=1"],
                ["gh", "api", "repos/o/r/pulls/12/comments?sort=created&direction=desc&per_page=50&page=2"],
            ]
        );
    }

    #[test]
    fn pr_comment_reads_only_the_requested_id_and_checks_the_parent() {
        let inline = r#"{"id":249,"user":{"login":"Lee"},"created_at":"2025-01-01T00:00:00Z","updated_at":"2026-01-06T00:00:00Z","body":"Edited","path":"src/backoff.rs","line":48,"pull_request_url":"https://api.github.com/repos/o/r/pulls/12"}"#;
        let general = r#"{"data":{"node":{"id":"IC_1","author":{"login":"Mina"},"createdAt":"2025-01-01T00:00:00Z","body":"Note","issue":{"number":12},"repository":{"nameWithOwner":"O/r"}}}}"#;
        let inline = format!("HTTP/2.0 200 OK\nContent-Type: application/json\r\n\r\n{inline}");
        let runner = Arc::new(FakeRunner::new([(0, inline.clone()), (0, inline), (0, general.to_owned())]));
        let forge = hj_desk_core::forge::ReadOnlyForge::new(Box::new(github(&runner)), "repo");
        assert_eq!(forge.pr_comment(12, "249", true).unwrap().unwrap().location.as_deref(), Some("src/backoff.rs:48"));
        assert!(forge.pr_comment(13, "249", true).unwrap().is_none());
        assert!(forge.pr_comment(12, "../../12", true).unwrap().is_none());
        assert_eq!(forge.pr_comment(12, "IC_1", false).unwrap().unwrap().body, "Note");
        let calls = runner.argvs();
        assert_eq!(calls.len(), 3);
        assert_eq!(calls[0], ["gh", "api", "--include", "repos/o/r/pulls/comments/249"]);
        assert_eq!(calls[1], calls[0]);
        assert_eq!(calls[2], ["gh", "api", "graphql", "-f", &format!("query={GENERAL_COMMENT}"), "-f", "id=IC_1"]);
    }

    #[test]
    fn pr_comment_distinguishes_an_http_miss_from_a_failed_read() {
        let runner =
            Arc::new(FakeRunner::new([(1, "HTTP/2.0 404 Not Found\n\r\n{}"), (1, "HTTP/2.0 503 Service Unavailable\n\r\n{}"), (1, "request timed out")]));
        let forge = github(&runner);
        assert!(forge.pr_comment(12, "249", true).unwrap().is_none());
        assert!(forge.pr_comment(12, "249", true).is_err());
        assert!(forge.pr_comment(12, "249", true).is_err());
        assert_eq!(runner.argvs().len(), 3);
    }

    #[test]
    fn recent_activity_keeps_list_comments_and_reviews_and_propagates_api_errors() {
        let list = r#"[{"number":7,"state":"OPEN","title":"Title","headRefName":"feature","url":"https://github.com/o/r/pull/7","comments":[{"id":"C1","body":"hello","createdAt":"2026-01-02T00:00:00Z","author":{"login":"a"}}],"latestReviews":[{"state":"CHANGES_REQUESTED","body":"fix","submittedAt":"2026-01-03T00:00:00Z","author":{"login":"b"}}]}]"#;
        let runner = Arc::new(FakeRunner::new([(0, list), (0, "[]"), (0, r#"{"login":"viewer"}"#), (1, "failed")]));
        let forge = github(&runner);
        let prs = forge.pull_requests().unwrap();
        let activity = forge.recent_activity(&prs, 0, 100, &SummaryIdentityLookup::reserved()).unwrap();
        assert_eq!(activity.len(), 2);
        assert!(matches!(activity[0].kind, PrActivityKind::Review { state: ReviewState::ChangesRequested }));
        assert!(matches!(&activity[1].kind, PrActivityKind::Comment { comment_id, inline: false } if comment_id == "C1"));
        assert_eq!(activity[1].excerpt, "hello");
        assert!(forge.recent_activity(&prs, 0, 1, &SummaryIdentityLookup::reserved()).is_err());
        assert_eq!(runner.argvs().len(), 4);
    }

    #[test]
    fn summary_github_does_not_look_up_identity_for_out_of_scope_comments() {
        let list = r#"[{"number":7,"state":"OPEN","comments":[{"id":"old","createdAt":"2026-01-01T00:00:00Z","author":{"login":"me"}}]}]"#;
        let inline = r#"[{"id":22,"pull_request_url":"https://api.github.com/repos/o/r/pulls/99","updated_at":"2026-01-05T00:00:00Z","user":{"login":"me"}}]"#;
        let runner = Arc::new(FakeRunner::new([(0, list), (0, inline)]));
        let forge = github(&runner);
        let prs = forge.pull_requests().unwrap();
        assert!(forge.recent_activity(&prs, epoch_seconds("2026-01-02T00:00:00Z").unwrap(), 40, &SummaryIdentityLookup::reserved()).unwrap().is_empty());
        assert_eq!(runner.argvs().len(), 2);
    }

    // Trimmed from a live `gh pr list --repo cli/cli --json ...` run.
    fn sample() -> String {
        let check = |status: &str, conclusion: &str| json!({ "__typename": "CheckRun", "completedAt": "2026-12-02T11:09:22Z", "conclusion": conclusion, "name": "lint", "status": status, "workflowName": "Lint" });
        json!([
            {
                "author": { "id": "MDQ6", "is_bot": false, "login": "babakks", "name": "Babak" },
                "baseRefName": "trunk", "closedAt": null, "comments": [], "headRefName": "babakks/refresh",
                "isDraft": false, "mergedAt": null, "number": 15213, "reviewDecision": "REVIEW_REQUIRED", "state": "OPEN",
                "statusCheckRollup": [check("COMPLETED", "SUCCESS"), check("IN_PROGRESS", "")],
                "title": "Warn when an expiring token cannot be refreshed", "url": "https://github.com/cli/cli/pull/15213"
            },
            {
                "author": { "login": "sjawhar" }, "baseRefName": "trunk", "closedAt": "2026-12-01T19:32:57Z",
                "comments": [{ "id": "IC_1", "author": { "login": "github-actions" }, "body": "Thanks" }],
                "headRefName": "fix/flags", "isDraft": false, "mergedAt": null, "number": 15207, "reviewDecision": "REVIEW_REQUIRED",
                "state": "CLOSED", "statusCheckRollup": [check("COMPLETED", "SKIPPED")], "title": "Remove advice", "url": "https://github.com/cli/cli/pull/15207"
            },
            {
                "author": { "login": "babakks" }, "baseRefName": "trunk", "closedAt": "2026-12-01T17:14:29Z", "comments": [],
                "headRefName": "babakks/docs", "isDraft": false, "mergedAt": "2026-12-01T17:14:29Z", "number": 15206, "reviewDecision": "APPROVED",
                "state": "MERGED", "statusCheckRollup": [check("COMPLETED", "SUCCESS")], "title": "Docs hint", "url": "https://github.com/cli/cli/pull/15206"
            },
            {
                "author": { "login": "old" }, "baseRefName": "trunk", "closedAt": "2026-01-01T00:00:00Z", "comments": [],
                "headRefName": "old", "isDraft": false, "mergedAt": "2026-01-01T00:00:00Z", "number": 100, "reviewDecision": "",
                "state": "MERGED", "statusCheckRollup": [], "title": "Old", "url": "https://github.com/cli/cli/pull/100"
            },
            {
                "author": { "login": "d" }, "baseRefName": "trunk", "closedAt": null, "comments": [], "headRefName": "wip",
                "isDraft": true, "mergedAt": null, "number": 15300, "reviewDecision": "", "state": "OPEN",
                "statusCheckRollup": [{ "__typename": "StatusContext", "context": "ci", "state": "FAILURE" }], "title": "WIP", "url": "https://github.com/cli/cli/pull/15300"
            }
        ])
        .to_string()
    }

    #[test]
    fn account_uses_one_get_for_multiple_repositories() {
        let runner = Arc::new(FakeRunner::new([(0, r#"{"login":"OctoCat"}"#)]));
        let account = ForgeAccount::default();
        let a = Github::new(runner.clone(), "example", "a").with_account(account.clone());
        let b = Github::new(runner.clone(), "example", "b").with_account(account);
        assert_eq!(a.account_id(), Some("octocat"));
        assert_eq!(b.account_id(), Some("octocat"));
        assert_eq!(a.account_id(), Some("octocat"));
        assert_eq!(runner.argvs(), [["gh", "api", "--hostname", "github.com", "user"]]);
    }

    #[test]
    fn account_recovers_after_a_failed_lookup() {
        let runner = Arc::new(FakeRunner::new([(1, "temporarily unavailable"), (0, r#"{"login":"OctoCat"}"#)]));
        let account = ForgeAccount::default();
        let a = Github::new(runner.clone(), "example", "a").with_account(account.clone());
        let b = Github::new(runner.clone(), "example", "b").with_account(account);

        assert_eq!(a.account_id(), None);
        assert_eq!(b.account_id(), Some("octocat"));
        assert_eq!(a.account_id(), Some("octocat"));
        assert_eq!(b.account_id(), Some("octocat"));
        assert_eq!(runner.argvs(), [["gh", "api", "--hostname", "github.com", "user"]; 2]);
    }

    #[test]
    fn parses_the_list_and_drops_old_closed_ones() {
        let since = epoch_seconds("2026-11-18T00:00:00Z").unwrap();
        let prs = parse_list(&sample(), since).unwrap();
        assert_eq!(prs.iter().map(|p| p.id).collect::<Vec<_>>(), [15213, 15207, 15206, 15300]);
        let open = &prs[0];
        assert_eq!((open.state, open.build, open.author.as_str()), (PrState::Open, Some(BuildState::Running), "babakks"));
        assert_eq!((open.source.as_str(), open.target.as_str()), ("babakks/refresh", "trunk"));
        assert_eq!((prs[1].state, prs[1].comments, prs[1].build), (PrState::Declined, 1, Some(BuildState::Passed)));
        assert_eq!((prs[2].state, prs[2].approvals, prs[2].merged_at), (PrState::Merged, 1, epoch_seconds("2026-12-01T17:14:29Z")));
        assert_eq!((prs[3].state, prs[3].build), (PrState::Draft, Some(BuildState::Failed)));
        assert_eq!(parse_checks(&json!([])), None);
    }

    fn github(runner: &Arc<FakeRunner>) -> Github {
        Github::new(runner.clone(), "o", "r")
    }

    #[test]
    fn list_runs_gh_with_the_fields() {
        let list = r#"[{
            "number": 7, "state": "OPEN", "body": "Keep `code` as text.",
            "latestReviews": [
                { "author": { "login": "dina" }, "state": "APPROVED" },
                { "author": { "login": "yuna" }, "state": "PENDING" }
            ],
            "reviewRequests": [{ "login": "dina" }, { "login": "lee" }, { "slug": "release" }]
        }]"#;
        let runner = Arc::new(FakeRunner::new([(0, list)]));
        let prs = github(&runner).pull_requests().unwrap();
        assert_eq!(prs[0].description, "Keep `code` as text.");
        assert_eq!(
            prs[0].reviewers.iter().map(|r| (r.name.as_str(), r.state)).collect::<Vec<_>>(),
            [("dina", Some(ReviewState::Approved)), ("yuna", Some(ReviewState::Pending)), ("lee", None), ("release", None)]
        );
        let argvs = runner.argvs();
        assert_eq!(argvs.len(), 1);
        let argv = &argvs[0];
        assert_eq!(&argv[..9], ["gh", "pr", "list", "--state", "all", "--limit", "60", "--json", LIST_FIELDS]);
        assert_eq!(&argv[9..], ["--repo", "o/r"]);
        assert!(["body", "reviewRequests", "latestReviews"].into_iter().all(|field| argv[8].split(',').any(|name| name == field)));
    }

    #[test]
    fn create_sends_the_body_on_stdin_and_reads_the_url() {
        let runner = Arc::new(FakeRunner::new([(0, "Warning: 1 uncommitted change\nhttps://github.com/o/r/pull/42\n")]));
        let new =
            NewPullRequest { title: "A-1 thing".into(), body: "line one\n`code`".into(), source: "feature/A-1".into(), target: "main".into(), draft: true };
        let pr = github(&runner).create(&new).unwrap();
        assert_eq!((pr.id, pr.state, pr.url.as_str()), (42, PrState::Draft, "https://github.com/o/r/pull/42"));
        assert_eq!(
            runner.argvs()[0],
            ["gh", "pr", "create", "--title", "A-1 thing", "--body-file", "-", "--base", "main", "--head", "feature/A-1", "--draft", "--repo", "o/r"]
        );
        assert_eq!(runner.ran.lock().unwrap()[0].stdin.as_deref(), Some("line one\n`code`"));
    }

    #[test]
    fn actions_map_to_gh_subcommands() {
        let runner = Arc::new(FakeRunner::default());
        let forge = github(&runner);
        forge.merge(7, MergeStrategy::Merge).unwrap();
        forge.merge(7, MergeStrategy::Squash).unwrap();
        forge.merge(7, MergeStrategy::FastForward).unwrap();
        forge.approve(7).unwrap();
        forge.decline(7).unwrap();
        forge.comment(7, "LGTM").unwrap();
        let tail = ["--repo", "o/r"];
        let expected: Vec<Vec<&str>> = [
            vec!["merge", "7", "--merge"],
            vec!["merge", "7", "--squash"],
            vec!["merge", "7", "--rebase"],
            vec!["review", "7", "--approve"],
            vec!["close", "7"],
            vec!["comment", "7", "--body-file", "-"],
        ]
        .into_iter()
        .map(|mid| ["gh", "pr"].into_iter().chain(mid).chain(tail).collect())
        .collect();
        assert_eq!(runner.argvs(), expected);
        assert_eq!(runner.ran.lock().unwrap()[5].stdin.as_deref(), Some("LGTM"));
    }

    #[test]
    fn a_failing_gh_is_an_error_with_its_message() {
        let runner = Arc::new(FakeRunner::new([(1, "")]));
        let err = github(&runner).approve(1).unwrap_err();
        assert!(format!("{err:#}").contains("gh pr review 1 --approve --repo o/r"));
    }
}
