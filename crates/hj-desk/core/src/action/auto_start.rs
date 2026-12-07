use super::*;
use crate::auto_work::{self, ExecutionChoice, WorkMode};
use anyhow::Context as _;

pub const MAX_PARALLEL_STARTS: usize = 16;

/// The custom Start with Agent form uses the same action queue as registry actions.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AutoWorkInput {
    pub desk: String,
    pub repo: String,
    pub mode: WorkMode,
    #[serde(default = "yes")]
    pub create_worktree: bool,
    #[serde(default)]
    pub start_server: bool,
    pub base: String,
    pub head: Option<String>,
    pub available_presets: Vec<String>,
    pub manual: Option<ExecutionChoice>,
    /// One editable ticket context per launch. Work mode and safety rules are not editable here.
    pub edited_prompts: Vec<Option<String>>,
}

fn yes() -> bool {
    true
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AutoWork {
    pub repo: PathBuf,
    pub(crate) main: PathBuf,
    pub(crate) mode: WorkMode,
    pub launches: Vec<AutoWorkLaunch>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AutoWorkLaunch {
    pub item: WorkItem,
    pub agent: StartAgent,
    pub rationale: String,
    pub ticket_context: String,
    pub(crate) prompt: String,
    pub(crate) create: Option<Cmd>,
    pub(crate) server: Option<Cmd>,
}

pub fn auto_work_item(target: &Target) -> Option<MenuItem> {
    let Target::Tickets { tickets } = target else { return None };
    if tickets.is_empty() {
        return None;
    }
    let mut menu = Menu::new();
    menu.add(START_AUTO, "Start with Agent");
    menu.items.pop()
}

pub fn plan_auto_work(env: &Env, tickets: &[Ticket], input: &AutoWorkInput) -> Result<AutoWork> {
    ensure!(!tickets.is_empty(), "Select at least one ticket");
    let desk = env.config.desk(&input.desk).context("Desk is no longer available")?;
    let repo_settings = env.config.repo(&input.repo).filter(|repo| repo.in_desk(desk)).context("Repository is no longer on this Desk")?;
    let repo = env.repo(&input.repo)?;
    let read_only = desk.read_only
        || repo_settings.read_only
        || tickets.iter().any(|ticket| {
            ticket.source.as_ref().is_some_and(|source| {
                env.config
                    .desk(&source.desk)
                    .is_some_and(|desk| desk.read_only || desk.trackers.iter().any(|tracker| tracker.id == source.id && tracker.read_only))
            })
        });
    let agents = &env.config.agents;
    let default = env
        .config
        .last_start_agent
        .as_deref()
        .and_then(|name| agents.iter().find(|agent| agent.name == name && name != "none"))
        .or_else(|| agents.iter().find(|agent| agent.name == "claude"))
        .or_else(|| agents.iter().find(|agent| agent.name != "none"))
        .context("Configure an Agent before starting work")?;
    let repo_count = start_repos(env, tickets).len().max(1);
    let groups: Vec<&[Ticket]> = match input.mode {
        WorkMode::Combined | WorkMode::CurrentBranch => vec![tickets],
        WorkMode::Parallel => {
            ensure!(input.create_worktree, "Parallel branches require separate worktrees");
            ensure!((2..=MAX_PARALLEL_STARTS).contains(&tickets.len()), "Select 2–{MAX_PARALLEL_STARTS} tickets for parallel branches");
            let mut keys = HashSet::new();
            ensure!(tickets.iter().all(|ticket| keys.insert(&ticket.key)), "Parallel branches require distinct Ticket keys");
            tickets.iter().map(std::slice::from_ref).collect()
        }
    };
    if input.mode != WorkMode::CurrentBranch {
        ensure!(!input.base.trim().is_empty(), "Choose a base branch");
        ensure!(!input.base.starts_with('-'), "The base branch must not start with '-'");
    }
    let create_worktree = input.mode.creates_worktree(input.create_worktree);
    let occupied: Vec<_> = if input.start_server { env.terminals.iter().flat_map(Terminal::urls).collect() } else { vec![] };
    let mut reserved_ports = HashSet::new();
    let launches = groups
        .into_iter()
        .enumerate()
        .map(|(index, group)| {
            let keys = group.iter().map(|ticket| ticket.key.clone()).collect::<Vec<_>>();
            let (branch, current_tree) = if input.mode == WorkMode::CurrentBranch {
                let tree = repo.configured_worktree().context("Repository has no current Worktree")?;
                let current = tree.branch.as_deref().context("Current branch is unavailable on a detached HEAD")?;
                ensure!(Some(current) == input.head.as_deref(), "The current branch changed; reopen Start with Agent");
                (current.to_owned(), Some(tree.clone()))
            } else {
                let branch = env.config.branch.name(&keys, &group[0].title);
                if let Some(problem) = branch_name_problem(&branch) {
                    bail!(problem);
                }
                ensure!(lockable_ref(&branch), "Branch name is too long. Select fewer tickets or use Current branch.");
                (branch, None)
            };
            let (recommendation, rationale) = auto_work::recommend_staffing(
                group,
                input.mode,
                if input.mode == WorkMode::Parallel { 1 } else { repo_count },
                &input.available_presets,
                &default.name,
            );
            let agent = match input.manual.as_ref().unwrap_or(&recommendation) {
                ExecutionChoice::SingleAgent(name) => StartAgent::Single(
                    agents.iter().find(|agent| agent.name == *name && name != "none").ok_or_else(|| anyhow!("Agent {name} is no longer configured"))?.clone(),
                ),
                ExecutionChoice::TeamPreset(preset) => {
                    ensure!(valid_team_preset(preset) && input.available_presets.contains(preset), "Team {preset} is not installed");
                    StartAgent::Preset(preset.clone())
                }
            };
            let ticket_context = input.edited_prompts.get(index).and_then(Clone::clone).unwrap_or_else(|| auto_work::ticket_context(group));
            let prompt = auto_work::compose_prompt(&ticket_context, group, input.mode, &branch, create_worktree, read_only);
            ensure!(!prompt.contains('\0'), "The prompt cannot contain a NUL character");
            let (create, dir) = if let Some(tree) = &current_tree {
                (None, tree.path.clone())
            } else {
                let cmd = git(&repo.path);
                // Read-only Desks must not hand local checkout over to configured hooks.
                let cmd = if read_only { cmd.args(["-c", "core.hooksPath=/dev/null"]) } else { cmd };
                if create_worktree {
                    let dir = worktree_dir(repo, &branch);
                    let cmd = cmd.args(["worktree", "add", "--no-track", "--no-guess-remote", "-b", &branch, "--"]).arg(dir.to_string_lossy()).arg(&input.base);
                    (Some(cmd), dir)
                } else {
                    let dir = repo.configured_worktree().map_or_else(|| repo.path.clone(), |tree| tree.path.clone());
                    (Some(cmd.args(["checkout", "--no-track", "-b", &branch, &input.base])), dir)
                }
            };
            let server = if input.start_server { Some(server_command(repo, &dir, &branch, &occupied, &mut reserved_ports)?) } else { None };
            let rationale = if input.manual.is_some() { "Manual override".into() } else { rationale };
            Ok(AutoWorkLaunch { item: planned_work_item(repo, &branch, keys, current_tree), agent, rationale, ticket_context, prompt, create, server })
        })
        .collect::<Result<_>>()?;
    let main = repo.worktrees.iter().find(|tree| tree.is_main).map_or_else(|| repo.path.clone(), |tree| tree.path.clone());
    Ok(AutoWork { repo: repo.path.clone(), main, mode: input.mode, launches })
}

fn lockable_ref(branch: &str) -> bool {
    // Git stores a newly written ref under refs/heads/ and appends ".lock"
    // to its leaf. macOS and the supported Unix filesystems allow 255 bytes
    // in each path component. Count bytes, not characters or slash separators.
    const NAME_MAX: usize = 255;
    let mut parts = branch.rsplit('/');
    parts.next().is_some_and(|leaf| leaf.len() <= NAME_MAX - ".lock".len()) && parts.all(|name| name.len() <= NAME_MAX)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{Desk, Repo};
    use crate::exec::{self, Services};
    use crate::run::{Output, Runner};
    use crate::ticket::Trackers;
    use serde_json::json;
    use std::sync::Mutex;

    const CHECKOUT: &str = "/fixture/shop-checkout";

    fn repository(read_only: bool) -> (Config, RepoEnv) {
        let settings = Repo {
            id: "shop".into(),
            path: CHECKOUT.into(),
            projects: vec!["ABC".into()],
            read_only,
            forge: None,
            base: Some("main".into()),
            server: Some(ServerSpec { argv: vec!["npm".into(), "--port={port}".into()], url: "http://localhost:{port}/".into(), port: 3000 }),
            worktree: true,
            start_server: false,
        };
        let checkout = Worktree { path: settings.path.clone(), sha: "abc".into(), branch: Some("main".into()), is_main: false, locked: false, prunable: false };
        let repo = RepoEnv {
            id: settings.id.clone(),
            path: settings.path.clone(),
            base: "main".into(),
            forge: None,
            worktrees: vec![checkout],
            server: settings.server.clone(),
            undo: Default::default(),
            tracking: Tracking::NoRemote,
        };
        let config = Config {
            desks: vec![Desk { name: "Shop".into(), repos: vec![settings.id.clone()], ..Desk::default() }],
            repos: vec![settings],
            agents: vec![AgentSpec { name: "claude".into(), argv: vec!["claude".into()], oneshot: vec![], view_limit: Default::default() }],
            ..Config::default()
        };
        (config, repo)
    }

    fn env<'a>(config: &'a Config, repo: &'a RepoEnv, terminals: &'a [Terminal]) -> Env<'a> {
        static STATUSES: BTreeMap<String, Vec<Status>> = BTreeMap::new();
        Env { config, repos: std::slice::from_ref(repo), terminals, herdr_spaces: &[], items: &[], statuses: &STATUSES, use_wt: false }
    }

    fn request(mode: WorkMode, worktree: Option<bool>, server: Option<bool>) -> AutoWorkInput {
        let mut value = json!({
            "desk": "Shop", "repo": "shop", "mode": mode, "base": "main", "head": "main",
            "available_presets": ["example-team"], "manual": {"TeamPreset": "example-team"}, "edited_prompts": []
        });
        if let Some(worktree) = worktree {
            value["create_worktree"] = json!(worktree);
        }
        if let Some(server) = server {
            value["start_server"] = json!(server);
        }
        serde_json::from_value(value).unwrap()
    }

    fn tickets() -> [Ticket; 2] {
        [crate::fixture::ticket("ABC-17", "Feature", "할 일", None), crate::fixture::ticket("ABC-22", "Report", "할 일", None)]
    }

    #[test]
    fn combined_uses_a_new_worktree_by_default_or_switches_the_configured_checkout() {
        for read_only in [false, true] {
            let (config, repo) = repository(read_only);
            let env = env(&config, &repo, &[]);
            for worktree in [None, Some(false)] {
                let request = request(WorkMode::Combined, worktree, None);
                let launch = plan_auto_work(&env, &tickets(), &request).unwrap().launches.remove(0);
                let branch = launch.item.branch.as_str();
                let dir = worktree_dir(&repo, branch);
                let mut expected = vec!["git", "-C", CHECKOUT];
                if read_only {
                    expected.extend(["-c", "core.hooksPath=/dev/null"]);
                }
                if worktree.is_none() {
                    expected.extend(["worktree", "add", "--no-track", "--no-guess-remote", "-b", branch, "--", dir.to_str().unwrap(), "main"]);
                    assert!(launch.prompt.contains("Use the new worktree"));
                } else {
                    expected.extend(["checkout", "--no-track", "-b", branch, "main"]);
                    assert!(launch.prompt.contains("Use the existing checkout, now switched to this branch"));
                }
                assert_eq!(launch.create.unwrap().argv(), expected);
                assert!(launch.server.is_none(), "old payloads do not opt into server launch");
            }
        }
    }

    #[test]
    fn parallel_requires_worktrees_and_unconfigured_server_requests_are_rejected() {
        let (config, mut repo) = repository(false);
        let failure = plan_auto_work(&env(&config, &repo, &[]), &tickets(), &request(WorkMode::Parallel, Some(false), None)).unwrap_err();
        assert_eq!(failure.to_string(), "Parallel branches require separate worktrees");
        repo.server = None;
        let failure = plan_auto_work(&env(&config, &repo, &[]), &tickets(), &request(WorkMode::Combined, Some(false), Some(true))).unwrap_err();
        assert_eq!(failure.to_string(), "no dev server is set for shop");
    }

    #[test]
    fn planned_dev_servers_use_the_exact_checkout_and_reserve_ports_across_launches() {
        let (config, repo) = repository(false);
        let terminals = [Terminal {
            address: "t5".into(),
            parent: None,
            agent: None,
            cwd: None,
            state: "live".into(),
            status: None,
            turn: None,
            place: None,
            name: None,
            labels: BTreeMap::from([("hj.url".into(), "http://localhost:3000/".into())]),
        }];
        let env = env(&config, &repo, &terminals);
        for (mode, worktree) in [(WorkMode::Combined, false), (WorkMode::Combined, true), (WorkMode::Parallel, true), (WorkMode::CurrentBranch, false)] {
            let work = plan_auto_work(&env, &tickets(), &request(mode, Some(worktree), Some(true))).unwrap();
            assert_eq!(work.launches.len(), if mode == WorkMode::Parallel { 2 } else { 1 });
            for (index, launch) in work.launches.iter().enumerate() {
                assert_eq!(launch.create.is_none(), mode == WorkMode::CurrentBranch);
                let branch = &launch.item.branch;
                let dir = if worktree { worktree_dir(&repo, branch) } else { repo.path.clone() };
                let port = 3001 + index;
                let server = launch.server.as_ref().unwrap().argv();
                assert_eq!(&server[5..7], ["--cwd", dir.to_str().unwrap()]);
                assert!(server.contains(&format!("hj.url=http://localhost:{port}/").as_str()));
                assert!(server.contains(&format!("--port={port}").as_str()));
            }
        }
    }

    #[test]
    fn parallel_server_plan_reserves_ports_even_when_proxy_urls_do_not_expose_them() {
        let (config, mut repo) = repository(false);
        repo.server.as_mut().unwrap().url = "https://dev.example.test/{slug}/".into();
        let work = plan_auto_work(&env(&config, &repo, &[]), &tickets(), &request(WorkMode::Parallel, Some(true), Some(true))).unwrap();
        assert_eq!(work.launches.len(), 2);
        for (launch, port) in work.launches.iter().zip([3000, 3001]) {
            let argv = launch.server.as_ref().unwrap().argv();
            assert!(argv.contains(&format!("--port={port}").as_str()), "{argv:?}");
        }
    }

    #[test]
    fn parallel_server_plan_fails_when_no_distinct_port_remains() {
        let (config, mut repo) = repository(false);
        repo.server.as_mut().unwrap().port = u16::MAX;
        let env = env(&config, &repo, &[]);
        let single = plan_auto_work(&env, &tickets(), &request(WorkMode::Combined, Some(true), Some(true))).unwrap();
        assert!(single.launches[0].server.as_ref().unwrap().argv().contains(&"--port=65535"));
        let error = plan_auto_work(&env, &tickets(), &request(WorkMode::Parallel, Some(true), Some(true))).unwrap_err();
        assert_eq!(error.to_string(), "no dev server port is available for shop at or above 65535");
    }

    #[test]
    fn new_branch_plans_reject_option_like_base_values_from_serialized_requests() {
        let (config, repo) = repository(true);
        let env = env(&config, &repo, &[]);
        for (mode, worktree) in [(WorkMode::Combined, false), (WorkMode::Combined, true), (WorkMode::Parallel, true)] {
            for base in ["-", "--", "--quiet"] {
                let mut input = serde_json::to_value(request(mode, Some(worktree), None)).unwrap();
                input["base"] = json!(base);
                let request = serde_json::from_value(input).unwrap();
                let error = plan_auto_work(&env, &tickets(), &request).unwrap_err();
                assert_eq!(error.to_string(), "The base branch must not start with '-'");
            }
        }
    }

    #[derive(Default)]
    struct StartRunner {
        commands: Mutex<Vec<Cmd>>,
        fail_agent: bool,
        fail_create: bool,
    }

    impl Runner for StartRunner {
        fn run(&self, cmd: &Cmd) -> Result<Output> {
            self.commands.lock().unwrap().push(cmd.clone());
            let (code, stdout, stderr) = match cmd.argv().as_slice() {
                ["git", "-C", CHECKOUT, "symbolic-ref", "--quiet", "HEAD"] => (0, "refs/heads/main\n", ""),
                ["git", "-C", CHECKOUT, "worktree", "add", ..] if self.fail_create => (1, "", "branch already exists"),
                ["hc-team", "launch", ..] if self.fail_agent => (1, "", "team start refused"),
                ["hc-team", "launch", ..] => (0, r#"{"runId":"fixture","roles":[{"id":"dev","address":"t7","sent":true,"started":true}]}"#, ""),
                ["hc", "label", ..] => (0, "", ""),
                ["hc", "run", ..] => (1, "", "port already in use"),
                _ => panic!("unexpected command: {:?}", cmd.argv()),
            };
            Ok(Output { code, stdout: stdout.into(), stderr: stderr.into() })
        }
    }

    #[test]
    fn server_runs_in_the_current_checkout_after_agent_and_failure_is_only_a_warning() {
        let (config, repo) = repository(false);
        let env = env(&config, &repo, &[]);
        for (mode, fail_create, fail_agent) in
            [(WorkMode::CurrentBranch, false, false), (WorkMode::CurrentBranch, false, true), (WorkMode::Combined, true, false)]
        {
            let work = plan_auto_work(&env, &tickets(), &request(mode, Some(true), Some(true))).unwrap();
            let runner = StartRunner { fail_agent, fail_create, ..StartRunner::default() };
            let report = exec::run(&[Step::StartAuto(Box::new(work))], &Services { runner: &runner, tickets: &Trackers::default(), forges: &BTreeMap::new() });
            let commands = runner.commands.lock().unwrap();
            let server = commands.iter().position(|cmd| cmd.argv().starts_with(&["hc", "run"]));
            if fail_create || fail_agent {
                assert!(!report.ok());
                assert!(server.is_none());
                assert!(report.warnings.is_empty());
            } else {
                assert!(report.ok(), "{report:?}");
                let server = server.expect("the requested server must run");
                let agent = commands.iter().position(|cmd| cmd.program == "hc-team").unwrap();
                assert!(server > agent);
                assert_eq!(commands[agent].cwd.as_deref(), Some(Path::new(CHECKOUT)));
                let server = commands[server].argv();
                assert_eq!(server[5..7], ["--cwd", CHECKOUT]);
                assert_eq!(report.warnings.len(), 1);
                assert!(report.warnings[0].contains("port already in use"));
            }
        }
    }

    #[test]
    fn new_branch_reserves_lock_suffix_bytes_only_on_the_leaf() {
        assert!(lockable_ref(&format!("{}/{}", "x".repeat(255), "é".repeat(125))));
        assert!(!lockable_ref(&format!("{}/{}", "x".repeat(256), "é".repeat(125))));
        assert!(!lockable_ref(&format!("feature/{}x", "é".repeat(125))));
    }
}
