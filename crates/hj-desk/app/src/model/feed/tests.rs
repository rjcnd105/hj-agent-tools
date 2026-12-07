use super::*;
use crate::demo;
use crate::model::RepoData;
use anyhow::bail;
use hj_desk_core::config::{Desk, DeskTracker};
use hj_desk_core::feed::FeedKind;
use hj_desk_core::{fixture, ticket::TrackerSource};
use hj_desk_providers::{
    bitbucket::Bitbucket,
    http::{Http, Method, Request},
    jira::Jira,
    linear::Linear,
};
use serde_json::{Value, json};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex};

const NOW: i64 = 1_800_000_000;

#[derive(Default)]
struct Probe {
    calls: Mutex<Vec<String>>,
    busy: AtomicUsize,
    peak: AtomicUsize,
    fail_repo: AtomicBool,
    attributed_jira: bool,
}

impl Http for Probe {
    fn send(&self, request: &Request) -> Result<Value> {
        self.calls.lock().unwrap().push(request.url.clone());
        let busy = self.busy.fetch_add(1, Relaxed) + 1;
        self.peak.fetch_max(busy, Relaxed);
        std::thread::sleep(std::time::Duration::from_millis(4));
        self.busy.fetch_sub(1, Relaxed);
        if request.url.ends_with("/comment?orderBy=-created&maxResults=3&expand=renderedBody") {
            assert_eq!(request.method, Method::Get);
            let comments = if request.url.contains("/issue/IN-1/") && self.attributed_jira {
                vec![
                    json!({"id":"mine","author":{"accountId":"viewer"},"created":time::iso_utc(NOW - 1),"body":"Mine"}),
                    json!({"id":"other","author":{"accountId":"other"},"created":time::iso_utc(NOW - 1),"body":"Other"}),
                ]
            } else if request.url.contains("/issue/IN-1/") {
                vec![json!({"id":"one","author":{"displayName":"QA"},"created":time::iso_utc(NOW - 1),"body":"Old site comment"})]
            } else {
                Vec::new()
            };
            return Ok(json!({"comments": comments}));
        }
        if request.url.ends_with("/pullrequests/activity?pagelen=40") {
            assert_eq!(request.method, Method::Get);
            if self.fail_repo.load(Relaxed) {
                bail!("unavailable");
            }
            return Ok(json!({"values":[{"comment": {
                "id":9, "created_on": time::iso_utc(NOW), "pull_request":{"id":1}, "content":{"raw":"A review note"}
            }}]}));
        }
        if request.url.ends_with("/myself") {
            assert_eq!(request.method, Method::Get);
            return Ok(json!({"accountId":"viewer"}));
        }
        assert_eq!(request.method, Method::Post);
        let body = request.body.as_ref().unwrap();
        if request.url.ends_with("/search/jql") {
            let query = body["jql"].as_str().unwrap();
            assert!(query.contains("assignee = currentUser()") && query.contains("watcher = currentUser()"));
            return Ok(json!({"issues":[]}));
        }
        if body["query"].as_str().unwrap().starts_with("query SummaryIssues") {
            assert_eq!(body["variables"]["filter"]["or"], json!([{"assignee":{"isMe":{"eq":true}}},{"subscribers":{"some":{"isMe":{"eq":true}}}}]));
            return Ok(json!({"data":{"issues":{"nodes":[]}}}));
        }
        assert!(body["query"].as_str().unwrap().starts_with("query RecentComments"));
        Ok(json!({"data":{"comments":{"nodes":[]}}}))
    }
}

fn jira(probe: &Arc<Probe>, desk: &str, config: &mut Config, backend: &mut Backend) -> TrackerSource {
    let host = format!("https://{desk}.example.test");
    config.desk_mut(desk).unwrap().trackers.push(DeskTracker::new("jira", Tracker::jira(&host, "demo@example.test")));
    backend.trackers.add_desk(desk);
    backend.trackers.connect_tracker(desk, "jira", Ok(Arc::new(Jira::new(probe.clone(), &host, "demo@example.test", "fake", None))));
    TrackerSource::new(desk, "jira")
}

fn view_ticket(id: u32) -> Ticket {
    Ticket { updated: time::iso_utc(NOW - i64::from(id)), comment_count: 1, parent: None, ..fixture::ticket(&format!("IN-{id}"), "Title", "할 일", None) }
}

#[derive(Default)]
struct SlackProbe {
    calls: Mutex<Vec<String>>,
    mention_scope_missing: AtomicBool,
    left_group_dm: AtomicBool,
}

impl Http for SlackProbe {
    fn send(&self, request: &Request) -> Result<Value> {
        assert_eq!(request.method, Method::Get);
        assert!(request.body.is_none());
        let method = request.url.strip_prefix("https://slack.com/api/").unwrap().split('?').next().unwrap();
        self.calls.lock().unwrap().push(method.to_owned());
        Ok(match method {
            "auth.test" => json!({"ok":true,"user_id":"U1","url":"https://example.slack.com/","team":"Fixture"}),
            "search.messages" if self.mention_scope_missing.load(Relaxed) => json!({"ok":false,"error":"missing_scope"}),
            "search.messages" => json!({"ok":true,"messages":{"matches":[
                {"ts":format!("{}.000001",NOW-10),"channel":{"id":"C1","name":"inbox"},"user":"U2","text":"Mention <@U1>"},
                {"ts":format!("{}.000002",NOW-15),"channel":{"id":"D1","is_im":true},"user":"U2","text":"Same message through search"},
                {"ts":format!("{}.000001",NOW-86_401),"channel":{"id":"C1","name":"inbox"},"text":"Outside one day"}
            ]}}),
            "conversations.list" if self.left_group_dm.load(Relaxed) => json!({"ok":true,"channels":[]}),
            "conversations.list" => json!({"ok":true,"channels":[{"id":"D1","is_mpim":true}]}),
            "conversations.history" => {
                assert!(request.url.contains(&format!("oldest={}", NOW - 86_400)));
                json!({"ok":true,"messages":[{"user":"U2","text":"A private message","ts":format!("{}.000002",NOW-15)}]})
            }
            "users.info" => json!({"ok":true,"user":{"real_name":"Test sender"}}),
            _ => panic!("Unexpected method {method}"),
        })
    }
}

#[test]
fn slack_is_scoped_cooled_down_rule_filtered_and_not_saved_to_disk() {
    let (mut config, mut backend) = demo::build().unwrap();
    let slack = Arc::new(SlackProbe::default());
    backend.slack.insert(demo::PAY.into(), Slack { http: slack.clone(), token: "xoxp-fixture".into() });
    config.summary.days = 1;
    let snapshot = Snapshot::default();
    let tickets = BTreeMap::<TrackerSource, Vec<Ticket>>::new();
    let run = |config: &Config, refresh: &FeedRefresh, now, desk: &str| {
        let only = FeedOrigin::Slack(desk.into());
        load_feed(config, &backend, FeedRequest { active_desk: desk, tickets: &tickets, snapshot: &snapshot, previous: refresh, only: Some(&only), now })
    };
    let first = run(&config, &FeedRefresh::default(), NOW, demo::PAY);
    let kinds: Vec<_> = first.items.iter().map(|item| &item.kind).collect();
    assert_eq!(kinds, [&FeedKind::SlackMention, &FeedKind::SlackDm]);
    assert_eq!(first.items[0].excerpt, "Mention @you");
    assert_eq!(first.items[1].url, format!("https://example.slack.com/archives/D1/p{}000002", NOW - 15));
    assert!(first.items.iter().all(|item| item.desk == demo::PAY));
    let methods = || std::mem::take(&mut *slack.calls.lock().unwrap());
    assert_eq!(methods(), ["auth.test", "search.messages", "conversations.list", "conversations.history", "users.info"]);

    let quiet = load_feed(
        &config,
        &backend,
        FeedRequest { active_desk: demo::PAY, tickets: &tickets, snapshot: &snapshot, previous: &first, only: None, now: NOW + 1 },
    );
    assert_eq!(quiet.items, first.items);
    assert!(methods().is_empty());

    let mut live = Snapshot::default();
    first.apply(&mut live);
    let mut cold = Snapshot::default();
    copy_for_desk(&live, &mut cold, &config, config.desk(demo::PAY).unwrap());
    assert!(cold.feed.is_empty());
    assert!(cold.feed_connections.values().all(|connection| *connection != FeedConnection::Slack));
    assert!(FeedRefresh::restore_after_connect(&config, &backend, [FeedRefresh::cached_snapshot(&live)], NOW).items.is_empty());

    config.summary.include_slack_dms = false;
    let mentions = run(&config, &first, NOW, demo::PAY);
    assert_eq!(mentions.items.len(), 2, "a DM mention remains visible with DMs disabled");
    assert!(mentions.items.iter().all(|item| item.kind == FeedKind::SlackMention));
    assert_eq!(methods(), ["auth.test", "search.messages"]);
    config.summary.include_slack_mentions = false;
    let off = run(&config, &mentions, NOW, demo::PAY);
    assert!(off.items.is_empty());
    assert!(methods().is_empty());
}

