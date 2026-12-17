use super::*;
use crate::auto_work::{self, BranchSummaries, ExecutionChoice, WorkMode};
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
    /// Branch mode: the branch to work on.
    #[serde(default)]
    pub branch: Option<BranchStart>,
    /// What the Branch Naming generator wrote; a new branch is named by title without it.
    #[serde(default)]
    pub summaries: BranchSummaries,
}

/// A branch Start with Agent works on, picked in the Graph, Worktrees or Work.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BranchStart {
    pub repo: String,
    /// The local branch the agent works on.
    pub branch: String,
    /// The remote branch to create it from when it has no local branch yet.
    pub from: Option<String>,
}

impl BranchStart {
    /// `None` for a detached HEAD or a Target that is not a branch.
    pub fn of(target: &Target, env: &Env) -> Option<Self> {
        match target {
            Target::Branch { repo, name, kind, .. } => {
                let local = *kind == RefKind::Local || work_item_of(target, env).is_some_and(|item| item.local.is_some());
                Some(Self { repo: repo.clone(), branch: bare_branch(name, kind).to_owned(), from: (!local).then(|| name.clone()) })
            }
            Target::Worktree { repo, tree } => Some(Self { repo: repo.clone(), branch: tree.branch.clone()?, from: None }),
            _ => None,
        }
    }
}

fn yes() -> bool {
    true
}

/// A local branch that already exists when Start with Agent would otherwise create it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExistingBranch {
    pub repo: String,
    pub branch: String,
    pub has_worktree: bool,
    pub running_agents: usize,
    pub sendable_agent: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AutoWork {
    pub repo: PathBuf,
    pub(crate) main: PathBuf,
    pub(crate) mode: WorkMode,
    pub launches: Vec<AutoWorkLaunch>,
}

impl AutoWork {
    /// An existing local branch that prevents `One branch` from creating a new branch.
    pub fn blocking_existing_branch(&self) -> Option<&ExistingBranch> {
        (self.mode == WorkMode::Combined).then(|| self.launches.first().and_then(|launch| launch.existing.as_ref())).flatten()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AutoWorkLaunch {
    pub item: WorkItem,
    pub agent: StartAgent,
    pub rationale: String,
    pub ticket_context: String,
    pub existing: Option<ExistingBranch>,
    pub(crate) prompt: String,
    pub(crate) create: Option<Cmd>,
    pub(crate) server: Option<Cmd>,
}

/// Tickets may be empty only for a branch, which `plan_auto_work` checks against the request.
pub fn auto_work_item(target: &Target) -> Option<MenuItem> {
    let Target::Tickets { .. } = target else { return None };
    let mut menu = Menu::new();
    menu.add(START_AUTO, "Start with Agent");
    menu.items.pop()
}

pub fn plan_auto_work(env: &Env, tickets: &[Ticket], input: &AutoWorkInput) -> Result<AutoWork> {
    ensure!(!tickets.is_empty() || input.mode == WorkMode::Branch, "Select at least one ticket");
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
        WorkMode::Combined | WorkMode::CurrentBranch | WorkMode::Branch => vec![tickets],
        WorkMode::Parallel => {
            ensure!(input.create_worktree, "Parallel branches require separate worktrees");
            ensure!((2..=MAX_PARALLEL_STARTS).contains(&tickets.len()), "Select 2–{MAX_PARALLEL_STARTS} tickets for parallel branches");
            let mut keys = HashSet::new();
            ensure!(tickets.iter().all(|ticket| keys.insert(&ticket.key)), "Parallel branches require distinct Ticket keys");
            tickets.iter().map(std::slice::from_ref).collect()
        }
    };
    if matches!(input.mode, WorkMode::Combined | WorkMode::Parallel) {
        ensure!(!input.base.trim().is_empty(), "Choose a base branch");
        ensure!(!input.base.starts_with('-'), "The base branch must not start with '-'");
    }
    let create_worktree = input.mode.creates_worktree(input.create_worktree);
    let picked = match input.mode {
        WorkMode::Branch => {
            let start = input.branch.as_ref().filter(|start| start.repo == input.repo).context("Choose a branch in this Repository")?;
            ensure!(!start.branch.is_empty() && !start.branch.starts_with('-'), "The branch name must not start with '-'");
            ensure!(!start.from.as_deref().is_some_and(|from| from.starts_with('-')), "The remote branch must not start with '-'");
            Some(start)
        }
        _ => None,
    };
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
            } else if let Some(start) = &picked {
                (start.branch.clone(), repo.worktrees.iter().find(|tree| tree.branch.as_deref() == Some(start.branch.as_str())).cloned())
            } else {
                let summary = input.summaries.for_group(input.mode, group);
                let branch = env.config.branch.name(&keys, summary.unwrap_or(&group[0].title));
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
                if let Some(start) = &picked {
                    // The branch exists; give it a worktree, tracking its remote branch when it has no local one.
                    let dir = worktree_dir(repo, &branch);
                    let cmd = match &start.from {
                        Some(from) => cmd.args(["worktree", "add", "--track", "-b", &branch, "--"]).arg(dir.to_string_lossy()).arg(from),
                        None => cmd.args(["worktree", "add", "--"]).arg(dir.to_string_lossy()).arg(&branch),
                    };
                    (Some(cmd), dir)
                } else if create_worktree {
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
            let existing = matches!(input.mode, WorkMode::Combined | WorkMode::Parallel).then(|| existing_local_branch(env, repo, &branch)).flatten();
            Ok(AutoWorkLaunch {
                item: planned_work_item(repo, &branch, keys, current_tree),
                agent,
                rationale,
                ticket_context,
                existing,
                prompt,
                create,
                server,
            })
        })
        .collect::<Result<_>>()?;
    let main = repo.worktrees.iter().find(|tree| tree.is_main).map_or_else(|| repo.path.clone(), |tree| tree.path.clone());
    Ok(AutoWork { repo: repo.path.clone(), main, mode: input.mode, launches })
}

