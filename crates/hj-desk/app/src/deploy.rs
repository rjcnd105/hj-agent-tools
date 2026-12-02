//! One deploy-watch poll, with no UI work. The caller runs it off the UI thread.

use crate::model::Backend;
use hj_desk_core::automation::{self, Applied, State};
use hj_desk_core::config::Config;
use hj_desk_core::forge::PullRequest;
use hj_desk_core::ticket::{TicketKey, TrackerSource};
use std::collections::{BTreeMap, BTreeSet};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Default)]
pub struct Report {
    pub rows: Vec<Row>,
    pub problem: Option<String>,
    /// The persisted state, not a plan whose save failed.
    pub state: State,
    pub moved_trackers: BTreeSet<TrackerSource>,
    pub retry: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    Moved,
    Skipped(String),
    Failed(String),
}

pub struct Row {
    pub at: u64,
    pub key: TicketKey,
    pub repo: String,
    pub pr: u64,
    pub branch: String,
    pub from: Option<String>,
    pub to: String,
    pub outcome: Outcome,
}

fn read_prs(backend: &Backend, repo: &str) -> Result<Vec<PullRequest>, String> {
    if let Some(problem) = backend.forge_problems.get(repo) {
        return Err(format!("Pull requests for {repo}: {problem}"));
    }
    let forge = backend.forges.get(repo).ok_or_else(|| format!("No forge is connected for {repo}"))?;
    forge.pull_requests().map_err(|error| format!("Pull requests for {repo}: {error:#}"))
}