#[test]
fn slack_dm_refresh_removes_cards_for_a_departed_group_after_a_complete_listing() {
    let (mut config, mut backend) = demo::build().unwrap();
    config.summary.days = 1;
    config.summary.include_slack_mentions = false;
    let slack = Arc::new(SlackProbe::default());
    backend.slack.insert(demo::PAY.into(), Slack { http: slack.clone(), token: "xoxp-fixture".into() });
    let target = FeedOrigin::Slack(demo::PAY.into());
    let run = |previous: &FeedRefresh| {
        load_feed(
            &config,
            &backend,
            FeedRequest { active_desk: demo::PAY, tickets: &BTreeMap::new(), snapshot: &Snapshot::default(), previous, only: Some(&target), now: NOW },
        )
    };

    let first = run(&FeedRefresh::default());
    assert_eq!(first.items.len(), 1);
    assert_eq!(first.items[0].title, "Group DM");
    slack.calls.lock().unwrap().clear();
    slack.left_group_dm.store(true, Relaxed);
    assert!(run(&first).items.is_empty(), "the former group's message is still within lookback, but no longer accessible");
    assert_eq!(*slack.calls.lock().unwrap(), ["auth.test", "conversations.list"]);
}

#[test]
fn slack_dm_refresh_rotates_within_and_across_pages_without_dropping_skipped_cards() {
    #[derive(Default)]
    struct Inbox {
        stage: AtomicUsize,
        calls: Mutex<Vec<String>>,
    }
    impl Http for Inbox {
        fn send(&self, request: &Request) -> Result<Value> {
            assert_eq!(request.method, Method::Get);
            assert!(request.body.is_none());
            let api = request.url.strip_prefix("https://slack.com/api/").unwrap();
            self.calls.lock().unwrap().push(api.into());
            let (method, params) = api.split_once('?').unwrap_or((api, ""));
            let channel = |id| json!({"id":format!("D{id}"),"is_im":true});
            let stage = self.stage.load(Relaxed);
            Ok(match method {
                "auth.test" => {
                    let user = if stage < 6 { "U1" } else { "U9" };
                    json!({"ok":true,"user_id":user,"url":"https://example.slack.com/"})
                }
                "conversations.list" if params.ends_with("&cursor=page%2B2%3D") => match stage {
                    2 => json!({"ok":true,"channels":[channel(10)]}),
                    5 => json!({"ok":true,"channels":[]}),
                    8 => json!({"ok":false,"error":"invalid_cursor"}),
                    _ => panic!("Unexpected next page at refresh {stage}"),
                },
                "conversations.list" if stage == 9 => {
                    assert!(!params.contains("cursor="));
                    json!({"ok":true,"channels":[]})
                }
                "conversations.list" => {
                    assert_eq!(params, "types=im,mpim&exclude_archived=true&limit=20");
                    json!({"ok":true,"channels":(0..10).map(channel).collect::<Vec<_>>(),"response_metadata":{"next_cursor":"page+2="}})
                }
                "conversations.history" => {
                    let id = params.strip_prefix("channel=D").unwrap().split('&').next().unwrap().parse::<i64>().unwrap();
                    let messages = if id >= 9 || (id == 0 && stage < 3) {
                        vec![json!({"user":"U2","text":format!("Message {id}"),"ts":format!("{}.000001", NOW - 20 + id)})]
                    } else {
                        Vec::new()
                    };
                    json!({"ok":true,"messages":messages})
                }
                "users.info" => json!({"ok":true,"user":{"real_name":"Test sender"}}),
                _ => panic!("Unexpected Slack method {method}"),
            })
        }
    }
    let (mut config, mut backend) = demo::build().unwrap();
    config.summary.include_slack_mentions = false;
    let mock = Arc::new(Inbox::default());
    backend.slack.insert(demo::PAY.into(), Slack { http: mock.clone(), token: "xoxp-fixture".into() });
    let target = FeedOrigin::Slack(demo::PAY.into());
    let mut previous = FeedRefresh::default();
    for (stage, (expected, history_calls)) in [
        (&["Message 0"][..], 8),
        (&["Message 9", "Message 0"][..], 2),
        (&["Message 10", "Message 9", "Message 0"][..], 1),
        (&["Message 10", "Message 9"][..], 8),
        (&["Message 10", "Message 9"][..], 2),
        (&["Message 9"][..], 0), // Remove only D10 after the complete sweep.
        (&[][..], 8),            // Account changed.
        (&["Message 9"][..], 2),
        (&["Message 9"][..], 0), // Invalid cursor is not evidence of removal.
        (&[][..], 0),            // A fresh, complete listing is.
    ]
    .into_iter()
    .enumerate()
    {
        mock.stage.store(stage, Relaxed);
        previous = load_feed(
            &config,
            &backend,
            FeedRequest {
                active_desk: demo::PAY,
                tickets: &BTreeMap::new(),
                snapshot: &Snapshot::default(),
                previous: &previous,
                only: Some(&target),
                now: NOW + stage as i64,
            },
        );
        let excerpts: Vec<_> = previous.items.iter().map(|item| item.excerpt.as_str()).collect();
        assert_eq!(excerpts, expected, "refresh {stage}");
        let calls = std::mem::take(&mut *mock.calls.lock().unwrap());
        assert_eq!(calls.iter().filter(|url| url.starts_with("conversations.list?")).count(), 1);
        assert_eq!(calls.iter().filter(|url| url.starts_with("conversations.history?")).count(), history_calls);
    }
}

#[test]
fn slack_scope_warning_preserves_dms_and_other_summary_sources() {
    let (mut config, mut backend) = demo::build().unwrap();
    let slack = Arc::new(SlackProbe::default());
    slack.mention_scope_missing.store(true, Relaxed);
    backend.slack.insert(demo::PAY.into(), Slack { http: slack, token: "xoxp-fixture".into() });
    backend.slack.get_mut(demo::SHOP).unwrap().token = "xoxb-fixture".into();
    config.summary.days = 1;
    let probe = Arc::new(Probe::default());
    config.desk_mut(demo::PAY).unwrap().projects.clear();
    let source = jira(&probe, demo::PAY, &mut config, &mut backend);
    let tickets = BTreeMap::from([(source, vec![view_ticket(1)])]);
    let result = load_feed(
        &config,
        &backend,
        FeedRequest { active_desk: demo::PAY, tickets: &tickets, snapshot: &Snapshot::default(), previous: &FeedRefresh::default(), only: None, now: NOW },
    );
    assert!(result.slack_problem(demo::PAY).unwrap().contains("search:read"));
    assert!(result.slack_problem(demo::SHOP).unwrap().contains("xoxp-"));
    assert!(result.items.iter().any(|item| item.kind == FeedKind::SlackDm));
    assert!(result.items.iter().any(|item| item.kind == FeedKind::TicketComment));
}

#[test]
fn manual_summary_discovers_assignments_and_uses_fresh_ticket_data() {
    #[derive(Default)]
    struct AssignmentProbe(AtomicUsize);
    impl Http for AssignmentProbe {
        fn send(&self, request: &Request) -> Result<Value> {
            let stage = self.0.load(Relaxed);
            let at = time::iso_utc(NOW + stage as i64);
            if request.url.ends_with("/search/jql") {
                let row = |key: &str, title: &str, status: &str, total| {
                    json!({"key":key,"fields":{
                        "summary":title,"updated":at,"status":{"name":status,"statusCategory":{"key":"new"}},"comment":{"total":total}
                    }})
                };
                let mut rows = vec![row("SYN-1", "Discovered title", "Open", stage)];
                if stage > 0 {
                    let status = if stage == 1 { "Open" } else { "Review" };
                    rows.push(row("SYN-2", "Newly discovered", status, stage));
                }
                return Ok(json!({"issues":rows}));
            }
            assert_eq!(request.method, Method::Get);
            if stage == 0 {
                return Ok(json!({"comments":[]}));
            }
            let number = if request.url.contains("/SYN-1/") { 1 } else { 2 };
            Ok(json!({"comments":[{"id":stage.to_string(),"created":at,"body":format!("Fresh comment {number}")}]}))
        }
    }

    let (mut config, mut backend) = demo::build().unwrap();
    config.repos.clear();
    config.desks = vec![Desk {
        name: "fixture".into(),
        trackers: vec![DeskTracker::new("jira", Tracker::jira("https://tracker.example.test", "fixture@example.test"))],
        projects: vec![hj_desk_core::config::Project { key: "SYN".into(), tracker: "jira".into(), ..Default::default() }],
        ..Desk::default()
    }];
    let probe = Arc::new(AssignmentProbe::default());
    backend.trackers.connect_tracker(
        "fixture",
        "jira",
        Ok(Arc::new(Jira::new(probe.clone(), "https://tracker.example.test", "fixture@example.test", "fake", None))),
    );
    let source = TrackerSource::new("fixture", "jira");
    let stale = Ticket { updated: time::iso_utc(NOW), ..fixture::ticket("SYN-1", "Stale View title", "Open", None) };
    let tickets = BTreeMap::from([(source, vec![stale])]);
    let manual = ManualFeedScope::Desk("fixture".into());
    let run = |previous: &FeedRefresh, stage: usize| {
        probe.0.store(stage, Relaxed);
        load_feed_coalesced(
            &config,
            &backend,
            FeedRequest { active_desk: "fixture", tickets: &tickets, snapshot: &Snapshot::default(), previous, only: None, now: NOW + stage as i64 },
            false,
            &BTreeSet::new(),
            Some(&manual),
        )
    };
    let before = run(&FeedRefresh::default(), 0);
    let discovered = run(&before, 1);
    assert!(discovered.items.iter().any(|item| item.excerpt == "Fresh comment 2" && item.title == "Newly discovered"));
    assert!(discovered.items.iter().any(|item| item.excerpt == "Fresh comment 1" && item.title == "Discovered title"));
    let transitioned = run(&discovered, 2);
    assert!(transitioned.items.iter().any(|item| {
        matches!(&item.target, FeedTarget::Ticket { key, .. } if key.as_str() == "SYN-2")
            && matches!(&item.kind, FeedKind::TicketStatus { status, .. } if status == "Review")
    }));
}

