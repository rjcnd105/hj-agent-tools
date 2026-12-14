//! The GitKraken comparison. `docs/parity/gitkraken-actions.tsv` lists what
//! GitKraken offers (read out of its app bundle), `docs/parity/map.tsv` says
//! what answers each row here. This test fails when an in-scope row has no
//! answer, or when an answer names something the desk does not have.

use hj_desk_core::action::{Env, RefTarget, RepoEnv, START_WORK, Target, Tracking, menu};
use hj_desk_core::cli;
use hj_desk_core::config::{Config, Desk, DeskTracker, Project, Repo, Tracker};
use hj_desk_core::fixture;
use hj_desk_core::forge::{ForgeRef, PrState, PullRequest};
use hj_desk_core::git::{Change, RefKind, Worktree};
use hj_desk_core::herdr::Terminal;
use hj_desk_core::ticket::{TicketKey, TicketProvider};
use hj_desk_core::workitem;
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

fn glob(pattern: &str, text: &str) -> bool {
    let parts: Vec<&str> = pattern.split('*').collect();
    if parts.len() == 1 {
        return pattern == text;
    }
    let (first, last) = (parts[0], parts[parts.len() - 1]);
    if !text.starts_with(first) || text.len() < first.len() + last.len() || !text[first.len()..].ends_with(last) {
        return false;
    }
    let mut rest = &text[first.len()..text.len() - last.len()];
    for part in &parts[1..parts.len() - 1] {
        match rest.find(part) {
            Some(at) => rest = &rest[at + part.len()..],
            None => return false,
        }
    }
    true
}