pub fn poll(config: &Config, backend: &Backend, last_try: bool) -> Report {
    let mut report = Report::default();
    let mut rules = config.deploys().filter(|(_, _, rule)| rule.enabled).peekable();
    if rules.peek().is_none() {
        return report;
    }

    let loaded = State::load(&backend.automation_state);
    let mut next = loaded.clone();
    let mut histories = BTreeMap::new();
    let mut pulls = BTreeMap::new();
    // An all-repo rule cannot consume a message while one of its configured forges is unavailable.
    let repos: BTreeSet<_> = backend.forges.keys().chain(backend.forge_problems.keys()).map(String::as_str).collect();
    for (desk, project, rule) in rules {
        let Some(slack) = backend.slack.get(&desk.name) else {
            report.problem.get_or_insert_with(|| backend.slack_problems.get(&desk.name).cloned().unwrap_or_else(|| "No Slack reader is connected".into()));
            continue;
        };
        let source = TrackerSource::new(&desk.name, &project.tracker);
        let project = project.key.as_str();
        // A project without its tracker waits; the other projects' rules still run.
        let tickets = match backend.trackers.in_tracker(&source.desk, &source.id) {
            Ok(tickets) => tickets,
            Err(problem) => {
                report.problem.get_or_insert_with(|| format!("{problem:#}"));
                continue;
            }
        };
        let history = histories
            .entry((desk.name.as_str(), rule.channel.as_str()))
            .or_insert_with(|| slack.history(&rule.channel).map_err(|error| format!("Slack channel {}: {error:#}", rule.channel)));
        let messages = match history {
            Ok(messages) => messages,
            Err(problem) => {
                report.problem.get_or_insert_with(|| problem.clone());
                continue;
            }
        };
        let first_sight = !next.rules.contains(&automation::rule_key(project, rule));
        if !first_sight && !automation::pending(project, rule, messages, &next) {
            continue;
        }
        let mut prs = Vec::new();
        let needed = rule.repo.as_deref().map_or_else(|| repos.clone(), |repo| BTreeSet::from([repo]));
        let fetched = needed.into_iter().try_for_each(|repo| match pulls.entry(repo).or_insert_with(|| read_prs(backend, repo)) {
            Ok(listed) => {
                prs.extend(listed.iter().cloned().map(|pr| (repo.to_owned(), pr)));
                Ok(())
            }
            Err(problem) => Err(problem.clone()),
        });
        if let Err(problem) = fetched {
            report.problem.get_or_insert(problem);
            continue;
        }
        if automation::baseline(project, rule, messages, &prs, &mut next) {
            continue;
        }

        let mut planned = next.clone();
        let mut failed = false;
        for mv in automation::deploy_moves(project, rule, messages, &prs, &mut planned) {
            // The logged status is best-effort; apply rechecks it before writing.
            let from = tickets.ticket(&mv.key).ok().map(|ticket| ticket.status.name);
            let (outcome, result) = match automation::apply(&mv, tickets) {
                Ok(Applied::Moved) => {
                    report.moved_trackers.insert(source.clone());
                    (Outcome::Moved, "moved".into())
                }
                Ok(Applied::Skipped(reason)) => {
                    let result = format!("skipped: {reason}");
                    (Outcome::Skipped(reason), result)
                }
                Err(error) => {
                    failed = true;
                    let error = format!("{error:#}");
                    let result = format!("failed: {error}");
                    (Outcome::Failed(error), result)
                }
            };
            backend.audit.record("automation", &format!("{} → {} ({}#{}, message {})", mv.key, mv.status, mv.repo, mv.pr, mv.message), &result);
            let at = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |age| age.as_secs());
            report.rows.push(Row { at, key: mv.key, repo: mv.repo, pr: mv.pr, branch: rule.branch.clone(), from, to: mv.status, outcome });
        }
        if !failed || last_try {
            next = planned;
        } else {
            report.retry = true;
        }
    }
    report.state = if next != loaded
        && let Err(error) = next.save(&backend.automation_state)
    {
        report.problem = Some(format!("Could not save deploy watch state: {error:#}"));
        loaded
    } else {
        next
    };
    report
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::demo::{self, SLACK_ANSWER, SLACK_LOG};
    use hj_desk_core::forge::{MergeStrategy, NewPullRequest};
    use serde_json::{Value, json};
    use std::{fs, path::Path};

    const REVIEW: &str = "리뷰 중";
    const DEPLOYED: &str = "dev 반영";
    const MESSAGE: &str = "1800000100.000100";

    fn sandbox(backend: &Backend) -> &Path {
        backend.automation_state.parent().unwrap()
    }

    fn slack_reply(backend: &Backend, body: Value) {
        fs::write(sandbox(backend).join(SLACK_ANSWER), body.to_string()).unwrap();
    }

    fn announce_deploy(backend: &Backend) {
        slack_reply(backend, json!({ "ok": true, "messages": [{ "ts": MESSAGE, "text": "Deploy finished: shop dev" }] }));
    }

    fn status(backend: &Backend, key: &str) -> String {
        backend.trackers.of("ABC").unwrap().ticket(&TicketKey::parse(key).unwrap()).unwrap().status.name
    }

    fn set_status(backend: &Backend, key: &str, status: &str) {
        assert!(backend.trackers.of("ABC").unwrap().transition_to(&TicketKey::parse(key).unwrap(), status).unwrap());
    }

    fn merge_paging(backend: &Backend) {
        backend.forges["shop"].merge(7, MergeStrategy::Merge).unwrap();
    }

    fn audit(backend: &Backend) -> Vec<Value> {
        let path = sandbox(backend).join("audit.jsonl");
        if !path.exists() {
            return Vec::new();
        }
        fs::read_to_string(path).unwrap().lines().map(|line| serde_json::from_str(line).unwrap()).collect()
    }

    fn ready_to_deploy() -> (Config, Backend) {
        let (config, backend) = demo::build().unwrap();
        assert!(poll(&config, &backend, false).problem.is_none());
        merge_paging(&backend);
        announce_deploy(&backend);
        (config, backend)
    }

    #[test]
    fn first_poll_takes_a_baseline_and_moves_nothing() {
        let (config, backend) = demo::build().unwrap();
        set_status(&backend, "ABC-141", REVIEW);
        announce_deploy(&backend);
        let report = poll(&config, &backend, false);
        assert!(report.moved_trackers.is_empty() && report.rows.is_empty() && report.problem.is_none());
        assert_eq!(status(&backend, "ABC-141"), REVIEW);
        assert!(audit(&backend).is_empty());
        assert!(backend.automation_state.exists());
        assert_eq!(report.state, State::load(&backend.automation_state));
        assert_eq!(report.state.rules.len(), 1);
        assert_eq!(report.state.messages.len(), 1);
    }

    #[test]
    fn deploy_message_after_the_merge_moves_the_ticket() {
        let (config, backend) = ready_to_deploy();
        let report = poll(&config, &backend, false);
        assert_eq!(report.moved_trackers, BTreeSet::from([TrackerSource::new(demo::SHOP, "jira")]));
        assert!(!report.retry && report.problem.is_none());
        assert_eq!(status(&backend, "ABC-140"), DEPLOYED);
        let [row] = report.rows.as_slice() else { panic!("expected exactly one move") };
        assert_eq!((row.key.as_str(), row.repo.as_str(), row.pr, row.branch.as_str()), ("ABC-140", "shop", 7, "dev"));
        assert_eq!((row.from.as_deref(), row.to.as_str(), &row.outcome), (Some(REVIEW), DEPLOYED, &Outcome::Moved));
        let entries = audit(&backend);
        let [entry] = entries.as_slice() else { panic!("expected exactly one audit line") };
        assert_eq!(entry["kind"], "automation");
        assert_eq!(entry["what"], format!("ABC-140 → {DEPLOYED} (shop#7, message {MESSAGE})"));
        assert_eq!(entry["result"], "moved");
    }

    #[test]
    fn a_second_poll_and_a_restart_repeat_nothing() {
        let (config, mut backend) = ready_to_deploy();
        assert!(!poll(&config, &backend, false).moved_trackers.is_empty());
        set_status(&backend, "ABC-140", REVIEW);
        // A quiet poll need not even look for a forge.
        backend.forge_problems.insert("shop".into(), "forge must not be used again".into());
        let report = poll(&config, &backend, false);
        assert!(report.moved_trackers.is_empty() && report.rows.is_empty() && report.problem.is_none());
        assert_eq!(status(&backend, "ABC-140"), REVIEW);
        assert_eq!(audit(&backend).len(), 1);
    }

    #[test]
    fn a_lost_state_file_moves_nothing() {
        let (config, backend) = ready_to_deploy();
        assert!(!poll(&config, &backend, false).moved_trackers.is_empty());
        fs::remove_file(&backend.automation_state).unwrap();
        set_status(&backend, "ABC-140", REVIEW);
        let report = poll(&config, &backend, false);
        assert!(report.moved_trackers.is_empty() && report.rows.is_empty() && report.problem.is_none());
        assert_eq!(status(&backend, "ABC-140"), REVIEW);
        assert!(backend.automation_state.exists());
        assert_eq!(audit(&backend).len(), 1);
    }

    #[test]
    fn missing_slack_token_is_reported_and_nothing_is_read() {
        let (config, mut backend) = demo::build().unwrap();
        backend.slack.remove(demo::SHOP);
        backend.slack_problems.insert(demo::SHOP.into(), "Missing SLACK_TOKEN@Shop".into());
        let report = poll(&config, &backend, false);
        assert_eq!(report.problem.as_deref(), Some("Missing SLACK_TOKEN@Shop"));
        assert!(report.rows.is_empty() && report.moved_trackers.is_empty());
        assert!(!sandbox(&backend).join(SLACK_LOG).exists());
        assert!(!backend.automation_state.exists());
    }

    #[test]
    fn each_desk_reads_its_own_slack_history() {
        use crate::model::Slack;

        let (mut config, mut backend) = ready_to_deploy();
        let rule = config.project("ABC").unwrap().deploys[0].clone();
        config.project_mut("PAY").unwrap().deploys.push(rule);
        backend.slack_problems.insert(demo::PAY.into(), "Missing SLACK_TOKEN@Pay".into());
        let report = poll(&config, &backend, false);
        assert!(!report.moved_trackers.is_empty(), "one desk without Slack must not block another");
        assert_eq!(report.problem.as_deref(), Some("Missing SLACK_TOKEN@Pay"));

        backend.slack_problems.remove(demo::PAY);
        backend.slack.insert(demo::PAY.into(), Slack { http: backend.http.clone(), token: "demo".into() });
        let log = sandbox(&backend).join(SLACK_LOG);
        let before = fs::read_to_string(&log).unwrap().lines().count();
        assert!(poll(&config, &backend, false).problem.is_none());
        assert_eq!(fs::read_to_string(&log).unwrap().lines().count() - before, 2, "desks with the same channel id must not share reads");
    }

    #[test]
    fn a_slack_error_keeps_the_message() {
        let (config, backend) = ready_to_deploy();
        let before = fs::read(&backend.automation_state).unwrap();
        slack_reply(&backend, json!({ "ok": false, "error": "invalid_auth" }));
        let report = poll(&config, &backend, false);
        assert!(report.problem.unwrap().contains("invalid_auth"));
        assert!(report.rows.is_empty());
        assert_eq!(fs::read(&backend.automation_state).unwrap(), before);
        assert_eq!(status(&backend, "ABC-140"), REVIEW);
        announce_deploy(&backend);
        assert!(!poll(&config, &backend, false).moved_trackers.is_empty());
    }

    #[test]
    fn a_forge_problem_keeps_the_message() {
        let (config, mut backend) = ready_to_deploy();
        let before = fs::read(&backend.automation_state).unwrap();
        let forge = backend.forges.remove("shop").unwrap();
        backend.forge_problems.insert("shop".into(), "Missing forge token".into());
        let report = poll(&config, &backend, false);
        assert!(report.problem.unwrap().contains("Missing forge token"));
        assert!(report.rows.is_empty());
        assert_eq!(fs::read(&backend.automation_state).unwrap(), before);
        assert_eq!(status(&backend, "ABC-140"), REVIEW);
        backend.forge_problems.clear();
        backend.forges.insert("shop".into(), forge);
        assert!(!poll(&config, &backend, false).moved_trackers.is_empty());
    }

    #[test]
    fn a_failing_move_is_retried_and_then_given_up() {
        let (config, backend) = ready_to_deploy();
        let forge = &backend.forges["shop"];
        let pr = forge
            .create(&NewPullRequest {
                title: "Fix typo".into(),
                body: String::new(),
                source: "feature/ABC-999-typo".into(),
                target: "dev".into(),
                draft: false,
            })
            .unwrap();
        forge.merge(pr.id, MergeStrategy::Merge).unwrap();
        let before = fs::read(&backend.automation_state).unwrap();
        let first = poll(&config, &backend, false);
        assert!(!first.moved_trackers.is_empty() && first.retry);
        assert_eq!(status(&backend, "ABC-140"), DEPLOYED);
        assert_eq!(fs::read(&backend.automation_state).unwrap(), before);
        for last_try in [false, true] {
            let report = poll(&config, &backend, last_try);
            assert!(report.moved_trackers.is_empty());
            assert_eq!(report.retry, !last_try);
            assert!(report.rows.iter().any(|row| row.key.as_str() == "ABC-140" && row.outcome == Outcome::Skipped(format!("already {DEPLOYED}"))));
            assert!(
                report
                    .rows
                    .iter()
                    .any(|row| row.key.as_str() == "ABC-999" && matches!(&row.outcome, Outcome::Failed(error) if error.contains("no ticket ABC-999")))
            );
            assert_eq!(fs::read(&backend.automation_state).unwrap() != before, last_try);
        }
        assert!(poll(&config, &backend, false).rows.is_empty());
        let entries = audit(&backend);
        assert_eq!(entries.len(), 6);
        assert_eq!(entries.iter().filter(|entry| entry["result"] == "failed: no ticket ABC-999").count(), 3);
    }

    #[test]
    fn no_ticket_provider_reads_nothing() {
        let (config, mut backend) = demo::build().unwrap();
        backend.trackers.connect(demo::SHOP, ["ABC"], Err("Missing ticket provider token".into()));
        let report = poll(&config, &backend, false);
        assert_eq!(report.problem.as_deref(), Some("Missing ticket provider token"));
        assert!(report.rows.is_empty() && report.moved_trackers.is_empty());
        assert!(!sandbox(&backend).join(SLACK_LOG).exists());
        assert!(!backend.automation_state.exists());
    }
}