// Model server-side selection before paging, then check which tickets actually spend comment reads.
struct ScopedDiscoveryProbe {
    population: Vec<String>, // Newest first: OTHER is assigned only, WATCH is watched, JQL matches only the extra rule.
    discoveries: AtomicUsize,
    comment_keys: Mutex<Vec<String>>,
}

impl ScopedDiscoveryProbe {
    fn by_recency(&self) -> impl Iterator<Item = (&str, String)> {
        self.population.iter().enumerate().map(|(i, key)| (key.as_str(), time::iso_utc(NOW - 1 - i as i64)))
    }
}

impl Http for ScopedDiscoveryProbe {
    fn send(&self, request: &Request) -> Result<Value> {
        let at = time::iso_utc(NOW - 1);
        if request.method == Method::Get {
            let key = request.url.split("/issue/").nth(1).unwrap().split('/').next().unwrap();
            self.comment_keys.lock().unwrap().push(key.into());
            return Ok(json!({"comments":[{"id":"fresh","created":at,"body":"Recent comment"}]}));
        }
        let body = request.body.as_ref().unwrap();
        if request.url.ends_with("/search/jql") {
            let jql = body["jql"].as_str().unwrap();
            self.discoveries.fetch_add(1, Relaxed);
            let matches = |rule: &str, key: &str| {
                if jql.contains(&format!("({rule} AND project in (\"SYN\", \"ZED\"))")) {
                    key.starts_with("SYN-") || key.starts_with("ZED-")
                } else {
                    jql.contains(rule)
                }
            };
            let issues: Vec<_> = self
                .by_recency()
                .filter(|&(key, _)| match key {
                    "WATCH-1" => matches("watcher = currentUser()", key),
                    "JQL-1" => jql.contains("(project = JQL)"),
                    _ => matches("assignee = currentUser()", key),
                })
                .take(body["maxResults"].as_u64().unwrap() as usize)
                .map(|(key, updated)| {
                    json!({"key":key,"fields":{
                        "summary":key,"updated":updated,"status":{"name":"Open","statusCategory":{"key":"new"}},"comment":{"total":1}
                    }})
                })
                .collect();
            return Ok(json!({"issues":issues,"nextPageToken":"do-not-follow"}));
        }
        let filter = &body["variables"]["filter"];
        let limit = body["variables"]["first"].as_u64().unwrap() as usize;
        if body["query"].as_str().unwrap().starts_with("query SummaryIssues") {
            self.discoveries.fetch_add(1, Relaxed);
            let rules = filter["or"].as_array().map_or_else(|| std::slice::from_ref(filter), Vec::as_slice);
            let issues: Vec<_> = self
                .by_recency()
                .filter(|&(key, _)| {
                    let (team, _) = key.split_once('-').unwrap();
                    rules.iter().any(|rule| {
                        rule["team"]["key"]["in"].as_array().is_none_or(|teams| teams.iter().any(|value| value == team))
                            && match team {
                                "WATCH" => rule["subscribers"]["some"]["isMe"]["eq"] == true,
                                "JQL" => false,
                                _ => rule["assignee"]["isMe"]["eq"] == true,
                            }
                    })
                })
                .take(limit)
                .map(|(key, updated)| {
                    json!({"identifier":key,"title":key,"url":"https://linear.app/fixture","updatedAt":updated,
                        "priority":0,"priorityLabel":"None","state":{"name":"Open","type":"unstarted"}
                    })
                })
                .collect();
            return Ok(json!({"data":{"issues":{"nodes":issues,"pageInfo":{"hasNextPage":true,"endCursor":"do-not-follow"}}}}));
        }
        assert!(body["query"].as_str().unwrap().starts_with("query RecentComments"));
        let issue = &filter["issue"];
        let clauses = issue["or"].as_array().map_or_else(|| std::slice::from_ref(issue), Vec::as_slice);
        let comments: Vec<_> = self
            .population
            .iter()
            .filter(|key| {
                let (team, number) = key.split_once('-').unwrap();
                clauses.iter().any(|clause| {
                    clause["team"]["key"]["in"].as_array().is_some_and(|teams| teams.iter().any(|value| value == team))
                        || (clause["team"]["key"]["eq"] == team
                            && clause["number"]["in"].as_array().unwrap().iter().any(|n| n == number.parse::<u64>().unwrap()))
                })
            })
            .take(limit)
            .map(|key| {
                self.comment_keys.lock().unwrap().push(key.clone());
                json!({"id":key,"body":"Recent comment","createdAt":at,"updatedAt":at,
                "issue":{"identifier":key,"title":key,"url":"https://linear.app/fixture"}})
            })
            .collect();
        Ok(json!({"data":{"comments":{"nodes":comments}}}))
    }
}

fn summary_discovery_project_scope(tracker: Tracker, outsiders: usize, (assigned, watches): (bool, bool), extra: bool, expected: &[&str]) {
    let (mut config, mut backend) = demo::build().unwrap();
    let id = "tracker";
    let source = TrackerSource::new("fixture", id);
    config.repos.clear();
    config.summary.include_assigned_tickets = assigned;
    config.summary.include_watched_tickets = watches;
    config.summary.extra_jql = extra.then(|| "project = JQL".into());
    config.desks = vec![Desk {
        name: source.desk.clone(),
        trackers: vec![DeskTracker::new(id, tracker.clone())],
        projects: ["ZED", "SYN"].into_iter().map(|key| hj_desk_core::config::Project { key: key.into(), tracker: id.into(), ..Default::default() }).collect(),
        ..Desk::default()
    }];
    let probe = Arc::new(ScopedDiscoveryProbe {
        population: (1..=outsiders).map(|n| format!("OTHER-{n}")).chain(["WATCH-1", "JQL-1", "SYN-1", "ZED-1"].map(str::to_owned)).collect(),
        discoveries: AtomicUsize::new(0),
        comment_keys: Mutex::new(Vec::new()),
    });
    let provider: Arc<dyn hj_desk_core::ticket::TicketProvider> = match tracker {
        Tracker::Jira { .. } => Arc::new(Jira::new(probe.clone(), "https://tracker.example.test", "fixture@example.test", "fake", None)),
        Tracker::Linear { .. } => Arc::new(Linear::new(probe.clone(), "fake")),
    };
    backend.trackers.connect_tracker(&source.desk, id, Ok(provider));
    let mut result = load_feed_coalesced(
        &config,
        &backend,
        FeedRequest {
            active_desk: &source.desk,
            tickets: &BTreeMap::<TrackerSource, Vec<Ticket>>::new(),
            snapshot: &Snapshot::default(),
            previous: &FeedRefresh::default(),
            only: None,
            now: NOW,
        },
        false,
        &BTreeSet::new(),
        Some(&ManualFeedScope::Desk(source.desk.clone())),
    );
    assert_eq!(probe.discoveries.load(Relaxed), 1);
    let discovered: BTreeSet<_> = result.discovered[&source].tickets.iter().map(|ticket| ticket.key.as_str()).collect();
    let comments: BTreeSet<_> = result
        .items
        .iter()
        .filter_map(|item| match &item.target {
            FeedTarget::Ticket { key, .. } if item.kind == FeedKind::TicketComment => Some(key.as_str()),
            _ => None,
        })
        .collect();
    let reads = probe.comment_keys.lock().unwrap();
    let requested: BTreeSet<_> = reads.iter().map(String::as_str).collect();
    let expected: BTreeSet<_> = expected.iter().copied().collect();
    assert_eq!(discovered, expected, "discovery must filter assignment matches before applying the page limit");
    assert_eq!(comments, expected);
    assert_eq!(requested, expected, "outside assignments must not spend the comment budget");
    assert_eq!(reads.len(), expected.len());

    result.retain_connections(&config, &backend);
    assert!(result.discovered.contains_key(&source), "same project scope keeps the discovery batch");
    config.desks[0].projects.retain(|project| project.key == "SYN");
    result.retain_connections(&config, &backend);
    assert!(!result.discovered.contains_key(&source), "a narrower project scope invalidates the cached batch");
}

#[test]
fn jira_summary_scopes_assignments_before_the_page_limit() {
    summary_discovery_project_scope(
        Tracker::jira("https://tracker.example.test", "fixture@example.test"),
        RECENT_TICKET_LIMIT,
        (true, false),
        false,
        &["SYN-1", "ZED-1"],
    );
}

#[test]
fn linear_summary_scopes_assignments_before_the_page_limit() {
    summary_discovery_project_scope(Tracker::Linear { workspace: "fixture".into() }, RECENT_TICKET_LIMIT, (true, false), false, &["SYN-1", "ZED-1"]);
}

