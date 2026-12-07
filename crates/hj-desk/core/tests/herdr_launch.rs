use anyhow::Result;
use hj_desk_core::{
    git::Worktree,
    herdr::{self, AgentSpec},
    run::{Cmd, Output, Runner},
    ticket::TicketKey,
    workitem::WorkItem,
};
use serde_json::{Value, json};
use std::{collections::BTreeMap, path::Path, sync::Mutex};

const MAIN: &str = "/fixtures/work/photo-library";
const FOLDER: &str = "/fixtures/trees/feature";
const OTHER: &str = "/fixtures/work/photo-library-archive";

struct Herdr {
    spaces: Vec<Value>,
    listing: Option<Vec<Value>>,
    foreground: BTreeMap<&'static str, &'static str>,
    shell: Option<Vec<String>>,
    seen: Mutex<Vec<Cmd>>,
}

impl Herdr {
    fn new(spaces: Vec<Value>, listing: Option<Vec<Value>>) -> Self {
        Self { spaces, listing, foreground: BTreeMap::new(), shell: None, seen: Mutex::new(Vec::new()) }
    }

    fn tab(&self) -> Value {
        let cmds = self.seen.lock().unwrap();
        let cmd = cmds.iter().find(|cmd| cmd.argv().starts_with(&["herdr-app", "do", "tab.new"])).expect("a tab was started");
        serde_json::from_str(&cmd.args[2]).unwrap()
    }
}

impl Runner for Herdr {
    fn run(&self, cmd: &Cmd) -> Result<Output> {
        self.seen.lock().unwrap().push(cmd.clone());
        let stdout = match cmd.argv().as_slice() {
            ["herdr-app", "ls"] => json!({ "spaces": self.spaces }).to_string(),
            ["hc", "ls", "--json"] => json!({ "terminals": self.listing.as_ref().ok_or_else(|| anyhow::anyhow!("listing unavailable"))? }).to_string(),
            ["hc", "get", "--json", "--", address] => {
                let cwd = self.foreground.get(address).ok_or_else(|| anyhow::anyhow!("cwd unavailable"))?;
                json!({ "foreground": { "cwd": cwd } }).to_string()
            }
            ["herdr-app", "do", "space.new", ..] => json!({ "space": "new-space" }).to_string(),
            ["herdr-app", "do", "tab.new", ..] => json!({ "terminal": "t-tab" }).to_string(),
            ["hc", "run", "--bg", ..] => json!({ "address": "t-shell" }).to_string(),
            ["hc", "label", "--", "t-tab", ..] => String::new(),
            argv => panic!("unexpected Herdr command: {argv:?}"),
        };
        Ok(Output { code: 0, stdout, stderr: String::new() })
    }

    fn herdr_shell(&self) -> Option<Vec<String>> {
        self.shell.clone()
    }
}

fn space(id: &str, name: Option<&str>, folder: Option<&str>, active: bool, addresses: &[&str]) -> Value {
    let terminals = addresses.iter().map(|address| json!({ "terminal": address })).collect::<Vec<_>>();
    json!({ "id": id, "name": name, "folder": folder, "active": active, "tabs": [{ "id": id, "terminals": terminals }] })
}

fn terminal(address: &str, cwd: &str, state: &str) -> Value {
    json!({ "address": address, "cwd": cwd, "state": state })
}

fn agent(argv: &[&str]) -> AgentSpec {
    AgentSpec { name: "test agent".to_owned(), argv: argv.iter().map(|arg| (*arg).into()).collect(), oneshot: vec![], view_limit: Default::default() }
}

fn launch(runner: &Herdr, spec: &AgentSpec, task: &str) -> herdr::StartedReview {
    let branch = "feature/ABC-1-gallery".to_owned();
    let item = WorkItem {
        repo: "demo".into(),
        branch: branch.clone(),
        tickets: vec![TicketKey::parse("ABC-1").unwrap()],
        local: None,
        remote: None,
        worktree: Some(Worktree { path: FOLDER.into(), branch: Some(branch), sha: "abcd".into(), is_main: false, locked: false, prunable: false }),
        prs: vec![],
        agents: vec![],
        servers: vec![],
    };
    let roots = herdr::RepositoryWorktrees { main: Path::new(MAIN), trees: &[] };
    herdr::start_review(runner, spec, roots, Some(&item), Path::new(FOLDER), "r-fixture", task).unwrap()
}

