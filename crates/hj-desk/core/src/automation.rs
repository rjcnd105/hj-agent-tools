//! Ticket moves the desk makes on its own: "in progress" when work starts
//! (part of the start-work plan), and "on dev" when a chat channel says the
//! deploy that carried the merge finished. Every move is checked against the
//! ticket's status right before it happens and written to a log.

use crate::config::DeployRule;
use crate::forge::{PrState, PullRequest};
use crate::ticket::{StatusCategory, TicketKey, TicketProvider};
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::io::Write;
use std::path::{Path, PathBuf};

/// One chat message, as much of it as a deploy rule reads.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Message {
    /// Unique within its channel; Slack's `ts`.
    pub id: String,
    pub text: String,
    /// Seconds since the epoch.
    pub at: i64,
}

/// What has already been acted on, so a restart or a second poll repeats nothing.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct State {
    /// `rule key@message id` of deploy messages a rule already handled.
    pub messages: BTreeSet<String>,
    /// `repo#pr->status` of pull requests whose tickets were already moved.
    pub moved: BTreeSet<String>,
    /// Keys of the rules that have taken their baseline.
    pub rules: BTreeSet<String>,
}

impl State {
    pub fn default_path() -> PathBuf {
        PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".local/state/hj-desk/automation.json")
    }

    pub fn load(path: &Path) -> Self {
        std::fs::read_to_string(path).ok().and_then(|text| serde_json::from_str(&text).ok()).unwrap_or_default()
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_string_pretty(self)?)?;
        std::fs::rename(tmp, path)?;
        Ok(())
    }
}

/// One ticket a deploy message says should move.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Move {
    pub key: TicketKey,
    pub status: String,
    pub repo: String,
    pub pr: u64,
    /// The deploy message that caused it.
    pub message: String,
}

/// What tells one rule from another in the state file. Editing any part of a
/// rule makes it a new rule, which then takes a new baseline.
pub fn rule_key(project: &str, rule: &DeployRule) -> String {
    serde_json::json!([project, rule.channel, rule.contains, rule.repo, rule.branch, rule.status]).to_string()
}

fn message_key(project: &str, rule: &DeployRule, message: &Message) -> String {
    format!("{}@{}", rule_key(project, rule), message.id)
}

fn matches(rule: &DeployRule, message: &Message) -> bool {
    message.text.to_lowercase().contains(&rule.contains.to_lowercase())
}

fn carries(rule: &DeployRule, repo: &str, pr: &PullRequest) -> bool {
    rule.repo.as_ref().is_none_or(|only| only == repo) && pr.target == rule.branch && pr.state == PrState::Merged
}

fn moved_key(project: &str, rule: &DeployRule, repo: &str, pr: &PullRequest) -> String {
    format!("{project}:{repo}#{}->{}", pr.id, rule.status)
}

/// The project's tickets a pull request names, in its branch first and then
/// its title. A rule's status belongs to its project, so the tickets of
/// another project named beside them are that project's rules' to move.
fn keys(project: &str, pr: &PullRequest) -> Vec<TicketKey> {
    let mut keys = TicketKey::find_all(&pr.source);
    for key in TicketKey::find_all(&pr.title) {
        if !keys.contains(&key) {
            keys.push(key);
        }
    }
    keys.retain(|key| key.project() == project);
    keys
}

/// Whether another pull request of the rule still holds work on this ticket
/// that has not gone out by `at`: one still open, or one merged later. The
/// ticket then moves with that pull request's deploy, the last of its work.
/// If that pull request is declined instead, the ticket is left for a person.
fn held(rule: &DeployRule, key: &TicketKey, own: (&str, u64), prs: &[(String, PullRequest)], at: Option<i64>) -> bool {
    prs.iter().any(|(repo, pr)| {
        (repo.as_str(), pr.id) != own
            && rule.repo.as_ref().is_none_or(|only| only == repo)
            && pr.target == rule.branch
            && match pr.state {
                PrState::Open | PrState::Draft => true,
                PrState::Merged => at.is_some_and(|at| pr.merged_at.is_some_and(|merged| merged > at)),
                PrState::Declined => false,
            }
            && keys(key.project(), pr).contains(key)
    })
}

/// A ticket whose pull request is merged and waits for the rule's deploy message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Waiting {
    pub key: TicketKey,
    /// Where the deploy message will move it.
    pub status: String,
    pub repo: String,
    pub pr: u64,
    pub merged_at: Option<i64>,
}