#[test]
fn jira_summary_allows_outside_jql_but_not_outside_watches_or_assignments() {
    let tracker = Tracker::jira("https://tracker.example.test", "fixture@example.test");
    summary_discovery_project_scope(tracker.clone(), 1, (true, true), true, &["JQL-1", "SYN-1", "ZED-1"]);
    summary_discovery_project_scope(tracker, 1, (false, true), true, &["JQL-1"]);
}

#[test]
fn linear_summary_excludes_outside_subscriptions_and_assignments() {
    let tracker = Tracker::Linear { workspace: "fixture".into() };
    summary_discovery_project_scope(tracker.clone(), 1, (true, true), false, &["SYN-1", "ZED-1"]);
    summary_discovery_project_scope(tracker, 1, (false, true), false, &[]);
}

#[test]
fn ticket_scope_prefers_discovery_at_equal_time_but_does_not_replace_newer_views() {
    let config = Config::default();
    let source = TrackerSource::new("fixture", "jira");
    let view = Ticket { updated: time::iso_utc(NOW), comment_count: 2, ..fixture::ticket("SYN-1", "View", "Open", None) };
    let tickets = BTreeMap::from([(source.clone(), vec![view.clone()])]);
    for (at, count, wanted) in [(NOW, 1, "Discovered"), (NOW + 1, 0, "Discovered"), (NOW - 1, 3, "View")] {
        let discovered = [Ticket { updated: time::iso_utc(at), comment_count: count, title: "Discovered".into(), ..view.clone() }];
        let (_, index) = ticket_scope(&config, &tickets, &source, &discovered);
        assert_eq!(index[&view.key].ticket.title, wanted);
    }
}

#[test]
fn manual_summary_reads_watched_status_changes_even_with_same_time_comments() {
    #[derive(Default)]
    struct WatchProbe {
        stage: AtomicUsize,
        searches: AtomicUsize,
        comments: AtomicUsize,
    }
    impl Http for WatchProbe {
        fn send(&self, request: &Request) -> Result<Value> {
            let stage = self.stage.load(Relaxed);
            let at = time::iso_utc(NOW + stage as i64);
            if request.url.ends_with("/rest/api/3/search/jql") {
                assert_eq!(request.method, Method::Post);
                let query = request.body.as_ref().unwrap()["jql"].as_str().unwrap();
                assert!(matches!(
                    query,
                    "(watcher = currentUser()) AND updated >= -14d ORDER BY updated DESC"
                        | "(assignee = currentUser()) AND updated >= -14d ORDER BY updated DESC"
                ));
                self.searches.fetch_add(1, Relaxed);
                let status = if stage == 0 { "Open" } else { "In progress" };
                return Ok(json!({"issues":[{"key":"WATCH-17", "fields": {"summary":"Watched issue", "updated":at,
                    "status":{"name":status,"statusCategory":{"key":"indeterminate"}}, "comment":{"total":1}}}]}));
            }
            assert_eq!(request.method, Method::Get);
            assert!(request.url.ends_with("/WATCH-17/comment?orderBy=-created&maxResults=3&expand=renderedBody"));
            self.comments.fetch_add(1, Relaxed);
            Ok(json!({"comments":[{"id":stage.to_string(), "created":at, "body":"Same-time comment"}]}))
        }
    }

    let (mut config, mut backend) = demo::build().unwrap();
    config.desks = vec![Desk {
        name: "work".into(),
        trackers: vec![DeskTracker::new("jira", Tracker::jira("https://watch.example.test", "me@example.test"))],
        ..Desk::default()
    }];
    config.repos.clear();
    config.summary.include_assigned_tickets = false;
    config.summary.include_watched_tickets = true;
    let probe = Arc::new(WatchProbe::default());
    backend.trackers.connect_tracker("work", "jira", Ok(Arc::new(Jira::new(probe.clone(), "https://watch.example.test", "me@example.test", "fake", None))));
    let source = TrackerSource::new("work", "jira");
    assert!(backend.trackers.for_summary(&source).unwrap().is_read_only());
    let scope = ManualFeedScope::Desk("work".into());
    let snapshot = Snapshot::default();
    let tickets = BTreeMap::<TrackerSource, Vec<Ticket>>::new();
    let run = |previous: &FeedRefresh, manual: Option<&ManualFeedScope>, stage| {
        probe.stage.store(stage, Relaxed);
        load_feed_coalesced(
            &config,
            &backend,
            FeedRequest { active_desk: "work", tickets: &tickets, snapshot: &snapshot, previous, only: None, now: NOW + stage as i64 },
            manual.is_none(),
            &BTreeSet::new(),
            manual,
        )
    };
    let initial = run(&FeedRefresh::default(), None, 0);
    assert_eq!(initial.items.len(), 1, "first sight with a comment is not a known status transition");
    let idle = run(&initial, None, 1);
    assert_eq!(idle.items, initial.items);
    assert_eq!(probe.searches.load(Relaxed), 1, "automatic refresh honors the discovery cooldown");
    let changed = run(&idle, Some(&scope), 1);
    assert_eq!(probe.searches.load(Relaxed), 2, "the explicit refresh bypasses the cooldown");
    assert!(changed.items.iter().any(|item| item.at == NOW + 1 && item.kind == FeedKind::TicketComment));
    assert!(changed.items.iter().any(|item| item.at == NOW + 1 && matches!(&item.kind, FeedKind::TicketStatus { status, .. } if status == "In progress")));
    let unchanged = run(&changed, Some(&scope), 2);
    assert_eq!(unchanged.items.iter().filter(|item| matches!(item.kind, FeedKind::TicketStatus { .. })).count(), 1);
    assert_eq!(probe.comments.load(Relaxed), 3);

    // The same issue is also eligible from the Desk View. Removing Watches
    // must drop the watch-only rows, but preserve this confirmed transition.
    let ticket = unchanged.discovered[&source].tickets[0].clone();
    let watch_only = Ticket { key: TicketKey::parse("WATCH-18").unwrap(), ..ticket.clone() };
    let watch_only = feed::ticket_transition(&source, &watch_only, NOW + 2, NOW).unwrap();
    let mut before_removing_watches = unchanged.clone();
    before_removing_watches.items.push(watch_only);
    let tickets = BTreeMap::from([(source.clone(), vec![ticket])]);
    config.summary.include_assigned_tickets = true;
    config.summary.include_watched_tickets = false;
    let remaining = load_feed_coalesced(
        &config,
        &backend,
        FeedRequest { active_desk: "work", tickets: &tickets, snapshot: &snapshot, previous: &before_removing_watches, only: None, now: NOW + 2 },
        false,
        &BTreeSet::new(),
        Some(&scope),
    );
    let statuses = |feed: &FeedRefresh| feed.items.iter().filter(|item| matches!(item.kind, FeedKind::TicketStatus { .. })).cloned().collect::<Vec<_>>();
    assert_eq!(statuses(&remaining), statuses(&unchanged));
}

