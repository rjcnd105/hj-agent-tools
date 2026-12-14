use super::*;
use hj_desk_core::{
    action::{RepoEnv, Tracking},
    git::Worktree,
    herdr::REVIEW_LABEL,
    workitem,
};

fn tree(path: &str, branch: &str, prunable: bool) -> Worktree {
    Worktree { path: path.into(), sha: "abcdef".into(), branch: Some(branch.into()), is_main: false, locked: false, prunable }
}

fn terminal(address: &str, cwd: &str) -> Terminal {
    serde_json::from_value(serde_json::json!({"address": address, "agent": "pi", "cwd": cwd, "state": "live", "status": "idle"})).unwrap()
}

#[test]
fn classifies_the_whole_snapshot_by_link_then_repository_without_leaking_review_workers() {
    let linked = terminal("linked", "/tests/work/ABC-1/src");
    let mut review = terminal("review", "/tests/work/ABC-1/src");
    review.labels.insert(REVIEW_LABEL.into(), "private".into());
    let mut dead = terminal("dead", "/tests/shop");
    dead.state = "done".into();
    let mut shell = terminal("shell", "/tests/shop");
    shell.status = None;
    let mut blocked = terminal("blocked", "/tests/shop");
    blocked.status = Some("blocked".into());
    let terminals = vec![
        terminal("other", "/tests/shopping"),
        terminal("main", "/tests/shop/src"),
        terminal("side", "/tests/work/side/src"),
        terminal("prunable", "/tests/work/gone"),
        linked.clone(),
        linked,
        review,
        dead,
        shell,
        blocked,
    ];
    let worktrees = vec![tree("/tests/work/ABC-1", "feature/ABC-1", false), tree("/tests/work/side", "sidebar", false), tree("/tests/work/gone", "gone", true)];
    let items = workitem::build("shop", &[], &worktrees, &[], &terminals);
    let env = RepoEnv {
        id: "shop".into(),
        path: "/tests/shop".into(),
        base: "main".into(),
        forge: None,
        worktrees,
        server: None,
        undo: Default::default(),
        operations: Default::default(),
        physical_path: None,
        tracking: Tracking::NoRemote,
    };
    let snapshot = Snapshot { items, envs: vec![env], terminals, ..Default::default() };
    let desk = Desk { repos: vec!["shop".into()], ..Default::default() };
    let key = TicketKey::parse("ABC-1").unwrap();
    let agents = for_tickets(&snapshot, &Config::default(), &desk, [(&key, None)]);
    let scope = |agent: &RunningAgent| (agent.terminal.address.clone(), agent.tier, agent.can_send());
    assert_eq!(
        agents.iter().map(scope).collect::<Vec<_>>(),
        [
            ("linked".into(), Tier::Linked, true),
            ("main".into(), Tier::Project, true),
            ("side".into(), Tier::Project, true),
            ("blocked".into(), Tier::Project, false),
            ("other".into(), Tier::Other, true),
            ("prunable".into(), Tier::Other, true),
        ]
    );
    let unconfigured = for_tickets(&snapshot, &Config::default(), &Desk::default(), [(&key, None)]);
    assert_eq!(unconfigured.len(), 6);
    assert!(unconfigured.iter().all(|agent| agent.tier == Tier::Other));
}