fn existing_local_branch(env: &Env, repo: &RepoEnv, branch: &str) -> Option<ExistingBranch> {
    if let Some(item) = env.items.iter().find(|item| {
        item.repo == repo.id
            && item.branch == branch
            && (item.local.is_some() || item.worktree.as_ref().is_some_and(|tree| !tree.prunable && tree.branch.as_deref() == Some(branch)))
    }) {
        let has_worktree = item.worktree.as_ref().is_some_and(|tree| !tree.prunable)
            || repo.worktrees.iter().any(|tree| !tree.prunable && tree.branch.as_deref() == Some(branch));
        let live: Vec<&Terminal> = item.agents.iter().filter(|terminal| terminal.is_handoff_agent()).collect();
        let leaders = ticket_parent_agents(live.iter().copied(), env.terminals);
        let sendable_agent =
            leaders.into_iter().chain(live.iter().copied()).find(|terminal| can_send_to_running_agent(terminal)).map(|terminal| terminal.address.clone());
        return Some(ExistingBranch { repo: repo.id.clone(), branch: branch.to_owned(), has_worktree, running_agents: live.len(), sendable_agent });
    }
    repo.worktrees.iter().any(|tree| !tree.prunable && tree.branch.as_deref() == Some(branch)).then(|| ExistingBranch {
        repo: repo.id.clone(),
        branch: branch.to_owned(),
        has_worktree: true,
        running_agents: 0,
        sendable_agent: None,
    })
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
            operations: Default::default(),
            physical_path: None,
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
                ["git", "-C", CHECKOUT, "--no-optional-locks", "worktree", "list", "--porcelain"] => (0, "", ""),
                ["git", "-C", CHECKOUT, "worktree", "add", ..] if self.fail_create => (1, "", "branch already exists"),
                ["hj-team", "launch", ..] if self.fail_agent => (1, "", "team start refused"),
                ["hj-team", "launch", ..] => (0, r#"{"runId":"fixture","roles":[{"id":"dev","address":"t7","sent":true,"started":true}]}"#, ""),
                ["herdr-app", "ls"] => (2, "", "herdr-app: no Herdr window (fixture)"),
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
                let agent = commands.iter().position(|cmd| cmd.program == "hj-team").unwrap();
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
    fn branch_mode_works_on_the_picked_branch_in_its_own_worktree() {
        let (config, mut repo) = repository(true);
        repo.worktrees.push(Worktree { path: "/fixture/shop-docs".into(), branch: Some("docs".into()), ..repo.worktrees[0].clone() });
        let env = env(&config, &repo, &[]);
        let start = |branch: &str, from: Option<&str>| {
            let mut input = request(WorkMode::Branch, None, None);
            input.base.clear();
            input.branch = Some(BranchStart { repo: "shop".into(), branch: branch.into(), from: from.map(Into::into) });
            input
        };
        let hooks = ["git", "-C", CHECKOUT, "-c", "core.hooksPath=/dev/null", "worktree", "add"];
        for (branch, from, tail) in [("fix", None, vec!["--"]), ("fix", Some("origin/fix"), vec!["--track", "-b", "fix", "--"])] {
            let launch = plan_auto_work(&env, &[], &start(branch, from)).unwrap().launches.remove(0);
            let dir = worktree_dir(&repo, "fix");
            let mut expected = [&hooks[..], &tail].concat();
            expected.extend([dir.to_str().unwrap(), from.unwrap_or("fix")]);
            assert_eq!(launch.create.unwrap().argv(), expected);
            assert_eq!((launch.item.branch.as_str(), launch.item.tickets.len()), ("fix", 0));
            assert!(launch.prompt.contains("Work on the existing branch `fix` in its own worktree. Do not create or switch branches."), "{}", launch.prompt);
            assert!(!launch.prompt.contains("commit"), "no Ticket, so no commit-key rule:\n{}", launch.prompt);
        }

        let launch = plan_auto_work(&env, &tickets()[..1], &start("docs", None)).unwrap().launches.remove(0);
        assert!(launch.create.is_none(), "a branch with a worktree is used as it is");
        assert_eq!(launch.item.worktree_path().unwrap(), Path::new("/fixture/shop-docs"));
        assert!(launch.prompt.contains("ABC-17"));

        for (input, error) in [
            (request(WorkMode::Branch, None, None), "Choose a branch in this Repository"),
            (
                AutoWorkInput { branch: Some(BranchStart { repo: "other".into(), branch: "fix".into(), from: None }), ..start("fix", None) },
                "Choose a branch in this Repository",
            ),
            (start("-x", None), "The branch name must not start with '-'"),
            (start("fix", Some("--upload-pack=x")), "The remote branch must not start with '-'"),
        ] {
            assert_eq!(plan_auto_work(&env, &[], &input).unwrap_err().to_string(), error);
        }
        let error = plan_auto_work(&env, &[], &request(WorkMode::Combined, None, None)).unwrap_err();
        assert_eq!(error.to_string(), "Select at least one ticket", "only a branch start may go without Tickets");
    }

    #[test]
    fn new_branches_take_the_generated_summary_and_fall_back_to_the_title() {
        let (config, repo) = repository(false);
        let env = env(&config, &repo, &[]);
        let tickets = tickets();
        let branches = |mode, summaries: &BranchSummaries| {
            let mut input = request(mode, Some(true), None);
            input.summaries = summaries.clone();
            plan_auto_work(&env, &tickets, &input).unwrap().launches.into_iter().map(|launch| launch.item.branch).collect::<Vec<_>>()
        };
        let none = BranchSummaries::default();
        assert_eq!(branches(WorkMode::Combined, &none), ["feature/ABC-17,ABC-22-feature"]);
        assert_eq!(branches(WorkMode::Parallel, &none), ["feature/ABC-17-feature", "feature/ABC-22-report"]);

        // A serialized request is untrusted: the summary is slugged again before it names a ref.
        let mut written = BranchSummaries { all: Some("Coupon filter ../x ~1".into()), ..BranchSummaries::default() };
        written.each.insert(tickets[1].key.clone(), "weekly-sales-export".into());
        assert_eq!(branches(WorkMode::Combined, &written), ["feature/ABC-17,ABC-22-coupon-filter-x-1"]);
        assert_eq!(branches(WorkMode::Parallel, &written), ["feature/ABC-17-feature", "feature/ABC-22-weekly-sales-export"]);
    }

    #[test]
    fn new_branch_reserves_lock_suffix_bytes_only_on_the_leaf() {
        assert!(lockable_ref(&format!("{}/{}", "x".repeat(255), "é".repeat(125))));
        assert!(!lockable_ref(&format!("{}/{}", "x".repeat(256), "é".repeat(125))));
        assert!(!lockable_ref(&format!("feature/{}x", "é".repeat(125))));
    }
}