#[test]
fn herdr_space_rejects_stale_folder_and_uses_a_live_foreground_cwd() {
    let mut herdr = Herdr::new(
        vec![space("stale", Some("demo"), Some(MAIN), true, &["t1"]), space("live", None, Some(OTHER), false, &["t2"])],
        Some(vec![terminal("t1", MAIN, "live"), terminal("t2", OTHER, "live"), terminal("not-in-a-space", OTHER, "live")]),
    );
    herdr.foreground.extend([("t1", OTHER), ("t2", "/fixtures/trees/feature/src")]);
    launch(&herdr, &agent(&["agent"]), "review");
    assert_eq!(herdr.tab()["space"], "live");
    assert!(!herdr.seen.lock().unwrap().iter().any(|cmd| cmd.args.iter().any(|arg| arg == "not-in-a-space")));
}

#[test]
fn herdr_space_ranks_pure_then_names_then_active_then_sidebar_order() {
    let mut remote = space("remote", Some("demo"), Some(MAIN), true, &["machine/t1"]);
    remote["machine"] = "machine".into();
    let mixed = space("mixed", Some("demo"), Some(MAIN), true, &["t1", "t2"]);
    let pure = space("pure", None, None, true, &["t3", "t4"]);
    let named = space("named", Some("photo-library"), None, false, &["t3", "t4"]);
    let named_active = space("named-active", Some("demo"), None, true, &["t3", "t4"]);
    let named_later = space("named-later", Some("demo"), None, true, &["t3"]);
    let listing = vec![
        terminal("machine/t1", MAIN, "live"),
        terminal("t1", FOLDER, "live"),
        terminal("t2", OTHER, "live"),
        terminal("t3", "/fixtures/trees/feature/subdir", "live"),
        terminal("t4", OTHER, "finished"),
    ];
    let mut spaces = [remote, mixed, pure, named, named_active, named_later];
    for (n, expected) in [(2, "mixed"), (3, "pure"), (4, "named"), (5, "named-active"), (6, "named-active")] {
        let herdr = Herdr::new(spaces[..n].to_vec(), Some(listing.clone()));
        launch(&herdr, &agent(&["agent"]), "review");
        assert_eq!(herdr.tab()["space"], expected, "first {n} spaces");
    }
    spaces[4]["active"] = false.into();
    let herdr = Herdr::new(spaces[..5].to_vec(), Some(listing));
    launch(&herdr, &agent(&["agent"]), "review");
    assert_eq!(herdr.tab()["space"], "named");
}

#[test]
fn herdr_space_falls_back_to_uncontradicted_metadata_or_creates_one() {
    let stale = space("stale", Some("demo"), Some(MAIN), true, &["t1"]);
    let named = space("named", Some("demo"), None, false, &[]);
    let folder = space("folder", None, Some(MAIN), false, &[]);
    for (spaces, listing, expected) in [
        (vec![named.clone(), folder.clone(), stale.clone()], None, "stale"),
        (vec![named.clone(), folder, stale.clone()], Some(vec![terminal("t1", OTHER, "live")]), "folder"),
        (vec![named, stale.clone()], Some(vec![terminal("t1", OTHER, "live")]), "new-space"),
        (vec![stale], Some(vec![terminal("t1", OTHER, "live")]), "new-space"),
    ] {
        let herdr = Herdr::new(spaces, listing);
        launch(&herdr, &agent(&["agent"]), "review");
        assert_eq!(herdr.tab()["space"], expected);
    }
}

#[test]
fn herdr_space_does_not_reuse_a_matching_name_with_an_unrelated_folder() {
    let herdr = Herdr::new(vec![space("unrelated", Some("photo-library"), Some(OTHER), true, &[])], Some(vec![]));
    launch(&herdr, &agent(&["agent"]), "review");
    assert_eq!(herdr.tab()["space"], "new-space");
}