/// Every action id name (the part before `:`) that some right-click or drop offers.
fn offered() -> BTreeSet<String> {
    let mut config = Config {
        desks: vec![Desk {
            name: "acme".into(),
            trackers: vec![DeskTracker::new("jira", Tracker::jira("acme.atlassian.net", ""))],
            projects: vec![Project { key: "ABC".into(), tracker: "jira".into(), ..Default::default() }],
            repos: vec!["app".into()],
            ..Default::default()
        }],
        ..Default::default()
    };
    config.repos.push(Repo {
        id: "app".into(),
        path: "/r".into(),
        projects: vec![],
        forge: None,
        read_only: false,
        base: None,
        server: None,
        worktree: true,
        start_server: false,
    });
    let mut config = Config::load(std::path::Path::new("/nonexistent/hj-desk.json"))
        .map(|defaults| Config { agents: defaults.agents, editors: defaults.editors, ..config })
        .unwrap();
    let tree = |path: &str, branch: &str, is_main: bool| Worktree {
        path: path.into(),
        sha: "a".into(),
        branch: Some(branch.into()),
        is_main,
        locked: false,
        prunable: false,
    };
    let trees = vec![tree("/r", "main", true), tree("/w/x", "feature/ABC-134-x", false)];
    let repos = vec![RepoEnv {
        id: "app".into(),
        path: "/r".into(),
        base: "dev".into(),
        forge: Some(ForgeRef::Bitbucket { workspace: "ws".into(), slug: "app".into() }),
        worktrees: trees.clone(),
        server: None,
        undo: Default::default(),
        operations: Default::default(),
        physical_path: None,
        tracking: Tracking::Tracking { branch: "main".into(), upstream: "origin/main".into() },
    }];
    let terminal = Terminal {
        address: "t1".into(),
        parent: None,
        agent: Some("claude-code".into()),
        cwd: Some("/w/x".into()),
        state: "live".into(),
        status: Some("idle".into()),
        turn: None,
        place: None,
        name: None,
        labels: [("hj.url".to_owned(), "https://x.test:1/".to_owned())].into(),
    };
    let terminals = vec![terminal.clone()];
    let pr = |state| PullRequest {
        id: 7,
        title: "t".into(),
        source: "feature/ABC-135-y".into(),
        target: "dev".into(),
        state,
        url: "https://bitbucket.org/ws/app/pull-requests/7".into(),
        author: String::new(),
        author_id: None,
        description: String::new(),
        reviewers: Vec::new(),
        approvals: 0,
        comments: 0,
        build: None,
        merged_at: None,
        updated_at: None,
    };
    let branch = |name: &str, kind: RefKind| hj_desk_core::git::Branch {
        name: name.into(),
        kind,
        sha: "a".into(),
        upstream: None,
        ahead: 0,
        behind: 0,
        gone: false,
        worktree: None,
        is_head: false,
        committed_at: 0,
        subject: String::new(),
    };
    let branches = [branch("feature/ABC-134-x", RefKind::Local), branch("feature/ABC-135-y", RefKind::Local)];
    let items = workitem::build("app", &branches, &trees, &[pr(PrState::Open)], &terminals);
    let env = Env { config: &config, repos: &repos, terminals: &terminals, herdr_spaces: &[], items: &items, statuses: &BTreeMap::new(), use_wt: false };

    let tickets = fixture::Tickets::demo();
    let ticket = |key: &str| tickets.ticket(&TicketKey::parse(key).unwrap()).unwrap();
    let local = |name: &str| RefTarget::Branch { name: name.into(), kind: RefKind::Local };
    let remote = RefKind::Remote { remote: "origin".into() };
    let on = |name: &str, kind: RefKind, upstream: Option<&str>| Target::Branch {
        repo: "app".into(),
        name: name.into(),
        kind,
        upstream: upstream.map(str::to_owned),
        sha: "abc".into(),
    };
    let drop = |dragged, onto| Target::Drop { repo: "app".into(), dragged, onto };
    let file = |staged, unstaged| Target::File { dir: PathBuf::from("/w/x"), path: "src/a.rs".into(), staged, unstaged };
    let targets = vec![
        Target::Ticket { ticket: ticket("ABC-134"), transitions: tickets.transitions(&TicketKey::parse("ABC-134").unwrap()).unwrap() },
        Target::Ticket { ticket: ticket("ABC-135"), transitions: vec![] },
        Target::Tickets { tickets: vec![ticket("ABC-134"), ticket("ABC-135")] },
        on("feature/ABC-134-x", RefKind::Local, Some("origin/feature/ABC-134-x")),
        on("feature/ABC-135-y", RefKind::Local, None),
        on("origin/dev", remote.clone(), None),
        Target::Commit { repo: "app".into(), sha: "abc1234".into(), subject: "ABC-134 fix".into(), is_head: true },
        Target::Commit { repo: "app".into(), sha: "abc1234".into(), subject: "older".into(), is_head: false },
        Target::Commits { repo: "app".into(), shas: ["def2345".into(), "abc1234".into()].into() },
        Target::Tag { repo: "app".into(), name: "v1".into() },
        Target::Stash { repo: "app".into(), name: "stash@{0}".into() },
        Target::Worktree { repo: "app".into(), tree: trees[1].clone() },
        Target::Worktree { repo: "app".into(), tree: Worktree { locked: true, ..trees[1].clone() } },
        file(Some(Change::Modified), Some(Change::Modified)),
        file(None, Some(Change::Conflicted)),
        Target::CommitFile { repo: "app".into(), sha: "abc1234".into(), path: "src/a.rs".into() },
        Target::Changes { dir: "/w/x".into() },
        Target::PullRequest { repo: "app".into(), pr: pr(PrState::Open) },
        Target::PullRequest { repo: "app".into(), pr: pr(PrState::Merged) },
        Target::Agent { terminal: terminal.clone() },
        Target::Server { terminal },
        Target::Repo { repo: "app".into() },
        Target::Remote { repo: "app".into(), name: "origin".into(), url: "git@bitbucket.org:ws/app.git".into() },
        drop(local("feature/ABC-135-y"), local("main")),
        drop(local("feature/ABC-135-y"), RefTarget::Branch { name: "origin/dev".into(), kind: remote }),
        drop(RefTarget::Commit { sha: "abc1234".into() }, local("main")),
        drop(local("feature/ABC-135-y"), RefTarget::Commit { sha: "abc1234".into() }),
    ];
    let mut offered = targets.iter().flat_map(|target| menu(target, &env)).map(|item| item.id.split(':').next().unwrap().to_owned()).collect::<BTreeSet<_>>();
    config.repos.push(Repo { id: "api".into(), path: "/api".into(), ..config.repos[0].clone() });
    config.desks[0].repos.push("api".into());
    let repos = [repos[0].clone(), RepoEnv { id: "api".into(), path: "/api".into(), worktrees: vec![], ..repos[0].clone() }];
    let env = Env { config: &config, repos: &repos, terminals: &terminals, herdr_spaces: &[], items: &items, statuses: &BTreeMap::new(), use_wt: false };
    for target in &targets[..3] {
        let items = menu(target, &env);
        let start = items.iter().filter(|item| item.id.split(':').next() == Some(START_WORK)).collect::<Vec<_>>();
        assert_eq!(start.len(), 1, "one Start for {target:?}");
        assert_eq!(start[0].id, START_WORK);
        offered.insert(start[0].id.clone());
    }
    offered
}