#[test]
fn repeated_manual_all_with_watches_leaves_room_and_rotates_through_each_read_kind() {
    #[derive(Default)]
    struct BudgetProbe(Mutex<Vec<String>>);
    impl Http for BudgetProbe {
        fn send(&self, request: &Request) -> Result<Value> {
            self.0.lock().unwrap().push(request.url.clone());
            let at = time::iso_utc(NOW);
            if request.url.ends_with("/search/jql") {
                return Ok(json!({"issues":[{"key":"WATCH-17", "fields":{"summary":"Watched issue", "updated":at,
                    "status":{"name":"Open","statusCategory":{"key":"new"}}, "comment":{"total":1}}}]}));
            }
            if request.url.ends_with("/comment?orderBy=-created&maxResults=3&expand=renderedBody") {
                return Ok(json!({"comments":[{"id":"watch-note","created":at,"body":"Jira watch note"}]}));
            }
            if request.url.ends_with("/pullrequests/activity?pagelen=40") {
                return Ok(json!({"values":[{"comment":{"id":9,"created_on":at,"pull_request":{"id":1},"content":{"raw":"Forge note"}}}]}));
            }
            let query = request.body.as_ref().unwrap()["query"].as_str().unwrap();
            if query.starts_with("query SummaryIssues") {
                return Ok(json!({"data":{"issues":{"nodes":[{"identifier":"LIN-5","title":"Watched Linear issue","url":"https://linear.app/acme/issue/LIN-5",
                    "updatedAt":at,"priority":0,"priorityLabel":"None","state":{"name":"Open","type":"unstarted"}}]}}}));
            }
            assert!(query.starts_with("query RecentComments"));
            Ok(json!({"data":{"comments":{"nodes":[{"id":"linear-note","body":"Linear watch note","createdAt":at,"updatedAt":at,
                "issue":{"identifier":"LIN-5","title":"Watched Linear issue","url":"https://linear.app/acme/issue/LIN-5"}}]}}}))
        }
    }
    let (mut config, mut backend) = demo::build().unwrap();
    let probe = Arc::new(BudgetProbe::default());
    let active = demo::SHOP;
    config.desks = (1..MAX_FEED_REQUESTS_TOTAL - 1).map(|i| Desk { name: format!("desk-{i}"), ..Desk::default() }).collect();
    config.desks.push(Desk { name: active.into(), repos: vec!["shop".into()], ..Desk::default() });
    let jira_desks: Vec<_> = config.desks.iter().map(|desk| desk.name.clone()).collect();
    for desk in &jira_desks {
        let host = format!("https://{desk}.example.test");
        config.desk_mut(desk).unwrap().trackers.push(DeskTracker::new("jira", Tracker::jira(&host, "me@example.test")));
        backend.trackers.connect_tracker(desk, "jira", Ok(Arc::new(Jira::new(probe.clone(), &host, "me@example.test", "fake", None))));
    }
    config.desk_mut(active).unwrap().trackers.push(DeskTracker::new("linear", Tracker::Linear { workspace: "fake".into() }));
    backend.trackers.connect_tracker(active, "linear", Ok(Arc::new(Linear::new(probe.clone(), "fake"))));
    backend.forges.insert("shop".into(), Box::new(Bitbucket::new(probe.clone(), "demo", "shop", "me@example.test", "fake")));
    config.summary.include_watched_tickets = true;
    config.summary.include_assigned_tickets = false;
    let pr = serde_json::from_value(
        json!({"id":1,"title":"Fix","source":"feature","target":"main","state":"open","url":"https://example.test/pr/1","updated_at":NOW}),
    )
    .unwrap();
    let snapshot = Snapshot { repos: vec![RepoData { id: "shop".into(), prs: vec![pr], ..RepoData::default() }], ..Snapshot::default() };
    let tickets = BTreeMap::<TrackerSource, Vec<Ticket>>::new();
    let mut feed = FeedRefresh::default();
    for round in 0..6 {
        feed = load_feed_coalesced(
            &config,
            &backend,
            FeedRequest { active_desk: active, tickets: &tickets, snapshot: &snapshot, previous: &feed, only: None, now: NOW },
            false,
            &BTreeSet::new(),
            Some(&ManualFeedScope::All),
        );
        let calls = std::mem::take(&mut *probe.0.lock().unwrap());
        assert!(calls.len() <= MAX_FEED_REQUESTS_TOTAL);
        assert!(calls.iter().any(|url| url.ends_with("/pullrequests/activity?pagelen=40")), "Forge cannot be starved on round {round}");
        if round == 0 {
            for note in ["Jira watch note", "Linear watch note", "Forge note"] {
                assert!(feed.items.iter().any(|item| item.desk == active && item.excerpt == note), "active Desk must surface {note} on the first click");
            }
        }
    }
    let read_jira_desks: BTreeSet<_> = feed.items.iter().filter(|item| item.excerpt == "Jira watch note").map(|item| item.desk.as_str()).collect();
    assert_eq!(read_jira_desks, jira_desks.iter().map(String::as_str).collect(), "repeated clicks inside cooldown eventually read later Desk comments");
}

#[test]
fn summary_lookback_retains_extended_history_on_restore_and_filters_when_shortened() {
    let (mut config, backend) = demo::build().unwrap();
    config.summary.days = 30;
    let desk = config.desk(demo::SHOP).unwrap();
    let source = TrackerSource::new(&desk.name, &desk.trackers[0].id);
    let ticket = fixture::ticket("ABC-149", "Older update", "진행 중", None);
    let time = NOW - 20 * 86_400;
    let item = feed::ticket_update(&source, &ticket, time, config.summary.since(NOW), &[]).unwrap();
    let cached = FeedRefresh { items: vec![item.clone()], rules: config.summary.clone(), bindings: live_bindings(&config, &backend), ..Default::default() };
    let restored = FeedRefresh::restore_after_connect(&config, &backend, [cached.clone()], NOW);
    assert_eq!(restored.items, [item]);
    config.summary.days = 3;
    let restored = FeedRefresh::restore_after_connect(&config, &backend, [cached], NOW);
    assert!(restored.items.is_empty());
}

#[test]
fn feed_reads_active_desk_first_and_skips_settled_fingerprints_within_the_global_budget() {
    let (mut config, mut backend) = demo::build().unwrap();
    config.desks = ["first", "active", "next", "last"].map(|name| Desk { name: name.into(), ..Desk::default() }).into();
    config.repos.clear();
    let probe = Arc::new(Probe::default());
    let mut tickets = BTreeMap::new();
    for desk in ["first", "active", "next", "last"] {
        let source = jira(&probe, desk, &mut config, &mut backend);
        // Two Views may contain the same Ticket. Only one attempt per ID.
        tickets.insert(source, (1..=10).chain(1..=10).map(view_ticket).collect());
    }
    config.desk_mut("active").unwrap().trackers.push(DeskTracker::new("linear", Tracker::Linear { workspace: "demo".into() }));
    backend.trackers.connect_tracker("active", "linear", Ok(Arc::new(Linear::new(probe.clone(), "fake"))));
    let snapshot = Snapshot::default();
    let run = |previous: &FeedRefresh, only: Option<&FeedOrigin>| {
        load_feed(&config, &backend, FeedRequest { active_desk: "active", tickets: &tickets, snapshot: &snapshot, previous, only, now: NOW })
    };
    let first = run(&FeedRefresh::default(), None);
    let calls = std::mem::take(&mut *probe.calls.lock().unwrap());
    assert_eq!(calls.len(), MAX_FEED_REQUESTS_TOTAL);
    assert!(calls.iter().all(|url| !url.ends_with("/myself")), "unattributed and empty comment pages don't resolve identity");
    assert_eq!(calls.iter().filter(|url| url.contains("//active.example.test")).count(), 9);
    assert_eq!(calls.iter().filter(|url| url.contains("//first.example.test")).count(), 9);
    assert_eq!(calls.iter().filter(|url| url.contains("//next.example.test")).count(), 2, "an unused identity reservation admits one comment read");
    assert_eq!(calls.iter().filter(|url| url.contains("//last.example.test")).count(), 2, "a final slot can read comments if no identity lookup is needed");
    let jira_calls: Vec<_> = calls.iter().filter(|url| !url.contains("//api.linear.app/")).collect();
    assert_eq!(jira_calls.iter().collect::<BTreeSet<_>>().len(), jira_calls.len());
    assert!((2..=4).contains(&probe.peak.load(Relaxed)));
    let second = run(&first, None);
    assert_eq!(probe.calls.lock().unwrap().len(), 20, "still-unread candidates, at most 8 for last");
    probe.calls.lock().unwrap().clear();
    let third = run(&second, None);
    assert_eq!(probe.calls.lock().unwrap().len(), 2, "next and last Desk's remaining candidates");
    probe.calls.lock().unwrap().clear();
    let settled = run(&third, None);
    assert_eq!(probe.calls.lock().unwrap().len(), 0);
    assert_eq!(settled.items.len(), 40);
    let linear = FeedOrigin::Tracker(TrackerSource::new("active", "linear"));
    run(&settled, Some(&linear));
    let calls = std::mem::take(&mut *probe.calls.lock().unwrap());
    assert_eq!(calls.len(), 2, "only discovery and comments on the touched Linear origin");
    assert!(calls.iter().all(|url| url.contains("//api.linear.app/")));
    load_feed_coalesced(
        &config,
        &backend,
        FeedRequest { active_desk: "active", tickets: &tickets, snapshot: &snapshot, previous: &settled, only: None, now: NOW },
        false,
        &BTreeSet::new(),
        Some(&ManualFeedScope::Desk("active".into())),
    );
    let calls = probe.calls.lock().unwrap();
    assert_eq!(calls.len(), 11, "discover on both trackers, then read eight Jira tickets and one Linear comment batch");
    assert!(calls.iter().all(|url| url.contains("//active.example.test") || url.contains("//api.linear.app/")));
}

#[test]
fn jira_identity_reads_share_the_global_budget_with_live_and_cached_comments() {
    assert_jira_refresh_defers_identity_when_out_of_room(true);
}

#[test]
fn a_final_jira_comment_read_does_not_get_an_extra_request_for_identity() {
    assert_jira_refresh_defers_identity_when_out_of_room(false);
}