/// What a rule will move at its next deploy message. Nothing for a rule that
/// is off or has no baseline yet: its first poll marks what is already there.
pub fn waiting(project: &str, rule: &DeployRule, prs: &[(String, PullRequest)], state: &State) -> Vec<Waiting> {
    if !rule.enabled || !state.rules.contains(&rule_key(project, rule)) {
        return Vec::new();
    }
    prs.iter()
        .filter(|(repo, pr)| carries(rule, repo, pr) && !state.moved.contains(&moved_key(project, rule, repo, pr)))
        .flat_map(|(repo, pr)| {
            keys(project, pr).into_iter().map(move |key| Waiting { key, status: rule.status.clone(), repo: repo.clone(), pr: pr.id, merged_at: pr.merged_at })
        })
        .filter(|waiting| !held(rule, &waiting.key, (&waiting.repo, waiting.pr), prs, None))
        .collect()
}

/// The first sight of a rule, on turning it on or after the state file is
/// lost: everything already there counts as handled and nothing moves. The
/// deploy messages in the channel are marked, and so is every pull request
/// the newest of them carried. With no deploy message to date them by, every
/// merged pull request is marked. Returns whether this was the first sight;
/// when it is, make no move in this poll.
pub fn baseline(project: &str, rule: &DeployRule, messages: &[Message], prs: &[(String, PullRequest)], state: &mut State) -> bool {
    if !rule.enabled || !state.rules.insert(rule_key(project, rule)) {
        return false;
    }
    let deploys: Vec<&Message> = messages.iter().filter(|message| matches(rule, message)).collect();
    let newest = deploys.iter().map(|message| message.at).max();
    state.messages.extend(deploys.into_iter().map(|message| message_key(project, rule, message)));
    for (repo, pr) in prs {
        if carries(rule, repo, pr) && newest.is_none_or(|at| pr.merged_at.is_none_or(|merged| merged <= at)) {
            state.moved.insert(moved_key(project, rule, repo, pr));
        }
    }
    true
}

/// Whether the channel holds a deploy message this rule has not handled, so
/// the pull requests need not be listed when it does not.
pub fn pending(project: &str, rule: &DeployRule, messages: &[Message], state: &State) -> bool {
    rule.enabled && messages.iter().any(|message| matches(rule, message) && !state.messages.contains(&message_key(project, rule, message)))
}