#[test]
fn every_gitkraken_action_in_scope_has_an_answer() {
    let docs = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../docs/parity");
    let read = |name: &str| std::fs::read_to_string(docs.join(name)).unwrap_or_else(|err| panic!("{name}: {err}"));
    let map: Vec<Vec<String>> =
        read("map.tsv").lines().filter(|l| !l.starts_with('#') && !l.trim().is_empty()).map(|l| l.split('\t').map(str::to_owned).collect()).collect();
    for rule in &map {
        assert_eq!(rule.len(), 4, "a map row has four tab-separated cells: {rule:?}");
    }
    let offered = offered();
    let settings = serde_json::to_value(Config::default()).unwrap();
    let mut used = vec![false; map.len()];
    let mut tally: BTreeMap<&str, usize> = BTreeMap::new();
    let mut problems = Vec::new();

    for line in read("gitkraken-actions.tsv").lines().skip(1) {
        let cells: Vec<&str> = line.split('\t').collect();
        let (target, label, scope) = (cells[0], cells[2], cells[3]);
        if scope != "in" {
            continue;
        }
        let Some(at) = map.iter().position(|rule| (rule[0] == "*" || rule[0] == target) && glob(&rule[1], label)) else {
            problems.push(format!("no answer for {target}: {label}"));
            continue;
        };
        used[at] = true;
        let answer = map[at][2].as_str();
        let (kind, rest) = answer.split_once(':').unwrap_or(("action", answer));
        match kind {
            "skip" if rest.trim().len() < 10 => problems.push(format!("{target}: {label} is skipped without a reason")),
            "skip" => *tally.entry("skipped with a reason").or_default() += 1,
            "ui" => *tally.entry("answered by a part of the window").or_default() += 1,
            "cli" if !cli::COMMANDS.contains(&rest) => problems.push(format!("{target}: {label} names the unknown command {rest:?}")),
            "cli" => *tally.entry("answered by an hj-desk command").or_default() += 1,
            "setting" if rest.split('.').try_fold(&settings, |value, key| value.get(key)).is_none() => {
                problems.push(format!("{target}: {label} names the unknown setting {rest:?}"))
            }
            "setting" => *tally.entry("answered by a setting").or_default() += 1,
            _ if !offered.contains(answer) => problems.push(format!("{target}: {label} names the action {answer:?}, which no menu offers")),
            _ => *tally.entry("answered by a menu action").or_default() += 1,
        }
    }
    for (rule, used) in map.iter().zip(&used) {
        if !used {
            problems.push(format!("map row matches nothing: {} | {}", rule[0], rule[1]));
        }
    }
    assert!(problems.is_empty(), "{} problems:\n{}", problems.len(), problems.join("\n"));
    println!("GitKraken parity: {tally:?}; {} distinct actions offered here", offered.len());
    assert!(tally["answered by a menu action"] > 300, "{tally:?}");
}

#[test]
fn glob_matches_stars_anywhere() {
    assert!(glob("Mark * resolved", "Mark all resolved") && glob("Push*", "Push") && glob("*Custom Instructions", "Stash Custom Instructions"));
    assert!(!glob("Push", "Push to origin") && !glob("a*b", "ab c") && glob("a*b", "ab"));
}