fn assert_jira_refresh_defers_identity_when_out_of_room(with_cached_detail: bool) {
    let (mut config, mut backend) = demo::build().unwrap();
    config.desks = ["first", "active", "next", "last"].map(|name| Desk { name: name.into(), ..Desk::default() }).into();
    config.repos.clear();
    let probe = Arc::new(Probe { attributed_jira: true, ..Default::default() });
    let mut tickets = BTreeMap::new();
    for desk in ["first", "active", "next", "last"] {
        let source = jira(&probe, desk, &mut config, &mut backend);
        let ids = match desk {
            "last" => 1..=1,
            "next" if !with_cached_detail => 2..=2, // empty page returns one request to the pool
            _ => 1..=10,
        };
        tickets.insert(source, ids.map(view_ticket).collect::<Vec<_>>());
    }
    let mut snapshot = Snapshot::default();
    if with_cached_detail {
        let last = TrackerSource::new("last", "jira");
        let connection = TicketConnection::from_source(&config, last.clone()).unwrap();
        let comments = [("cached-mine", "viewer"), ("cached-other", "other")].map(|(id, author_id)| hj_desk_core::ticket::Comment {
            id: id.into(),
            author: "Same name".into(),
            author_id: Some(author_id.into()),
            created: time::iso_utc(NOW - 1),
            body: id.into(),
        });
        assert!(snapshot.remember_ticket_detail(
            connection,
            crate::model::TicketDetail { ticket: tickets[&last][0].clone(), comments: comments.into(), transitions: Vec::new() },
        ));
    }
    let run = |previous: &FeedRefresh| {
        load_feed(&config, &backend, FeedRequest { active_desk: "active", tickets: &tickets, snapshot: &snapshot, previous, only: None, now: NOW })
    };
    let comment_ids = |feed: &FeedRefresh| {
        feed.items
            .iter()
            .filter_map(|item| match &item.target {
                FeedTarget::Ticket { comment_id: Some(id), .. } => Some((item.desk.clone(), id.clone())),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    let last_reads_comments = |calls: &[String]| calls.iter().any(|url| url.contains("//last.example.test") && url.contains("/comment?"));

    let first = run(&FeedRefresh::default());
    let calls = std::mem::take(&mut *probe.calls.lock().unwrap());
    assert_eq!(calls.len(), MAX_FEED_REQUESTS_TOTAL);
    let expected = if with_cached_detail { 3 } else { 2 };
    assert_eq!(calls.iter().filter(|url| url.ends_with("/myself")).count(), expected);
    assert!(!calls.iter().any(|url| url.contains("//last.example.test") && url.ends_with("/myself")));
    assert_eq!(last_reads_comments(&calls), !with_cached_detail);
    let ids = comment_ids(&first);
    assert_eq!(ids.len(), expected);
    assert!(ids.iter().all(|(desk, id)| desk != "last" && id == "other"));

    let second = run(&first);
    let calls = probe.calls.lock().unwrap();
    assert!(calls.len() <= MAX_FEED_REQUESTS_TOTAL);
    assert_eq!(calls.iter().filter(|url| url.ends_with("/myself")).collect::<Vec<_>>(), ["https://last.example.test/rest/api/3/myself"]);
    assert_eq!(last_reads_comments(&calls), !with_cached_detail);
    let ids = comment_ids(&second);
    let other = if with_cached_detail { "cached-other" } else { "other" };
    assert!(ids.iter().any(|(desk, id)| desk == "last" && id == other));
    assert!(!ids.iter().any(|(_, id)| id == "mine" || id == "cached-mine"));
}

#[test]
fn cold_forge_viewer_reads_bitbucket() {
    assert_cold_forge_viewer_budget(false);
}

#[test]
fn cold_forge_viewer_reads_github() {
    assert_cold_forge_viewer_budget(true);
}

fn assert_cold_forge_viewer_budget(use_github: bool) {
    use hj_desk_core::run::{Cmd, Output, Runner};
    use hj_desk_providers::github::Github;

    #[derive(Default)]
    struct ForgeBudgetProbe(Mutex<Vec<String>>);
    impl Http for ForgeBudgetProbe {
        fn send(&self, request: &Request) -> Result<Value> {
            let url = &request.url;
            self.0.lock().unwrap().push(url.clone());
            let at = time::iso_utc(NOW);
            if url.ends_with("/user") {
                return Ok(json!({"uuid":"{viewer}"}));
            }
            assert!(url.ends_with("/pullrequests/activity?pagelen=40"));
            if !url.contains("/last/") {
                return Ok(json!({"values":[]}));
            }
            Ok(json!({"values":[
                {"comment":{"id":1,"created_on":at,"pull_request":{"id":1},"user":{"uuid":"{viewer}"},"content":{"raw":"Mine"}}},
                {"comment":{"id":2,"created_on":at,"pull_request":{"id":1},"user":{"uuid":"{other}"},"content":{"raw":"Other"},"inline":{}}},
                {"approval":{"date":at,"pull_request":{"id":1},"user":{"display_name":"Reviewer"}}},
                {"update":{"date":at,"pull_request":{"id":1},"state":"MERGED"}}
            ]}))
        }
    }
    impl Runner for ForgeBudgetProbe {
        fn run(&self, cmd: &Cmd) -> Result<Output> {
            assert_eq!(cmd.program, "gh");
            let at = time::iso_utc(NOW);
            let value = match cmd.args.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
                ["pr", "list", ..] => json!([{"number":1,"state":"OPEN","title":"Fix","headRefName":"feature","baseRefName":"main",
                    "url":"https://github.com/demo/last/pull/1","updatedAt":at,
                    "comments":[{"id":"mine","body":"Mine","createdAt":at,"author":{"login":"VIEWER"}}],
                    "latestReviews":[{"state":"APPROVED","submittedAt":at,"author":{"login":"reviewer"}}],
                    "statusCheckRollup":[{"conclusion":"FAILURE","completedAt":at,"name":"CI"}]}]),
                ["api", "--hostname", "github.com", "user"] => {
                    self.0.lock().unwrap().push("github-user".into());
                    json!({"login":"viewer"})
                }
                ["api", endpoint] if endpoint.starts_with("repos/demo/last/pulls/comments?") => {
                    self.0.lock().unwrap().push((*endpoint).into());
                    json!([{"id":2,"pull_request_url":"https://api.github.com/repos/demo/last/pulls/1","updated_at":at,"user":{"login":"other"},"body":"Other"}])
                }
                _ => panic!("unexpected gh command: {}", cmd.display()),
            };
            Ok(Output { code: 0, stdout: value.to_string(), stderr: String::new() })
        }
    }

    {
        let (mut config, mut backend) = demo::build().unwrap();
        let probe = Arc::new(ForgeBudgetProbe::default());
        let order = (1..MAX_FEED_REQUESTS_TOTAL).map(|i| format!("busy-{i}")).chain(["last".into()]).collect::<Vec<_>>();
        let template = config.repo("shop").unwrap().clone();
        config.repos = order.iter().map(|id| hj_desk_core::config::Repo { id: id.clone(), projects: Vec::new(), ..template.clone() }).collect();
        config.desks = vec![Desk { name: "forge".into(), repos: order.clone(), ..Desk::default() }];
        config.summary.ticket_comments = false;
        config.summary.ticket_status_changes = false;
        let mut snapshot = Snapshot::default();
        for id in order {
            let (forge, kind, prs): (Box<dyn Forge>, _, Vec<PullRequest>) = if id == "last" && use_github {
                let forge = Github::new(probe.clone(), "demo", &id);
                let prs = forge.pull_requests().unwrap();
                (Box::new(forge), ForgeRef::Github { owner: "demo".into(), repo: id.clone() }, prs)
            } else {
                let pr = serde_json::from_value(
                    json!({"id":1,"title":"Fix","source":"feature","target":"main","state":"open","url":"https://example.test/pr/1","updated_at":NOW}),
                )
                .unwrap();
                let forge = Bitbucket::new(probe.clone(), "demo", &id, "me@example.test", "fake");
                (Box::new(forge), ForgeRef::Bitbucket { workspace: "demo".into(), slug: id.clone() }, vec![pr])
            };
            backend.forges.insert(id.clone(), forge);
            backend.forge_refs.insert(id.clone(), kind);
            snapshot.repos.push(RepoData { id, prs, ..RepoData::default() });
        }
        let tickets = BTreeMap::<TrackerSource, Vec<Ticket>>::new();
        let run = |previous: &FeedRefresh| {
            load_feed(&config, &backend, FeedRequest { active_desk: "forge", tickets: &tickets, snapshot: &snapshot, previous, only: None, now: NOW })
        };
        let first = run(&FeedRefresh::default());
        let calls = std::mem::take(&mut *probe.0.lock().unwrap());
        assert_eq!(calls.len(), MAX_FEED_REQUESTS_TOTAL, "cold {} read", if use_github { "GitHub" } else { "Bitbucket" });
        assert!(calls.iter().all(|url| !url.ends_with("/user") && url != "github-user"));
        assert!(first.items.iter().any(|item| matches!(item.kind, FeedKind::PrReview { .. })));
        assert!(
            first
                .items
                .iter()
                .any(|item| { if use_github { matches!(item.kind, FeedKind::PrBuild { .. }) } else { matches!(item.kind, FeedKind::PrState { .. }) } })
        );
        assert!(!first.items.iter().any(|item| matches!(item.kind, FeedKind::PrComment { .. })));

        let second = run(&first);
        let calls = probe.0.lock().unwrap();
        assert_eq!(calls.len(), 2, "only the deferred Forge activity and viewer are read: {calls:?}");
        assert_eq!(calls.iter().filter(|url| url.ends_with("/user") || *url == "github-user").count(), 1);
        let comments = second.items.iter().filter(|item| matches!(item.kind, FeedKind::PrComment { .. })).map(|item| item.excerpt.as_str()).collect::<Vec<_>>();
        assert_eq!(comments, ["Other"]);
    }
}

#[test]
fn feed_keeps_cached_rows_on_error_retries_and_persists_shared_repos_in_both_desks() {
    let (mut config, mut backend) = demo::build().unwrap();
    let probe = Arc::new(Probe::default());
    for desk in &mut config.desks {
        desk.projects.clear();
        desk.trackers.clear();
        desk.views.clear();
        desk.repos = vec!["shop".into()];
    }
    config.desks.push(Desk { name: "Lab".into(), repos: vec!["pay".into()], ..Desk::default() });
    let tracker = jira(&probe, demo::PAY, &mut config, &mut backend);
    backend.forges.insert("shop".into(), Box::new(Bitbucket::new(probe.clone(), "demo", "shop", "demo@example.test", "fake")));
    let pr: PullRequest = serde_json::from_value(
        json!({"id":1,"title":"Fix","source":"feature","target":"main","state":"open","url":"https://example.test/pr/1","updated_at":NOW}),
    )
    .unwrap();
    let mut snapshot = Snapshot { repos: vec![RepoData { id: "shop".into(), prs: vec![pr], ..RepoData::default() }], ..Snapshot::default() };
    let tickets = BTreeMap::from([(tracker.clone(), vec![view_ticket(1)])]);
    let run = |snapshot: &Snapshot, previous: &FeedRefresh, only: Option<&FeedOrigin>, now| {
        load_feed(&config, &backend, FeedRequest { active_desk: demo::SHOP, tickets: &tickets, snapshot, previous, only, now })
    };
    let good = run(&snapshot, &FeedRefresh::default(), None, NOW);
    assert_eq!(good.items.len(), 2);
    assert!(good.items.iter().any(|item| matches!(item.kind, FeedKind::PrComment { .. })));
    assert!(good.items.iter().any(|item| item.kind == FeedKind::TicketComment && item.excerpt == "Old site comment"));
    good.apply(&mut snapshot);
    assert!(good.dirty_desks(&snapshot, &config).is_empty());
    let mut ticket_only = good.clone();
    ticket_only.items.iter_mut().find(|item| item.kind == FeedKind::TicketComment).unwrap().excerpt = "Edited ticket comment".into();
    assert_eq!(ticket_only.dirty_desks(&snapshot, &config), [demo::PAY]);
    let repo = FeedOrigin::Repo("shop".into());
    probe.fail_repo.store(true, Relaxed);
    let bad = run(&snapshot, &good, Some(&repo), NOW + 1);
    assert_eq!(bad.items, good.items);
    assert_eq!(bad.fetched_at, Some(NOW));
    assert_eq!(bad.problems.get("repo/shop").map(String::as_str), Some("unavailable"));
    let dirty = bad.dirty_desks(&snapshot, &config);
    assert_eq!(dirty, [demo::SHOP, demo::PAY]);
    bad.apply(&mut snapshot);
    for desk in dirty.iter().map(|name| config.desk(name).unwrap()) {
        let data = backend.state_dir.join("feed-test");
        crate::model::publish_cache(&data, &config, desk, &snapshot, None).unwrap();
        let cached = crate::model::load_cache(&data, &config, desk).unwrap().data;
        assert_eq!(cached.feed_problems, bad.problems);
        assert!(cached.feed.iter().any(|item| matches!(&item.target, FeedTarget::PullRequest { repo, .. } if repo == "shop")));
        assert_eq!(cached.feed.len(), if desk.name == demo::PAY { 2 } else { 1 });
    }
    probe.fail_repo.store(false, Relaxed);
    let recovered = run(&snapshot, &bad, None, NOW + 2);
    assert_eq!(recovered.items, good.items);
    assert!(recovered.problems.is_empty());
    assert_eq!(recovered.dirty_desks(&snapshot, &config), [demo::SHOP, demo::PAY]);
    let unchanged = run(&snapshot, &recovered, None, NOW + 3);
    assert_eq!(unchanged.items, good.items);
    assert_eq!(unchanged.fetched_at, recovered.fetched_at);
    let calls = probe.calls.lock().unwrap();
    assert_eq!(calls.iter().filter(|url| url.ends_with("/activity?pagelen=40")).count(), 3);
    assert_eq!(calls.iter().filter(|url| url.contains("/issue/")).count(), 1);
    drop(calls);

    // Same local IDs, different sites. Neither stale links nor problems
    // belong to the new connections, on warm refresh or when loading disk.
    let pay = config.desk_mut(demo::PAY).unwrap();
    pay.trackers[0].tracker = Tracker::jira("https://replacement.example.test", "demo@example.test");
    let replacement = ForgeRef::Bitbucket { workspace: "replacement".into(), slug: "shop".into() };
    config.repos.iter_mut().find(|repo| repo.id == "shop").unwrap().forge = Some(replacement.clone());
    backend.forge_refs.insert("shop".into(), replacement);
    for desk in dirty.iter().map(|name| config.desk(name).unwrap()) {
        let file = crate::model::load_cache(&backend.state_dir.join("feed-test"), &config, desk).unwrap().data;
        assert!(file.feed.is_empty());
        assert!(file.feed_problems.is_empty());
    }
    let warm = load_feed(
        &config,
        &backend,
        FeedRequest { active_desk: demo::SHOP, tickets: &BTreeMap::new(), snapshot: &Snapshot::default(), previous: &bad, only: None, now: NOW + 4 },
    );
    assert!(warm.items.is_empty());
    assert!(warm.problems.is_empty());
}

#[test]
fn inferred_forge_history_is_withheld_cold_and_recovered_only_for_the_verified_origin() {
    let (mut config, mut backend) = demo::build().unwrap();
    let repo = config.repos.iter_mut().find(|repo| repo.id == "shop").unwrap();
    let resolved = repo.forge.take().unwrap();
    assert_eq!(backend.forge_refs.get("shop"), Some(&resolved));
    let shop = config.desk(demo::SHOP).unwrap();
    let probe = Arc::new(Probe::default());
    backend.forges.insert("shop".into(), Box::new(Bitbucket::new(probe.clone(), "demo", "shop", "demo@example.test", "fake")));
    let pr = serde_json::from_value(
        json!({"id":1,"title":"Fix","source":"feature","target":"main","state":"open","url":"https://example.test/pr/1","updated_at":NOW}),
    )
    .unwrap();
    let mut snapshot = Snapshot { repos: vec![RepoData { id: "shop".into(), prs: vec![pr], ..RepoData::default() }], ..Snapshot::default() };
    let origin = FeedOrigin::Repo("shop".into());
    let run = |backend: &Backend, snapshot: &Snapshot, previous: &FeedRefresh, now| {
        load_feed(&config, backend, FeedRequest { active_desk: demo::SHOP, tickets: &BTreeMap::new(), snapshot, previous, only: Some(&origin), now })
    };
    let first = run(&backend, &snapshot, &FeedRefresh::default(), NOW);
    assert!(matches!(first.items.as_slice(), [item] if item.excerpt == "A review note"));
    first.apply(&mut snapshot);
    crate::model::publish_cache(&backend.state_dir, &config, shop, &snapshot, None).unwrap();
    // A concurrent View-batch write also keeps the hidden feed in the file.
    crate::model::publish_cache(&backend.state_dir, &config, shop, &Snapshot::default(), Some(BTreeMap::new())).unwrap();
    let disk = backend.state_dir.clone();
    let (cold, staged) = crate::model::load_startup_cache(&disk, &config, shop).unwrap();
    assert!(cold.data.feed.is_empty());
    assert!(!cold.data.feed_connections.contains_key("repo/shop"));
    // The startup read is over. Connect and warm Reload must not read a
    // Snapshot again, even if its original state directory is unavailable.
    backend.state_dir = disk.join("unavailable-after-startup");
    assert!(!backend.state_dir.exists());
    probe.fail_repo.store(true, Relaxed);
    let verified = FeedRefresh::restore_after_connect(&config, &backend, [staged], NOW + 1);
    let failed = run(&backend, &snapshot, &verified, NOW + 1);
    assert_eq!(failed.items, first.items);
    assert_eq!(failed.problems.get("repo/shop").map(String::as_str), Some("unavailable"));
    failed.apply(&mut snapshot);
    crate::model::publish_cache(&disk, &config, shop, &snapshot, None).unwrap();
    let (cold, staged) = crate::model::load_startup_cache(&disk, &config, shop).unwrap();
    assert!(cold.data.feed_problems.is_empty());
    let warm = FeedRefresh::restore_after_connect(&config, &backend, [FeedRefresh::cached_snapshot(&snapshot)], NOW + 2);
    assert_eq!(warm.items, failed.items);
    assert_eq!(warm.problems, failed.problems);
    assert_eq!(FeedRefresh::restore_after_connect(&config, &backend, [staged.clone()], NOW + 2).problems, failed.problems);
    backend.forge_refs.insert("shop".into(), ForgeRef::Bitbucket { workspace: "new-remote".into(), slug: "shop".into() });
    for cached in [staged, warm] {
        let changed = FeedRefresh::restore_after_connect(&config, &backend, [cached], NOW + 2);
        assert!(changed.items.is_empty());
        assert!(changed.problems.is_empty());
    }
}

#[test]
fn shared_forge_recovers_the_latest_observation_independent_of_desk_order_and_view_writes() {
    let (mut config, mut backend) = demo::build().unwrap();
    config.desks.iter_mut().find(|desk| desk.name == demo::PAY).unwrap().repos.push("shop".into());
    let shop = config.desk(demo::SHOP).unwrap();
    let pay = config.desk(demo::PAY).unwrap();
    let probe = Arc::new(Probe::default());
    backend.forges.insert("shop".into(), Box::new(Bitbucket::new(probe.clone(), "demo", "shop", "demo@example.test", "fake")));
    let pr = serde_json::from_value(
        json!({"id":1,"title":"Fix","source":"feature","target":"main","state":"open","url":"https://example.test/pr/1","updated_at":NOW}),
    )
    .unwrap();
    let work = Snapshot { repos: vec![RepoData { id: "shop".into(), prs: vec![pr], ..RepoData::default() }], ..Snapshot::default() };
    let origin = FeedOrigin::Repo("shop".into());
    let run = |previous: &FeedRefresh| {
        load_feed(
            &config,
            &backend,
            FeedRequest { active_desk: demo::SHOP, tickets: &BTreeMap::new(), snapshot: &work, previous, only: Some(&origin), now: NOW },
        )
    };
    let save = |desk, feed: &FeedRefresh| {
        let mut snapshot = Snapshot::default();
        feed.apply(&mut snapshot);
        crate::model::publish_cache(&backend.state_dir, &config, desk, &snapshot, None).unwrap();
    };
    let assert_both_orders = |expected: Option<&str>| {
        for desks in [[shop, pay], [pay, shop]] {
            let loaded = desks.map(|desk| crate::model::load_startup_cache(&backend.state_dir, &config, desk).unwrap());
            let cold = FeedRefresh::from_snapshots(loaded.iter().map(|(stored, _)| &stored.data), &config, NOW);
            assert_eq!(cold.problems.get("repo/shop").map(String::as_str), expected);
            let restored = FeedRefresh::restore_after_connect(&config, &backend, loaded.map(|(_, staged)| staged), NOW);
            assert_eq!(restored.problems.get("repo/shop").map(String::as_str), expected);
            assert!(matches!(restored.items.as_slice(), [item] if item.excerpt == "A review note"));
        }
    };
    let first_ok = run(&FeedRefresh::default());
    save(pay, &first_ok);
    probe.fail_repo.store(true, Relaxed);
    let failed = run(&first_ok);
    save(shop, &failed);
    let touch_views = |desk| crate::model::publish_cache(&backend.state_dir, &config, desk, &Snapshot::default(), Some(BTreeMap::new())).unwrap();
    touch_views(pay);
    assert_both_orders(Some("unavailable"));
    probe.fail_repo.store(false, Relaxed);
    // Even at the same wall-clock second, a read after restart must supersede the failure.
    let (_, staged) = crate::model::load_startup_cache(&backend.state_dir, &config, shop).unwrap();
    let restored = FeedRefresh::restore_after_connect(&config, &backend, [staged], NOW);
    let recovered = run(&restored);
    save(pay, &recovered);
    touch_views(shop);
    assert_both_orders(None);
}

#[test]
fn summary_cached_jira_comments_keep_detail_and_exclude_only_the_viewer() {
    let (mut config, mut backend) = demo::build().unwrap();
    let probe = Arc::new(Probe::default());
    config.desk_mut(demo::SHOP).unwrap().projects.clear();
    let source = jira(&probe, demo::SHOP, &mut config, &mut backend);
    let connection = TicketConnection::from_source(&config, source.clone()).unwrap();
    let mine = |id: &str| json!({"id":id,"author":"Same name","author_id":"viewer","created":time::iso_utc(NOW-2),"body":hj_desk_core::ticket::TicketBody::from("Mine")});
    let other = json!({"id":"other","author":"Same name","author_id":"someone-else","created":time::iso_utc(NOW-2),"body":hj_desk_core::ticket::TicketBody::from("Other")});
    let mut snapshot = Snapshot::default();
    let tickets = vec![view_ticket(1), view_ticket(2)];
    for (ticket, comments) in tickets.iter().zip([vec![mine("mine-1"), other], vec![mine("mine-2")]]) {
        assert!(snapshot.remember_ticket_detail(
            connection.clone(),
            crate::model::TicketDetail { ticket: ticket.clone(), comments: serde_json::from_value(json!(comments)).unwrap(), transitions: Vec::new() }
        ));
    }
    let ticket_sets = BTreeMap::from([(source, tickets.clone())]);
    let result = load_feed(
        &config,
        &backend,
        FeedRequest { active_desk: demo::SHOP, tickets: &ticket_sets, snapshot: &snapshot, previous: &FeedRefresh::default(), only: None, now: NOW },
    );
    let ids = result
        .items
        .iter()
        .filter_map(|item| match &item.target {
            FeedTarget::Ticket { comment_id: Some(id), .. } => Some(id.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(ids, ["other"]);
    assert!(result.items.iter().any(|item| matches!((&item.target, &item.kind),
        (FeedTarget::Ticket { key, .. }, FeedKind::TicketStatus { .. }) if key == &tickets[1].key)));
    assert_eq!(snapshot.ticket_detail(&tickets[0].key, &connection).unwrap().comments.len(), 2);
    let calls = probe.calls.lock().unwrap();
    assert_eq!(calls.iter().filter(|url| url.ends_with("/myself")).count(), 1);
    assert!(calls.iter().all(|url| !url.contains("/comment?")));
}

#[test]
fn summary_pr_burst_preserves_older_ticket_rows_across_refresh_and_restore() {
    let (mut config, mut backend) = demo::build().unwrap();
    let probe = Arc::new(Probe::default());
    config.desk_mut(demo::SHOP).unwrap().projects.clear();
    let source = jira(&probe, demo::SHOP, &mut config, &mut backend);
    config.summary.ticket_comments = false;
    let tickets = (1..=40).map(|id| Ticket { updated: time::iso_utc(NOW - 86_400 - i64::from(id)), ..view_ticket(id) }).collect::<Vec<_>>();
    let prs = (1..=48)
        .map(|id| {
            serde_json::from_value(json!({
                "id":id, "title":"Fix", "source":"feature", "target":"main", "state":"open", "url":"https://example.test/pr/1", "updated_at":NOW - id
            }))
            .unwrap()
        })
        .collect::<Vec<PullRequest>>();
    let work = Snapshot { repos: vec![RepoData { id: "shop".into(), prs: prs.clone(), ..RepoData::default() }], ..Snapshot::default() };
    let ticket_sets = BTreeMap::from([(source.clone(), tickets.clone())]);
    let mut previous = FeedRefresh::default();
    let read = |previous: &FeedRefresh| {
        load_feed(&config, &backend, FeedRequest { active_desk: demo::SHOP, tickets: &ticket_sets, snapshot: &work, previous, only: None, now: NOW })
    };
    let counts = |items: &[FeedItem]| {
        (
            items.iter().filter(|item| matches!(item.target, FeedTarget::Ticket { .. })).count(),
            items.iter().filter(|item| matches!(item.target, FeedTarget::PullRequest { .. })).count(),
        )
    };
    let live = read(&previous);
    assert_eq!(counts(&live.items), (40, 40));

    // An overfull disk Snapshot must receive the same two independent quotas.
    let since = config.summary.since(NOW);
    previous = live;
    previous.items = prs.iter().flat_map(|pr| feed::pr_updates(demo::SHOP, "shop", pr, since, &[])).collect();
    previous.items.extend(tickets.iter().filter_map(|ticket| feed::ticket_update(&source, ticket, time::epoch_seconds(&ticket.updated).unwrap(), since, &[])));
    assert_eq!(counts(&previous.items), (40, 48));
    let mut staged = Snapshot::default();
    previous.apply(&mut staged);
    let desk = config.desk(demo::SHOP).unwrap();
    let cold = |mut snapshot: Snapshot| {
        scope_snapshot(&mut snapshot, &config, desk);
        counts(&snapshot.feed)
    };
    assert_eq!(cold(staged.clone()), (40, 40));
    assert_eq!(counts(&FeedRefresh::from_snapshots([&staged], &config, NOW).items), (40, 40));
    assert_eq!(counts(&FeedRefresh::restore_after_connect(&config, &backend, [FeedRefresh::cached_snapshot(&staged)], NOW).items), (40, 40));
}

#[test]
fn large_settled_jira_scope_borrows_views_and_makes_no_reads() {
    let (mut config, mut backend) = demo::build().unwrap();
    config.repos.clear();
    config.desks.truncate(1);
    config.desks[0].trackers.clear();
    config.desks[0].projects.clear();
    let probe = Arc::new(Probe::default());
    let source = jira(&probe, demo::SHOP, &mut config, &mut backend);
    let viewed: Vec<_> = (1..=10_000).map(|id| Ticket { comment_count: 0, ..view_ticket(id) }).collect();
    let tickets = BTreeMap::from([(source.clone(), viewed)]);
    let snapshot = Snapshot::default();
    let run = |previous: &FeedRefresh| {
        load_feed(&config, &backend, FeedRequest { active_desk: demo::SHOP, tickets: &tickets, snapshot: &snapshot, previous, only: None, now: NOW })
    };
    let (_, index) = ticket_scope(&config, &tickets, &source, &[]);
    assert_eq!(index.len(), 10_000);
    assert!(tickets[&source].iter().all(|ticket| std::ptr::eq(index[&ticket.key].ticket, ticket)));
    let first = run(&FeedRefresh::default());
    let calls = std::mem::take(&mut *probe.calls.lock().unwrap());
    assert_eq!(calls.len(), 1, "only bounded assignee discovery, no per-ticket reads");
    assert!(calls[0].ends_with("/search/jql"));
    let settled = run(&first);
    assert_eq!(settled.items, first.items);
    assert_eq!(settled.items.len(), FEED_PER_CATEGORY_CAP);
    assert!(probe.calls.lock().unwrap().is_empty());
}