/// The moves a project's rule calls for on its channel's messages. A deploy message covers every
/// pull request of the rule's repository that merged into the rule's branch
/// before the message was posted and has not been handled. A ticket with more
/// work on the way to that branch waits for the last of it. `prs` pairs each
/// pull request with its repository id. Marks what it consumed in `state`, so
/// plan on a copy and keep it only once the moves are applied.
pub fn deploy_moves(project: &str, rule: &DeployRule, messages: &[Message], prs: &[(String, PullRequest)], state: &mut State) -> Vec<Move> {
    let mut moves = Vec::new();
    if !rule.enabled {
        return moves;
    }
    for message in messages {
        if !matches(rule, message) || !state.messages.insert(message_key(project, rule, message)) {
            continue;
        }
        for (repo, pr) in prs {
            let merged_before = pr.merged_at.is_some_and(|at| at <= message.at);
            if !carries(rule, repo, pr) || !merged_before || !state.moved.insert(moved_key(project, rule, repo, pr)) {
                continue;
            }
            let free = keys(project, pr).into_iter().filter(|key| !held(rule, key, (repo, pr.id), prs, Some(message.at)));
            moves.extend(free.map(|key| Move { key, status: rule.status.clone(), repo: repo.clone(), pr: pr.id, message: message.id.clone() }));
        }
    }
    moves
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Applied {
    Moved,
    /// Left alone, and why.
    Skipped(String),
}

/// Makes one move after reading the ticket again: a ticket already there, or
/// already done, stays where it is.
pub fn apply(mv: &Move, tickets: &dyn TicketProvider) -> Result<Applied> {
    let now = tickets.ticket(&mv.key)?.status;
    if now.name.eq_ignore_ascii_case(&mv.status) {
        return Ok(Applied::Skipped(format!("already {}", now.name)));
    }
    if now.category == StatusCategory::Done {
        return Ok(Applied::Skipped(format!("already done ({})", now.name)));
    }
    if tickets.transition_to(&mv.key, &mv.status)? {
        Ok(Applied::Moved)
    } else {
        Ok(Applied::Skipped(format!("no transition from {} to {}", now.name, mv.status)))
    }
}

/// The desk's log of what it did on its own and what was asked of it: one JSON
/// object per line.
pub struct Audit {
    path: PathBuf,
}

impl Audit {
    pub fn new(path: PathBuf) -> Self {
        Self { path }
    }

    pub fn default_path() -> PathBuf {
        PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".local/state/hj-desk/audit.jsonl")
    }

    pub fn record(&self, kind: &str, what: &str, result: &str) {
        let at = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
        let line = serde_json::json!({ "at": at, "kind": kind, "what": what, "result": result });
        if let Some(dir) = self.path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        // A log line that cannot be written must not stop the action it describes.
        if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(&self.path) {
            let _ = writeln!(file, "{line}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixture;

    fn pr(id: u64, source: &str, target: &str, merged_at: Option<i64>) -> PullRequest {
        PullRequest {
            id,
            title: String::new(),
            source: source.into(),
            target: target.into(),
            state: if merged_at.is_some() { PrState::Merged } else { PrState::Open },
            url: String::new(),
            author: String::new(),
            author_id: None,
            description: String::new(),
            reviewers: Vec::new(),
            approvals: 0,
            comments: 0,
            build: None,
            merged_at,
            updated_at: None,
        }
    }

    /// One channel carries every service's pipeline, and a deploy says "started" before "finished".
    /// The rule's text picks out one service's finished line and nothing else.
    #[test]
    fn a_shared_deploy_channel_moves_only_on_the_named_services_finished_line() {
        let rule = DeployRule {
            channel: "C1".into(),
            contains: "[배포완료]-[DEV] apne2-dev-shop-api".into(),
            repo: Some("app".into()),
            branch: "dev".into(),
            status: "dev 반영".into(),
            enabled: true,
        };
        let prs = vec![("app".to_owned(), pr(1, "feature/ABC-134-login", "dev", Some(100)))];
        let line = |id: &str, head: &str, at| Message { id: id.into(), text: format!(":white_check_mark: {head}\n상태: 2026-12-02 22:17:53 KST"), at };
        let noise = [
            line("1.0", "[배포시작]-[DEV] apne2-dev-shop-api", 150),
            line("2.0", "[빌드성공]-[DEV] apne2-dev-shop-api", 160),
            line("3.0", "[배포완료]-[DEV] apne2-dev-mail-api", 170),
            line("4.0", "[배포완료]-[PRD] apne2-prd-shop-api", 180),
        ];
        let mut state = State::default();
        assert!(deploy_moves("ABC", &rule, &noise, &prs, &mut state).is_empty());
        let done = [line("5.0", "[배포완료]-[DEV] apne2-dev-shop-api", 200)];
        let moved: Vec<String> = deploy_moves("ABC", &rule, &done, &prs, &mut state).into_iter().map(|mv| mv.key.to_string()).collect();
        assert_eq!(moved, ["ABC-134"]);
    }

    #[test]
    fn deploy_message_moves_tickets_merged_before_it_once() {
        let rule = DeployRule {
            channel: "C1".into(),
            contains: "Deploy finished".into(),
            repo: Some("app".into()),
            branch: "dev".into(),
            status: "dev 반영".into(),
            enabled: true,
        };
        let prs = vec![
            ("app".to_owned(), pr(1, "feature/ABC-134,ABC-135-login", "dev", Some(100))),
            ("app".to_owned(), pr(2, "feature/ABC-136-late", "dev", Some(300))),
            ("app".to_owned(), pr(3, "feature/ABC-140-open", "dev", None)),
            ("app".to_owned(), pr(4, "feature/ABC-141-main", "main", Some(100))),
            ("other".to_owned(), pr(5, "feature/PAY-21-x", "dev", Some(100))),
        ];
        let messages = [
            Message { id: "1.0".into(), text: "build started".into(), at: 150 },
            Message { id: "2.0".into(), text: "✅ deploy FINISHED for dev".into(), at: 200 },
        ];
        let mut state = State::default();
        assert!(
            deploy_moves("ABC", &DeployRule { enabled: false, ..rule.clone() }, &messages, &prs, &mut state).is_empty(),
            "a rule that is off moves nothing"
        );
        assert!(state.messages.is_empty(), "and leaves the message for when it is on again");
        let moves = deploy_moves("ABC", &rule, &messages, &prs, &mut state);
        assert_eq!(moves.iter().map(|m| m.key.as_str()).collect::<Vec<_>>(), ["ABC-134", "ABC-135"]);
        assert!(deploy_moves("ABC", &rule, &messages, &prs, &mut state).is_empty(), "the same message acts once");

        // The next deploy carries the pull request that merged after the first.
        let later = [Message { id: "3.0".into(), text: "deploy finished".into(), at: 400 }];
        let moves = deploy_moves("ABC", &rule, &later, &prs, &mut state);
        assert_eq!(moves.iter().map(|m| m.key.as_str()).collect::<Vec<_>>(), ["ABC-136"]);
    }

    fn rule() -> DeployRule {
        DeployRule {
            channel: "C1".into(),
            contains: "deploy finished".into(),
            repo: Some("app".into()),
            branch: "dev".into(),
            status: "dev 반영".into(),
            enabled: true,
        }
    }

    fn deploy(id: &str, at: i64) -> Message {
        Message { id: id.into(), text: "Deploy finished".into(), at }
    }

    #[test]
    fn one_message_serves_two_rules_of_a_channel() {
        let pay = DeployRule { repo: Some("pay".into()), ..rule() };
        let prs = vec![("app".to_owned(), pr(1, "feature/ABC-134-a", "dev", Some(100))), ("pay".to_owned(), pr(1, "feature/PAY-21-b", "dev", Some(100)))];
        let mut state = State::default();
        let keys = |moves: Vec<Move>| moves.into_iter().map(|m| m.key.to_string()).collect::<Vec<_>>();
        assert_eq!(keys(deploy_moves("ABC", &rule(), &[deploy("1.0", 200)], &prs, &mut state)), ["ABC-134"]);
        assert_eq!(keys(deploy_moves("PAY", &pay, &[deploy("1.0", 200)], &prs, &mut state)), ["PAY-21"]);
    }

    #[test]
    fn a_rule_moves_only_its_own_projects_tickets() {
        // One branch for tickets of two projects, and both projects call the status the same.
        let prs = vec![("app".to_owned(), pr(1, "feature/ABC-134,PAY-21-checkout", "dev", Some(100)))];
        let mut state = State::default();
        let keys = |moves: Vec<Move>| moves.into_iter().map(|m| m.key.to_string()).collect::<Vec<_>>();
        baseline("ABC", &rule(), &[], &[], &mut state);
        assert_eq!(waiting("ABC", &rule(), &prs, &state).iter().map(|w| w.key.as_str()).collect::<Vec<_>>(), ["ABC-134"]);
        assert_eq!(keys(deploy_moves("ABC", &rule(), &[deploy("1.0", 200)], &prs, &mut state)), ["ABC-134"]);
        assert_eq!(
            keys(deploy_moves("PAY", &rule(), &[deploy("1.0", 200)], &prs, &mut state)),
            ["PAY-21"],
            "the other project's rule still has its ticket to move"
        );
        assert!(deploy_moves("OPS", &rule(), &[deploy("1.0", 200)], &prs, &mut state).is_empty());
    }

    #[test]
    fn a_ticket_moves_with_the_last_of_its_pull_requests() {
        let keys = |moves: Vec<Move>| moves.into_iter().map(|m| m.key.to_string()).collect::<Vec<_>>();
        // ABC-134 has a follow-up still open when its first pull request goes out. ABC-135's other one targets main.
        let mut prs = vec![
            ("app".to_owned(), pr(1, "feature/ABC-134,ABC-135-a", "dev", Some(100))),
            ("app".to_owned(), pr(2, "feature/ABC-134-follow-up", "dev", None)),
            ("app".to_owned(), pr(3, "release/ABC-135", "main", None)),
        ];
        let mut state = State::default();
        baseline("ABC", &rule(), &[], &[], &mut state);
        assert_eq!(waiting("ABC", &rule(), &prs, &state).iter().map(|w| w.key.as_str()).collect::<Vec<_>>(), ["ABC-135"]);
        assert_eq!(keys(deploy_moves("ABC", &rule(), &[deploy("1.0", 200)], &prs, &mut state)), ["ABC-135"]);
        prs[1] = ("app".to_owned(), pr(2, "feature/ABC-134-follow-up", "dev", Some(300)));
        assert_eq!(keys(deploy_moves("ABC", &rule(), &[deploy("1.0", 200), deploy("2.0", 400)], &prs, &mut state)), ["ABC-134"]);

        // The same holds when the follow-up merged, but only after the deploy.
        let mut state = State::default();
        assert_eq!(keys(deploy_moves("ABC", &rule(), &[deploy("1.0", 200)], &prs, &mut state)), ["ABC-135"]);
        assert_eq!(keys(deploy_moves("ABC", &rule(), &[deploy("2.0", 400)], &prs, &mut state)), ["ABC-134"]);
    }

    #[test]
    fn a_merged_pull_request_waits_until_its_deploy_message() {
        let prs = vec![
            ("app".to_owned(), pr(1, "feature/ABC-134-deployed", "dev", Some(100))),
            ("app".to_owned(), pr(2, "feature/ABC-135,ABC-136-waiting", "dev", Some(300))),
        ];
        let mut state = State::default();
        assert!(waiting("ABC", &rule(), &prs, &state).is_empty(), "a rule with no baseline would list everything ever merged");
        baseline("ABC", &rule(), &[deploy("1.0", 200)], &prs, &mut state);
        let waits = waiting("ABC", &rule(), &prs, &state);
        assert_eq!(waits.iter().map(|w| (w.key.as_str(), w.pr, w.merged_at)).collect::<Vec<_>>(), [("ABC-135", 2, Some(300)), ("ABC-136", 2, Some(300))]);
        assert_eq!(waits[0].status, "dev 반영");
        assert!(waiting("ABC", &DeployRule { enabled: false, ..rule() }, &prs, &state).is_empty());
        deploy_moves("ABC", &rule(), &[deploy("1.0", 200), deploy("2.0", 400)], &prs, &mut state);
        assert!(waiting("ABC", &rule(), &prs, &state).is_empty());
    }

    #[test]
    fn a_rule_seen_for_the_first_time_moves_nothing() {
        let prs = vec![
            ("app".to_owned(), pr(1, "feature/ABC-134-deployed", "dev", Some(100))),
            ("app".to_owned(), pr(2, "feature/ABC-135-waiting", "dev", Some(300))),
        ];
        let seen = [deploy("1.0", 200)];
        let mut state = State::default();
        assert!(!baseline("ABC", &DeployRule { enabled: false, ..rule() }, &seen, &prs, &mut state), "a rule that is off takes no baseline");
        assert!(pending("ABC", &rule(), &seen, &state));
        assert!(baseline("ABC", &rule(), &seen, &prs, &mut state));
        assert!(!pending("ABC", &rule(), &seen, &state));
        assert!(deploy_moves("ABC", &rule(), &seen, &prs, &mut state).is_empty(), "what was there at first sight is handled");
        assert!(!baseline("ABC", &rule(), &seen, &prs, &mut state), "a rule takes one baseline");

        // The pull request merged after the last deploy seen moves with the next one; the older one never does.
        let next = [deploy("1.0", 200), deploy("2.0", 400)];
        assert!(pending("ABC", &rule(), &next, &state));
        let moves = deploy_moves("ABC", &rule(), &next, &prs, &mut state);
        assert_eq!(moves.iter().map(|m| m.key.as_str()).collect::<Vec<_>>(), ["ABC-135"]);

        // With no deploy message to date them by, every merged pull request counts as deployed.
        let mut blind = State::default();
        assert!(baseline("ABC", &rule(), &[], &prs, &mut blind));
        assert!(deploy_moves("ABC", &rule(), &next, &prs, &mut blind).is_empty());

        // An edited rule is a new rule.
        let edited = DeployRule { status: "QA".into(), ..rule() };
        assert!(baseline("ABC", &edited, &next, &prs, &mut state));
    }

    #[test]
    fn old_state_files_load() {
        let state: State = serde_json::from_str(r#"{"messages":["C1:1.0"],"moved":[]}"#).unwrap();
        assert!(state.rules.is_empty());
    }

    #[test]
    fn apply_checks_the_ticket_first() {
        let tickets = fixture::Tickets::new(vec![
            fixture::ticket("ABC-1", "a", "진행 중", None),
            fixture::ticket("ABC-2", "b", "dev 반영", None),
            fixture::ticket("ABC-3", "c", "완료", None),
        ]);
        let mv = |key: &str| Move { key: TicketKey::parse(key).unwrap(), status: "dev 반영".into(), repo: "app".into(), pr: 1, message: "m".into() };
        assert_eq!(apply(&mv("ABC-1"), &tickets).unwrap(), Applied::Moved);
        assert_eq!(tickets.ticket(&TicketKey::parse("ABC-1").unwrap()).unwrap().status.name, "dev 반영");
        assert!(matches!(apply(&mv("ABC-2"), &tickets).unwrap(), Applied::Skipped(_)));
        assert!(matches!(apply(&mv("ABC-3"), &tickets).unwrap(), Applied::Skipped(_)));
        assert!(apply(&mv("ABC-9"), &tickets).is_err());
    }
}