#[test]
fn configured_fish_shell_wraps_argv_in_one_startup_command_and_labels_the_terminal() {
    let mut herdr = Herdr::new(vec![space("repo-space", None, Some(MAIN), false, &[])], None);
    herdr.shell = Some(vec!["/opt/tools/fish".into(), "--login".into()]);
    let task = "line one: '$HOME\\bin'\n검토해 줘";
    let started = launch(&herdr, &agent(&["/opt/bin/agy", "two words"]), task);
    assert_eq!(started.address, "t-shell");
    assert!(started.label_error.is_none());
    let cmds = herdr.seen.into_inner().unwrap();
    assert_eq!(cmds.len(), 2, "listing and labelled hc launch; no tab.new or separate label call");
    assert_eq!(
        cmds[1].argv(),
        [
            "hc",
            "run",
            "--bg",
            "--json",
            "--keep",
            "--no-parent",
            "--cwd",
            FOLDER,
            "--label",
            "herdr.space=repo-space",
            "--label",
            "hj-desk.branch=feature/ABC-1-gallery",
            "--label",
            "hj-desk.tickets=ABC-1",
            "--label",
            "hj-desk.review=r-fixture",
            "--",
            "/opt/tools/fish",
            "--login",
            "-C",
            "'/opt/bin/agy' 'two words' '-i' 'line one: \\'$HOME\\\\bin\\'\n검토해 줘'",
        ]
    );
}

#[test]
fn configured_posix_shell_uses_interactive_config_and_returns_to_the_configured_shell() {
    for shell in ["/bin/bash", "/bin/zsh"] {
        let mut herdr = Herdr::new(vec![space("repo-space", None, Some(MAIN), false, &[])], None);
        herdr.shell = Some(vec![shell.into(), "--login".into()]);
        let started = launch(&herdr, &agent(&["codex"]), "don't expand $HOME");
        assert_eq!(started.address, "t-shell");
        let cmds = herdr.seen.into_inner().unwrap();
        let (_, argv) = cmds[1].args.split_at(cmds[1].args.iter().position(|arg| arg == "--").unwrap() + 1);
        assert_eq!(argv[..4], [shell, "--login", "-i", "-c"]);
        assert_eq!(argv[4], format!("'codex' '--no-daemon' 'don'\\''t expand $HOME'; exec '{shell}' '--login' '-i'"));
    }
}

#[test]
fn agent_prompt_flags_match_in_tab_new_and_direct_hc_launch() {
    for (argv, task, expected) in [
        (&["/opt/bin/agy"][..], "task", &["/opt/bin/agy", "-i"][..]),
        (&["agy"], "", &["agy"]),
        (&["agy", "-p"], "task", &["agy", "-p"]),
        (&["agy", "--prompt-interactive"], "task", &["agy", "--prompt-interactive"]),
        (&["/opt/bin/codex"], "task", &["/opt/bin/codex", "--no-daemon"]),
        (&["codex"], "", &["codex", "--no-daemon"]),
        (&["codex", "--no-daemon"], "task", &["codex", "--no-daemon"]),
        (&["codex", "exec"], "task", &["codex", "exec"]),
        (&["codex", "-m", "model", "exec"], "task", &["codex", "-m", "model", "exec"]),
        (&["codex", "-C", "exec"], "task", &["codex", "--no-daemon", "-C", "exec"]),
    ] {
        let mut herdr = Herdr::new(vec![space("repo-space", None, Some(MAIN), false, &[])], None);
        herdr.shell = Some(vec!["/opt/bin/unsupported-shell".into()]);
        let spec = agent(argv);
        assert_eq!(launch(&herdr, &spec, task).address, "t-tab");
        let tab = herdr.tab();
        assert_eq!(tab["argv"], json!(expected));
        assert_eq!(tab["task"], task);
        let cmd = herdr::run_agent_cmd(&spec, Path::new(FOLDER), task, &[]);
        let direct_argv = cmd.args.iter().skip_while(|arg| *arg != "--").skip(1).map(String::as_str).collect::<Vec<_>>();
        let expected = expected.iter().copied().chain((!task.is_empty()).then_some(task)).collect::<Vec<_>>();
        assert_eq!(direct_argv, expected);
    }
}
