//! Runs menu items for real against throwaway git repositories. git, sh, rm
//! and env (which only wraps git) run; hc, herdr-app, open, pbcopy and wt are
//! recorded instead.

use hj_desk_core::action::{
    Answers, AutoWorkInput, BranchScope, BranchStart, CommentHerdrDestination, Env, FieldKind, GIT_AGENT, MenuItem, RefTarget, RepoEnv, START_AUTO,
    START_WITH_AGENT, StartAgent, Step, SuccessClass, Target, Tracking, ViewOp, dispatch_comment_herdr, menu, plan, plan_auto_work, success_class,
};
use hj_desk_core::auto_work::{ExecutionChoice, WorkMode};
use hj_desk_core::config::{Config, Desk, Project, Repo, ServerSpec};
use hj_desk_core::exec::{self, Report, Services};
use hj_desk_core::fixture;
use hj_desk_core::forge::{Forge, ForgeRef, PrState};
use hj_desk_core::git::{self, Change, RefKind};
use hj_desk_core::herdr::{self, Terminal};
use hj_desk_core::run::{Cmd, Output, Runner, System};
use hj_desk_core::ticket::{ReadOnlyTicketProvider, Status, StatusCategory, TicketKey, TicketProvider, Trackers};
use hj_desk_core::undo;
use hj_desk_core::workitem::{self, WorkItem};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

#[derive(Default)]
struct Recording {
    seen: Mutex<Vec<Cmd>>,
    worktree_reads: Mutex<BTreeMap<PathBuf, usize>>,
    preset_launch: Option<Output>,
    preset_label_failure: Option<String>,
    herdr_window: Option<(serde_json::Value, serde_json::Value)>,
}

impl Runner for Recording {
    fn run(&self, cmd: &Cmd) -> anyhow::Result<Output> {
        if cmd.program == "git"
            && let [flag, repo, git_flag, op, list, format] = cmd.args.as_slice()
            && [flag.as_str(), git_flag, op, list, format] == ["-C", "--no-optional-locks", "worktree", "list", "--porcelain"]
        {
            *self.worktree_reads.lock().unwrap().entry(PathBuf::from(repo)).or_default() += 1;
        }
        if matches!(cmd.program.as_str(), "git" | "sh" | "rm") {
            return System.run(cmd);
        }
        self.seen.lock().unwrap().push(cmd.clone());
        if cmd.program == "hj-team" && cmd.args.first().is_some_and(|arg| arg == "launch") {
            return self.preset_launch.clone().ok_or_else(|| anyhow::anyhow!("no fixture response for preset launch"));
        }
        if cmd.program == "hc"
            && let [verb, separator, address, ..] = cmd.args.as_slice()
            && verb == "label"
            && separator == "--"
            && self.preset_label_failure.as_ref() == Some(address)
        {
            return Ok(Output { code: 3, stdout: String::new(), stderr: "terminal no longer exists".into() });
        }
        if let Some((spaces, terminals)) = &self.herdr_window {
            let stdout = match cmd.argv().as_slice() {
                ["herdr-app", "ls"] => Some(spaces.to_string()),
                ["hc", "ls", "--json"] => Some(terminals.to_string()),
                ["herdr-app", "do", "space.new", ..] => Some(r#"{"space":"new-space"}"#.to_owned()),
                ["herdr-app", "do", "tab.new", ..] => Some(r#"{"terminal":"t-start"}"#.to_owned()),
                _ => None,
            };
            if let Some(stdout) = stdout {
                return Ok(Output { code: 0, stdout, stderr: String::new() });
            }
        }
        if *cmd == hj_desk_core::herdr::list_spaces_cmd() {
            return Ok(Output { code: 2, stdout: String::new(), stderr: "herdr-app: no Herdr window (fixture)".into() });
        }
        Ok(Output { code: 0, stdout: String::new(), stderr: String::new() })
    }
}

impl Recording {
    fn lines(&self) -> Vec<String> {
        self.seen.lock().unwrap().iter().map(Cmd::display).collect()
    }
}

struct TestDesk {
    root: PathBuf,
    repo: PathBuf,
    config: Config,
    runner: Recording,
    tickets: Arc<fixture::Tickets>,
    forges: BTreeMap<String, Box<dyn Forge>>,
    terminals: Vec<Terminal>,
    items: Vec<WorkItem>,
    statuses: BTreeMap<String, Vec<Status>>,
}

static NEXT: AtomicU32 = AtomicU32::new(0);

fn sh(dir: &Path, script: &str) -> String {
    let out = System.run(&Cmd::new("sh").args(["-ec", script]).cwd(dir)).unwrap();
    assert_eq!(out.code, 0, "{script}\n{}", out.stderr);
    out.stdout.trim().to_owned()
}

impl TestDesk {
    /// A repository with `main` and `dev` pushed to a bare `origin` next to it.
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!("hj-desk-actions-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let root = root.canonicalize().unwrap();
        sh(
            &root,
            "git init -q --bare origin.git
             git init -q -b main app && cd app
             git config user.email t@example.test && git config user.name T && git config commit.gpgsign false
             echo one > a.txt && git add . && git commit -qm 'first'
             git remote add origin ../origin.git && git push -q -u origin main
             git branch dev && git push -q -u origin dev",
        );
        let repo = root.join("app");
        let mut config = Config::default();
        config.repos.push(Repo {
            id: "app".into(),
            path: repo.clone(),
            projects: vec!["ABC".into()],
            forge: None,
            read_only: false,
            base: Some("dev".into()),
            server: Some(ServerSpec {
                argv: vec!["pnpm".into(), "dev".into(), "--port".into(), "{port}".into()],
                url: "https://app-local.test:{port}/".into(),
                port: 3394,
            }),
            worktree: true,
            start_server: true,
        });
        let abc = Project { key: "ABC".into(), on_start: Some("진행 중".into()), on_pr_opened: Some("리뷰 중".into()), ..Default::default() };
        config.desks = vec![Desk { name: "acme".into(), projects: vec![abc], repos: vec!["app".into()], ..Default::default() }];
        config.agents =
            vec![hj_desk_core::herdr::AgentSpec { name: "claude".into(), argv: vec!["claude".into()], oneshot: vec![], view_limit: Default::default() }];
        let mut forges: BTreeMap<String, Box<dyn Forge>> = BTreeMap::new();
        forges.insert("app".into(), Box::new(fixture::Prs::default()));
        Self {
            root,
            repo,
            config,
            runner: Recording::default(),
            tickets: Arc::new(fixture::Tickets::demo()),
            forges,
            terminals: Vec::new(),
            items: Vec::new(),
            statuses: BTreeMap::new(),
        }
    }

    fn repos(&self) -> Vec<RepoEnv> {
        self.config
            .repos
            .iter()
            .map(|repo| RepoEnv {
                id: repo.id.clone(),
                path: repo.path.clone(),
                base: repo.base.clone().unwrap(),
                forge: Some(ForgeRef::Bitbucket { workspace: "ws".into(), slug: repo.id.clone() }),
                worktrees: git::worktrees(&System, &repo.path).unwrap(),
                server: repo.server.clone(),
                undo: undo::offers(&System, &repo.path).unwrap(),
                operations: git::operation::Operation::read(&System, &repo.path).unwrap().map(|op| (repo.path.clone(), op)).into_iter().collect(),
                physical_path: None,
                tracking: Tracking::of(&git::branches(&System, &repo.path).unwrap(), &git::remotes(&System, &repo.path).unwrap()),
            })
            .collect()
    }

    fn add_start_repo(&mut self) -> PathBuf {
        sh(
            &self.root,
            "git clone -q -b main origin.git api && cd api
             git config user.email t@example.test && git config user.name T && git config commit.gpgsign false
             git switch -qc release && git commit --allow-empty -qm 'release only' && git switch -q main",
        );
        let path = self.root.join("api");
        self.config.repos.push(Repo { id: "api".into(), path: path.clone(), base: Some("release".into()), ..self.config.repos[0].clone() });
        self.config.desks[0].repos.push("api".into());
        path
    }

    /// Picks a menu item the way a click would: it must be offered and enabled.
    fn pick(&self, target: &Target, id: &str, answers: &[(&str, &str)]) -> Report {
        let repos = self.repos();
        let env = Env {
            config: &self.config,
            repos: &repos,
            terminals: &self.terminals,
            herdr_spaces: &[],
            items: &self.items,
            statuses: &self.statuses,
            use_wt: false,
        };
        let items = menu(target, &env);
        let item = items
            .iter()
            .find(|item| item.id == id)
            .unwrap_or_else(|| panic!("{id} is not offered; menu has {:?}", items.iter().map(|i| &i.id).collect::<Vec<_>>()));
        assert_eq!(item.disabled, None, "{id} is disabled");
        let mut filled: Answers = item.form.iter().map(|field| (field.key.to_owned(), field.initial.clone())).collect();
        for (key, value) in answers {
            assert!(filled.contains_key(*key), "{id} has no field {key}");
            filled.insert((*key).into(), (*value).into());
        }
        // A form the plan refuses fails the same way a failed step does.
        let steps = match plan(id, target, &filled, &env) {
            Ok(steps) => steps,
            Err(err) => {
                return Report { failed: Some((id.to_owned(), err.to_string())), ..Report::default() };
            }
        };
        let mut tickets = Trackers::default();
        tickets.connect("acme", ["ABC", "PAY"], Ok(self.tickets.clone() as Arc<dyn TicketProvider>));
        exec::run(&steps, &Services { runner: &self.runner, tickets: &tickets, forges: &self.forges })
    }

    fn ok(&self, target: &Target, id: &str, answers: &[(&str, &str)]) -> Report {
        let report = self.pick(target, id, answers);
        assert_eq!(report.failed, None, "{id}");
        report
    }

    fn disabled(&self, target: &Target, id: &str) -> Option<String> {
        let repos = self.repos();
        let env = Env {
            config: &self.config,
            repos: &repos,
            terminals: &self.terminals,
            herdr_spaces: &[],
            items: &self.items,
            statuses: &self.statuses,
            use_wt: false,
        };
        menu(target, &env).into_iter().find(|item| item.id == id).and_then(|item| item.disabled)
    }

    fn git(&self, script: &str) -> String {
        sh(&self.repo, script)
    }

    fn branch(&self, name: &str) -> Target {
        let all = git::branches(&System, &self.repo).unwrap();
        let b = all.iter().find(|b| b.name == name).unwrap_or_else(|| panic!("no branch {name}"));
        Target::Branch { repo: "app".into(), name: b.name.clone(), kind: b.kind.clone(), upstream: b.upstream.clone(), sha: b.sha.clone() }
    }

    fn commit(&self, rev: &str) -> Target {
        let sha = self.git(&format!("git rev-parse {rev}"));
        let is_head = sha == self.git("git rev-parse HEAD");
        Target::Commit { repo: "app".into(), sha, subject: "s".into(), is_head }
    }

    fn drop_on(&self, dragged: RefTarget, onto: RefTarget) -> Target {
        Target::Drop { repo: "app".into(), dragged, onto }
    }

    fn status_of(&self, key: &str) -> String {
        self.tickets.ticket(&TicketKey::parse(key).unwrap()).unwrap().status.name
    }
}

impl Drop for TestDesk {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn local(name: &str) -> RefTarget {
    RefTarget::Branch { name: name.into(), kind: RefKind::Local }
}

fn remote(name: &str) -> RefTarget {
    RefTarget::Branch { name: name.into(), kind: RefKind::Remote { remote: "origin".into() } }
}

#[test]
fn observed_steps_start_in_order_and_stop_at_the_first_failure() {
    let runner = Recording::default();
    let services = Services { runner: &runner, tickets: &Trackers::default(), forges: &BTreeMap::new() };
    let copy = Step::Run(Cmd::new("pbcopy").stdin("data"));
    let fail = Step::Run(Cmd::new("hj-team").arg("launch")); // no fixture response
    for (second, expected) in [(copy.clone(), &[0, 1, 2][..]), (fail, &[0, 1][..])] {
        runner.seen.lock().unwrap().clear();
        let seen = std::cell::RefCell::new(Vec::new());
        let steps = [copy.clone(), second, copy.clone()];
        let report = exec::run_observed(&steps, &services, &|index| {
            assert_eq!(runner.seen.lock().unwrap().len(), index, "the next command has not run yet");
            seen.borrow_mut().push(index);
        });
        assert_eq!(seen.into_inner(), expected);
        assert_eq!(runner.seen.lock().unwrap().len(), expected.len());
        assert_eq!(report, exec::run(&steps, &services));
    }
}

#[test]
fn cancellation_during_or_between_steps_prevents_the_next_step() {
    use hj_desk_core::run::CancelToken;

    struct StopAfterCommand(CancelToken, bool);
    impl Runner for StopAfterCommand {
        fn cancellation(&self) -> Option<&CancelToken> {
            Some(&self.0)
        }

        fn run(&self, _: &Cmd) -> anyhow::Result<Output> {
            self.0.cancel();
            if self.1 {
                self.0.check()?;
            }
            Ok(Output { code: 0, stdout: String::new(), stderr: String::new() })
        }
    }

    for interrupted in [true, false] {
        let runner = StopAfterCommand(CancelToken::default(), interrupted);
        let services = Services { runner: &runner, tickets: &Trackers::default(), forges: &BTreeMap::new() };
        let steps = [Step::Run(Cmd::new("git").arg("commit")), Step::View(ViewOp::Reveal("main".into()))];
        let report = exec::run_observed(&steps, &services, &|index| assert_eq!(index, 0));
        assert!(report.cancelled && !report.ok() && report.failed.is_none());
        assert!(report.views.is_empty());
        assert_eq!(report.done.len(), usize::from(!interrupted));
    }
}

#[test]
fn action_phases_name_the_work_without_echoing_inputs() {
    use hj_desk_core::{action::ForgeOp, git::operation::IndexEdit};
    let private = "SENTINEL";
    let git = git::git(Path::new(private));
    for (step, label) in [
        (Step::Run(git.clone().args(["commit", "-m", private])), "Committing"),
        (Step::Run(git.args(["push", "origin", private])), "Pushing"),
        (Step::Run(Cmd::new("wt").args(["-C", private, "switch", private])), "Creating Worktree"),
        (Step::Run(Cmd::new(private).args(["commit", private])), "Running command"),
        (Step::GenerateMessage { cmd: Cmd::new(private), key_prefix: private.into() }, "Generating commit message"),
        (Step::Index { dir: private.into(), edit: IndexEdit::Stage(Some(private.into())) }, "Staging changes"),
        (Step::Forge { repo: private.into(), op: ForgeOp::Comment { id: 1, body: private.into() } }, "Commenting on pull request"),
        (Step::View(ViewOp::Hide(private.into())), "Updating view"),
    ] {
        assert_eq!(exec::phase(&step), label);
    }
}

#[test]
fn ticked_tickets_become_one_branch_with_worktree_server_and_agent() {
    let desk = TestDesk::new();
    let tickets: Vec<_> = ["ABC-134", "ABC-135", "ABC-136"].iter().map(|k| desk.tickets.ticket(&TicketKey::parse(k).unwrap()).unwrap()).collect();
    let target = Target::Tickets { tickets };
    let task = format!("{}\n마지막 제약: SENTINEL", "조건".repeat(200));
    let report = desk.ok(&target, "work.start:app", &[("agent", "claude"), ("task", &task)]);

    let branch = "feature/ABC-134,ABC-135,ABC-136-fix-login-redirect-loop";
    let trees = git::worktrees(&System, &desk.repo).unwrap();
    let tree = trees.iter().find(|t| t.branch.as_deref() == Some(branch)).expect("the branch has its own worktree");
    assert!(tree.path.join("a.txt").exists());
    assert_eq!(desk.git(&format!("git rev-parse '{branch}'")), desk.git("git rev-parse dev"), "it starts from the base branch");
    assert_eq!(desk.git("git branch --show-current"), "main", "the main checkout did not move");
    for key in ["ABC-134", "ABC-135"] {
        assert_eq!(desk.status_of(key), "진행 중");
    }

    let dir = tree.path.to_string_lossy().into_owned();
    let lines = desk.runner.lines();
    let server = lines.iter().find(|l| l.contains("hj.url=")).expect("a server was started");
    assert!(
        server.contains(&format!("--cwd {dir}")) && server.contains("hj.url=https://app-local.test:3394/") && server.ends_with("pnpm dev --port 3394"),
        "{server}"
    );
    let agent = lines.iter().find(|l| l.contains("hj-desk.tickets=")).expect("an agent was started");
    assert!(
        agent.contains(&format!("--cwd {dir}")) && agent.contains("hj-desk.tickets=ABC-134,ABC-135,ABC-136") && agent.contains("ABC-135: Signup form"),
        "{agent}"
    );
    let sent = desk.runner.seen.lock().unwrap();
    let agent = sent.iter().find(|cmd| cmd.args.iter().any(|arg| arg.starts_with("hj-desk.tickets="))).unwrap();
    assert_eq!(agent.args.last().unwrap().split_once("\nRequested task:\n").unwrap().1, task);
    assert!(report.done.len() >= 6);
}

fn herdr_sibling_worktrees(panes: usize) -> (TestDesk, WorkItem) {
    let mut desk = TestDesk::new();
    desk.git("git worktree add -qb side ../side && mkdir ../side/src && git worktree add -q ../checkout dev");
    let side = desk.root.join("side/src");
    let addresses: Vec<_> = (0..panes).map(|i| format!("t-side-{i}")).collect();
    let mut terminals = vec![serde_json::json!({ "address": "t-other", "state": "live", "cwd": desk.root.join("unrelated") })];
    terminals.extend(addresses.iter().map(|address| serde_json::json!({ "address": address, "state": "live", "cwd": side })));
    let tab = addresses.iter().map(|address| serde_json::json!({ "terminal": address })).collect::<Vec<_>>();
    desk.runner.herdr_window = Some((
        serde_json::json!({ "spaces": [
            { "id": "stale-folder", "folder": desk.repo, "tabs": [{ "id": "stale-tab", "terminals": [{ "terminal": "t-other" }] }] },
            { "id": "sibling-worktree", "folder": desk.repo, "name": "app", "tabs": [{ "id": "side-tab", "terminals": tab }] },
        ] }),
        serde_json::json!({ "terminals": terminals }),
    ));
    let checkout = git::worktrees(&System, &desk.repo).unwrap().into_iter().find(|tree| tree.branch.as_deref() == Some("dev")).unwrap();
    let item = WorkItem {
        repo: "app".into(),
        branch: "dev".into(),
        tickets: vec![TicketKey::parse("ABC-136").unwrap()],
        local: None,
        remote: None,
        worktree: Some(checkout),
        prs: vec![],
        agents: vec![],
        servers: vec![],
    };
    (desk, item)
}

fn assert_reuses_sibling_space(desk: &TestDesk, cwd: &Path) {
    let seen = desk.runner.seen.lock().unwrap();
    let tab = seen.iter().find(|cmd| cmd.argv().starts_with(&["herdr-app", "do", "tab.new"])).unwrap();
    let payload: serde_json::Value = serde_json::from_str(&tab.args[2]).unwrap();
    assert_eq!(payload["space"], "sibling-worktree");
    assert_eq!(payload["folder"], cwd.to_str().unwrap());
    assert!(!seen.iter().any(|cmd| cmd.argv().starts_with(&["herdr-app", "do", "space.new"])));
}

#[test]
fn git_agent_reuses_the_repository_space_and_packs_the_live_graph() {
    let (desk, _) = herdr_sibling_worktrees(1);
    desk.git("git -C ../side commit -q --allow-empty -m 'Side work' && echo m > m.txt");
    desk.ok(&desk.branch("side"), "git.agent:claude", &[("request", "Rebase side onto main")]);
    let side = desk.root.join("side");
    assert_reuses_sibling_space(&desk, &side);
    let seen = desk.runner.seen.lock().unwrap();
    let tab = seen.iter().find(|cmd| cmd.argv().starts_with(&["herdr-app", "do", "tab.new"])).unwrap();
    let task = serde_json::from_str::<serde_json::Value>(&tab.args[2]).unwrap()["task"].as_str().unwrap().to_owned();
    for text in [
        format!("Run git in {}.", side.display()),
        "Target: side (local branch)".into(),
        "Checkout: side is checked out here".into(),
        "(side) Side work".into(),
        "## side".into(),
        "## Task\nRebase side onto main\n".into(),
    ] {
        assert!(task.contains(&text), "missing {text:?}:\n{task}");
    }
    assert!(!task.contains("m.txt"), "the main checkout's changes are not the side worktree's:\n{task}");
}

#[test]
fn comment_herdr_dispatch_reuses_the_repository_space_from_a_sibling_worktree() {
    let (desk, item) = herdr_sibling_worktrees(1);
    let key = &item.tickets[0];
    let ticket = desk.tickets.ticket(key).unwrap();
    let comments = desk.tickets.comments(key).unwrap();
    let context = herdr::ticket_comment_context(&ticket, &comments, 0, "Explain the selected comment");
    let agent = StartAgent::Single(desk.config.agents[0].clone());
    dispatch_comment_herdr(&desk.runner, CommentHerdrDestination::New { agent: &agent, repository: &desk.repo, item: Some(&item) }, &context).unwrap();
    assert_reuses_sibling_space(&desk, item.worktree_path().unwrap());
}

#[test]
fn review_launch_reuses_the_repository_space_from_a_sibling_worktree() {
    use hj_desk_core::{
        diff::Scope,
        packet::RepoContext,
        review::{Review, Revision, ScopeKey, Subject},
    };
    let (desk, item) = herdr_sibling_worktrees(1);
    let folder = item.worktree_path().unwrap();
    std::fs::write(folder.join("a.txt"), "draft change\n").unwrap();
    let mut review = Review::queued(
        "linked-review".into(),
        Subject { repo: item.repo.clone(), scope: ScopeKey::Draft(folder.clone()) },
        Revision { base_sha: None, head_sha: None, draft_digest: None },
        "Review draft".into(),
        "claude".into(),
        0,
    );
    exec::launch_review(
        &desk.runner,
        &mut review,
        exec::ReviewLaunch {
            root: &desk.repo,
            state_dir: &desk.root.join("state"),
            scope: &Scope::Draft { dir: folder.clone() },
            fetch: None,
            agent: &desk.config.agents[0],
            item: Some(&item),
            tickets: &[],
            context: &RepoContext { forge: None, trackers: vec![] },
            commit_after_review: false,
        },
    )
    .unwrap();
    assert_reuses_sibling_space(&desk, folder);
}

#[test]
fn parallel_start_in_herdr_probes_each_existing_pane_once_per_batch() {
    let (desk, _) = herdr_sibling_worktrees(100);
    let repos = desk.repos();
    let env = Env { config: &desk.config, repos: &repos, terminals: &[], herdr_spaces: &[], items: &[], statuses: &desk.statuses, use_wt: false };
    let tickets: Vec<_> = ["ABC-134", "ABC-135", "ABC-136"].iter().map(|key| desk.tickets.ticket(&TicketKey::parse(key).unwrap()).unwrap()).collect();
    let work = plan_auto_work(
        &env,
        &tickets,
        &AutoWorkInput {
            desk: desk.config.desks[0].name.clone(),
            repo: "app".into(),
            mode: WorkMode::Parallel,
            create_worktree: true,
            start_server: false,
            base: "main".into(),
            head: None,
            available_presets: vec![],
            manual: Some(ExecutionChoice::SingleAgent("claude".into())),
            edited_prompts: vec![],
            branch: None,
            summaries: Default::default(),
        },
    )
    .unwrap();
    let step = Step::StartAuto(Box::new(work));
    assert_eq!(exec::phase(&step), "Starting work");
    let report = exec::run(&[step], &Services { runner: &desk.runner, tickets: &Trackers::default(), forges: &desk.forges });
    assert_eq!(report.failed, None);
    assert!(report.warnings.is_empty(), "{:?}", report.warnings);
    let seen = desk.runner.seen.lock().unwrap();
    let probes = seen
        .iter()
        .filter_map(|cmd| match cmd.argv().as_slice() {
            ["hc", "get", "--json", "--", _] => cmd.args.last().map(String::as_str),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(probes.len(), 101, "100 sibling panes and one stale-folder pane, regardless of launch count");
    let unique: std::collections::BTreeSet<_> = probes.into_iter().collect();
    assert_eq!(unique.len(), 101);
    for list in [herdr::list_spaces_cmd(), herdr::list_terminals_cmd()] {
        assert_eq!(seen.iter().filter(|cmd| **cmd == list).count(), 1);
    }
    assert!(!seen.iter().any(|cmd| cmd.argv().starts_with(&["herdr-app", "do", "space.new"])));
    let tabs = seen.iter().filter(|cmd| cmd.argv().starts_with(&["herdr-app", "do", "tab.new"])).collect::<Vec<_>>();
    assert_eq!(tabs.len(), 3);
    for tab in tabs {
        let payload: serde_json::Value = serde_json::from_str(&tab.args[2]).unwrap();
        assert_eq!(payload["space"], "sibling-worktree");
    }
}

#[test]
fn start_work_rejects_an_oversized_multibyte_task_before_side_effects() {
    let desk = TestDesk::new();
    let ticket = desk.tickets.ticket(&TicketKey::parse("ABC-134").unwrap()).unwrap();
    let original_status = ticket.status.name.clone();
    let target = Target::Ticket { ticket, transitions: Vec::new() };
    let branch = "feature/ABC-134-oversized-task";
    let task = format!("{}\n마지막 제약: SENTINEL", "조건".repeat(700));
    let report = desk.pick(&target, "work.start:app", &[("agent", "claude"), ("task", &task), ("worktree", "true"), ("branch", branch)]);
    let (failed_at, error) = report.failed.unwrap();
    assert_eq!(failed_at, "work.start:app", "the plan itself must reject the task");
    assert!(error.contains("shorten it to at most"), "{error}");
    assert!(report.done.is_empty());
    assert!(desk.runner.lines().is_empty(), "no Herdr or server command ran");
    assert_eq!(desk.git(&format!("git branch --list '{branch}'")), "");
    assert_eq!(git::worktrees(&System, &desk.repo).unwrap().len(), 1);
    assert_eq!(desk.status_of("ABC-134"), original_status);
}

#[test]
fn tickets_of_two_projects_on_one_branch_each_move_to_their_own_status() {
    let mut desk = TestDesk::new();
    desk.config.desks[0].projects.push(Project { key: "PAY".into(), on_start: Some("QA".into()), ..Default::default() });
    let tickets: Vec<_> = ["ABC-134", "PAY-21"].iter().map(|k| desk.tickets.ticket(&TicketKey::parse(k).unwrap()).unwrap()).collect();
    let target = Target::Tickets { tickets };
    let repos = desk.repos();
    let env =
        Env { config: &desk.config, repos: &repos, terminals: &desk.terminals, herdr_spaces: &[], items: &desk.items, statuses: &desk.statuses, use_wt: false };
    let items = menu(&target, &env);
    let form = &items.iter().find(|item| item.id == "work.start:app").unwrap().form;
    assert_eq!(form.iter().find(|field| field.key == "status").unwrap().label, "Move the tickets: ABC to 진행 중, PAY to QA");
    let mut answers: Answers = form.iter().map(|field| (field.key.to_owned(), field.initial.clone())).collect();
    answers.insert("agent".into(), "claude".into());
    let steps = plan("work.start:app", &target, &answers, &env).unwrap();
    assert_eq!(
        steps.iter().map(exec::phase).collect::<Vec<_>>(),
        ["Fetching", "Creating Worktree", "Moving ABC-134 to 진행 중", "Moving PAY-21 to QA", "Starting Server", "Starting Agent"]
    );
    let all = items.iter().find(|item| item.id == "tickets.status").unwrap();
    assert_eq!(all.disabled.as_deref(), Some("tick tickets of one project"), "one status name cannot fit two workflows");

    desk.ok(&target, "work.start:app", &[("worktree", "false"), ("server", "false")]);
    assert_eq!((desk.status_of("ABC-134"), desk.status_of("PAY-21")), ("진행 중".to_owned(), "QA".to_owned()));
    assert!(!desk.tickets.transition_to(&TicketKey::parse("PAY-21").unwrap(), "dev 반영").unwrap(), "PAY has no such status");
}

#[test]
fn bulk_ticket_copy_preserves_target_order_and_skips_missing_links() {
    let desk = TestDesk::new();
    let repos = desk.repos();
    let env =
        Env { config: &desk.config, repos: &repos, terminals: &desk.terminals, herdr_spaces: &[], items: &desk.items, statuses: &desk.statuses, use_wt: false };
    let first = fixture::ticket("KEY-2", "First visible", "할 일", None);
    let mut missing = fixture::ticket("KEY-3", "No link", "할 일", None);
    missing.url.clear();
    let second = fixture::ticket("KEY-1", "Next visible", "할 일", None);
    let target = Target::Tickets { tickets: vec![first, missing.clone(), second] };
    let menu_items = menu(&target, &env);
    for (id, label, copied) in [
        ("tickets.copy-keys", "Copy keys", "KEY-2, KEY-3, KEY-1"),
        ("tickets.copy-links", "Copy links", "https://example.atlassian.net/browse/KEY-2, https://example.atlassian.net/browse/KEY-1"),
    ] {
        assert!(menu_items.iter().any(|item| item.id == id && item.label == label && item.disabled.is_none()), "{label} must be available");
        let steps = plan(id, &target, &Answers::new(), &env).unwrap();
        assert_eq!(success_class(id, &steps), Some(SuccessClass::ReadOrOpen));
        desk.ok(&target, id, &[]);
        assert_eq!(desk.runner.seen.lock().unwrap().last(), Some(&Cmd::new("pbcopy").stdin(copied)));
    }

    let mut blank = fixture::ticket("KEY-4", "Blank link", "할 일", None);
    blank.url = "  ".into();
    let unavailable = Target::Tickets { tickets: vec![missing, blank] };
    let links = menu(&unavailable, &env).into_iter().find(|item| item.id == "tickets.copy-links").unwrap();
    assert!(links.disabled.is_some());
    assert!(plan("tickets.copy-links", &unavailable, &Answers::new(), &env).is_err());
}

#[test]
fn moving_ticked_tickets_offers_the_statuses_of_their_project() {
    let mut desk = TestDesk::new();
    let tickets: Vec<_> = ["ABC-134", "ABC-135"].iter().map(|k| desk.tickets.ticket(&TicketKey::parse(k).unwrap()).unwrap()).collect();
    let target = Target::Tickets { tickets };
    let field = |desk: &TestDesk| {
        let repos = desk.repos();
        let env = Env {
            config: &desk.config,
            repos: &repos,
            terminals: &desk.terminals,
            herdr_spaces: &[],
            items: &desk.items,
            statuses: &desk.statuses,
            use_wt: false,
        };
        menu(&target, &env).into_iter().find(|item| item.id == "tickets.status").unwrap().form.remove(0)
    };

    let typed = field(&desk);
    assert_eq!(
        (typed.kind.clone(), typed.label.as_str(), typed.initial.as_str()),
        (FieldKind::Text, "ABC status name", "진행 중"),
        "the tracker has not answered yet"
    );

    // The tracker lists a workflow in its own order; the menu reads from to-do to done.
    let status = |name: &str, category| Status { name: name.into(), category };
    desk.statuses.insert(
        "ABC".into(),
        vec![
            status("완료", StatusCategory::Done),
            status("진행 중", StatusCategory::InProgress),
            status("할 일", StatusCategory::Todo),
            status("리뷰 중", StatusCategory::InProgress),
        ],
    );
    let picked = field(&desk);
    let names = ["할 일", "진행 중", "리뷰 중", "완료"].map(str::to_owned).to_vec();
    assert_eq!((picked.kind.clone(), picked.label.as_str(), picked.initial.as_str()), (FieldKind::Choice(names), "ABC status", "진행 중"));

    desk.config.desks[0].projects[0].on_start = Some("Doing".into());
    assert_eq!(field(&desk).initial, "할 일", "a start status the workflow lacks is not offered");

    desk.ok(&target, "tickets.status", &[("status", "리뷰 중")]);
    assert_eq!((desk.status_of("ABC-134"), desk.status_of("ABC-135")), ("리뷰 중".to_owned(), "리뷰 중".to_owned()));
}

#[test]
fn start_work_without_a_worktree_checks_out_in_place_and_respects_unticked_boxes() {
    let desk = TestDesk::new();
    let ticket = desk.tickets.ticket(&TicketKey::parse("ABC-140").unwrap()).unwrap();
    let target = Target::Ticket { ticket, transitions: Vec::new() };
    desk.ok(
        &target,
        "work.start:app",
        &[("worktree", "false"), ("server", "false"), ("status", "false"), ("agent", "none"), ("branch", "feature/ABC-140_custom")],
    );
    assert_eq!(desk.git("git branch --show-current"), "feature/ABC-140_custom");
    assert_eq!(desk.status_of("ABC-140"), "리뷰 중", "status box was unticked");
    assert!(desk.runner.lines().is_empty(), "no server and no agent");

    let bad = desk.pick(
        &Target::Ticket { ticket: desk.tickets.ticket(&TicketKey::parse("ABC-141").unwrap()).unwrap(), transitions: Vec::new() },
        "work.start:app",
        &[("branch", "feature/ABC-140_custom")],
    );
    assert!(bad.failed.is_some(), "an existing branch name fails instead of being reused");
}

#[test]
fn a_preset_with_partial_role_delivery_is_not_a_successful_start() {
    let mut desk = TestDesk::new();
    desk.runner.preset_launch = Some(Output {
        code: 0,
        stdout: serde_json::json!({
            "runId": "run-fixture",
            "roles": [
                { "id": "dev", "address": "t10", "sent": true, "started": true },
                { "id": "qa", "address": "t11", "sent": true, "started": false, "reason": "submitted; did not enter working state" },
                { "id": "reviewer", "address": null, "sent": false, "reason": "could not start terminal" }
            ]
        })
        .to_string(),
        stderr: String::new(),
    });
    let ticket = desk.tickets.ticket(&TicketKey::parse("ABC-140").unwrap()).unwrap();
    let target = Target::Ticket { ticket, transitions: Vec::new() };
    let branch = "feature/ABC-140-preset";
    let report = desk.pick(
        &target,
        "work.start:app",
        &[("worktree", "false"), ("server", "false"), ("status", "false"), ("agent", "preset:feature-team"), ("branch", branch)],
    );
    let (step, detail) = report.failed.expect("partial role delivery must not report success");
    assert!(step.contains("feature-team"));
    for expected in ["run-fixture", "1/3 roles", "qa: submitted; did not enter working state", "reviewer: could not start terminal"] {
        assert!(detail.contains(expected), "missing {expected} in {detail}");
    }
    let calls = desk.runner.seen.lock().unwrap();
    let labels: Vec<_> = calls.iter().filter(|cmd| cmd.program == "hc").map(Cmd::argv).collect();
    let branch_label = format!("hj-desk.branch={branch}");
    assert_eq!(
        labels,
        [
            vec!["hc", "label", "--", "t10", branch_label.as_str(), "hj-desk.tickets=ABC-140"],
            vec!["hc", "label", "--", "t11", branch_label.as_str(), "hj-desk.tickets=ABC-140"],
        ],
        "ownership follows the terminals that exist, even if task delivery failed"
    );
    assert_eq!(desk.git("git branch --show-current"), branch, "the work already created remains available");
}

#[test]
fn a_preset_role_label_error_is_reported_without_failing_or_skipping_other_roles() {
    let mut desk = TestDesk::new();
    desk.runner.preset_label_failure = Some("t10".into());
    desk.runner.preset_launch = Some(Output {
        code: 0,
        stdout: serde_json::json!({
            "runId": "run-fixture",
            "roles": [
                { "id": "dev", "address": "t10", "sent": true, "started": true },
                { "id": "reviewer", "address": "t11", "sent": true }
            ]
        })
        .to_string(),
        stderr: String::new(),
    });
    let ticket = desk.tickets.ticket(&TicketKey::parse("ABC-140").unwrap()).unwrap();
    let target = Target::Ticket { ticket, transitions: Vec::new() };
    let report = desk.ok(&target, "work.start:app", &[("server", "false"), ("status", "false"), ("agent", "preset:feature-team")]);
    assert_eq!(report.warnings, ["Could not label hj-team role dev (t10): terminal no longer exists (exit 3)"]);
    assert!(desk.runner.lines().iter().any(|line| line.starts_with("hc label -- t11 ")));
}

#[test]
fn one_start_prepares_both_repositories_before_moving_any_ticket_or_starting_agents() {
    let mut desk = TestDesk::new();
    let api = desk.add_start_repo();
    let tickets = ["ABC-134", "ABC-135"].map(|key| desk.tickets.ticket(&TicketKey::parse(key).unwrap()).unwrap());
    let target = Target::Tickets { tickets: tickets.to_vec() };
    let branch = "feature/ABC-134,ABC-135-across-repos";
    let report = desk.ok(&target, "work.start", &[("branch", branch), ("base:app", "dev"), ("base:api", "release"), ("agent", "claude")]);
    let tree = |repo: &Path| git::worktrees(&System, repo).unwrap().into_iter().find(|tree| tree.branch.as_deref() == Some(branch)).unwrap();
    let app_tree = tree(&desk.repo);
    let api_tree = tree(&api);
    assert_eq!(app_tree.sha, desk.git("git rev-parse dev"));
    assert_eq!(api_tree.sha, sh(&api, "git rev-parse release"));
    assert_ne!(app_tree.sha, api_tree.sha, "each Repository needs a distinct fixture base");
    assert_eq!(report.done.len(), 10);
    assert!(report.done[..4].iter().all(|step| step.ends_with("fetch --quiet origin") || step.contains("worktree add -b")));
    assert!(report.done[4].starts_with("move ABC-134 "));
    assert!(report.done[5].starts_with("move ABC-135 "));
    assert!(report.done[6..8].iter().all(|step| step.contains("hj.url=")));
    assert!(report.done[8..].iter().all(|step| step.starts_with("start claude in Herdr")));
    assert_eq!(*desk.runner.worktree_reads.lock().unwrap(), BTreeMap::from([(desk.repo.clone(), 1), (api.clone(), 1)]));
    let seen = desk.runner.seen.lock().unwrap();
    let agents: Vec<_> = seen.iter().filter(|cmd| cmd.args.iter().any(|arg| arg == "claude")).collect();
    assert_eq!(agents.len(), 2);
    for (agent, own, sibling, sibling_repo) in [(agents[0], app_tree.clone(), &api_tree, "api"), (agents[1], api_tree.clone(), &app_tree, "app")] {
        assert!(agent.args.iter().any(|arg| arg == &own.path.to_string_lossy()));
        let packet = agent.args.last().unwrap();
        assert!(packet.contains(&format!("Also in: {sibling_repo} — branch {branch}, Worktree {}", sibling.path.display())));
        assert!(packet.contains("Change files only in your own Worktree."));
        assert!(packet.len() <= 4095);
    }
}

#[test]
fn an_overfull_multi_repository_packet_fails_without_launching_an_agent() {
    let mut desk = TestDesk::new();
    desk.add_start_repo();
    let ticket = desk.tickets.ticket(&TicketKey::parse("ABC-134").unwrap()).unwrap();
    let target = Target::Ticket { ticket, transitions: vec![] };
    let branch = format!("feature/ABC-134-{}", "x".repeat(200));
    let task = "x".repeat(3800);
    let report = desk.pick(
        &target,
        "work.start",
        &[
            ("branch", &branch),
            ("task", &task),
            ("agent", "claude"),
            ("status", "false"),
            ("worktree:app", "false"),
            ("worktree:api", "false"),
            ("server:app", "false"),
            ("server:api", "false"),
        ],
    );
    assert!(report.failed.is_some_and(|(_, why)| why.contains("Worktree identifiers and Task") && why.contains("4095")));
    assert!(desk.runner.lines().is_empty(), "must fail before calling Herdr");
}

#[test]
fn a_taken_branch_in_the_second_repository_stops_before_status_servers_or_agents() {
    let mut desk = TestDesk::new();
    let api = desk.add_start_repo();
    let branch = "feature/ABC-134-already-taken";
    sh(&api, &format!("git branch {branch}"));
    let ticket = desk.tickets.ticket(&TicketKey::parse("ABC-134").unwrap()).unwrap();
    let before = ticket.status.clone();
    let target = Target::Ticket { ticket, transitions: vec![] };
    let report = desk.pick(&target, "work.start", &[("branch", branch), ("agent", "claude")]);
    let failed = report.failed.unwrap();
    assert!(failed.0.contains(&*api.to_string_lossy()) && failed.0.contains(branch));
    assert_eq!(desk.status_of("ABC-134"), before.name);
    assert!(desk.runner.lines().is_empty(), "no server or agent was started");
    assert!(git::worktrees(&System, &desk.repo).unwrap().iter().any(|tree| tree.branch.as_deref() == Some(branch)));

    // Refresh the Work Items and clear the obstacle in the test Repository.
    sh(&api, &format!("git branch -D {branch}"));
    let repos = desk.repos();
    desk.items = workitem::build("app", &git::branches(&System, &desk.repo).unwrap(), &repos[0].worktrees, &[], &[]);
    let env = Env { config: &desk.config, repos: &repos, terminals: &[], herdr_spaces: &[], items: &desk.items, statuses: &desk.statuses, use_wt: false };
    let start = menu(&target, &env).into_iter().find(|item| item.id == "work.start").unwrap();
    let app = start.form.iter().find(|field| field.key == "repo:app").unwrap();
    assert_eq!(app.kind, FieldKind::ReadOnlyCheck);
    assert_eq!(app.initial, "false");
    let forced = desk.pick(&target, "work.start", &[("branch", branch), ("repo:app", "true")]);
    assert!(forced.failed.unwrap().1.contains("already holds a Work Item"));
    let retry = desk.ok(&target, "work.start", &[("branch", branch), ("agent", "none"), ("server:api", "false")]);
    assert_eq!(retry.done.len(), 3, "only API fetch/create and the Ticket move");
    assert!(git::worktrees(&System, &api).unwrap().iter().any(|tree| tree.branch.as_deref() == Some(branch)));
}

#[test]
fn a_start_preset_is_refused_in_two_repositories_before_creating_any_branch() {
    let mut desk = TestDesk::new();
    desk.add_start_repo();
    let ticket = desk.tickets.ticket(&TicketKey::parse("ABC-134").unwrap()).unwrap();
    let target = Target::Ticket { ticket, transitions: vec![] };
    let report = desk.pick(&target, "work.start", &[("agent", "preset:feature-team")]);
    let (step, error) = report.failed.unwrap();
    assert_eq!(step, "work.start");
    assert!(error.contains("exactly one Repository"));
    assert_eq!(git::worktrees(&System, &desk.repo).unwrap().len(), 1);
    assert!(desk.runner.lines().is_empty());
}

#[test]
fn a_second_server_takes_the_next_port() {
    let mut desk = TestDesk::new();
    desk.git("git worktree add -q -b feature/ABC-1-a ../wt-a dev");
    let mut running = Terminal {
        address: "t9".into(),
        parent: None,
        agent: None,
        cwd: Some(desk.root.join("elsewhere")),
        state: "live".into(),
        status: None,
        turn: None,
        place: None,
        name: None,
        labels: Default::default(),
    };
    running.labels.insert("hj.url".into(), "https://app-local.test:3394/".into());
    desk.terminals.push(running);
    desk.ok(&desk.branch("feature/ABC-1-a"), "server.start", &[]);
    assert!(desk.runner.lines()[0].contains("hj.url=https://app-local.test:3395/"), "{:?}", desk.runner.lines());
}

#[test]
fn nested_worktree_server_actions_only_belong_to_the_deepest_worktree() {
    let mut desk = TestDesk::new();
    desk.git("git worktree add -q -b parent ../parent dev && git worktree add -q -b child ../parent/nested/child dev");
    let parent = desk.root.join("parent");
    let child = parent.join("nested/child");
    let url = "https://child-local.test:3394/";
    desk.terminals.push(Terminal {
        address: "child-server".into(),
        parent: None,
        cwd: Some(child.join("src")),
        state: "live".into(),
        labels: [("hj-desk.server".into(), "child".into()), ("hj.url".into(), url.into())].into(),
        agent: None,
        status: None,
        turn: None,
        place: None,
        name: None,
    });
    let mut repos = desk.repos();
    let items = workitem::build("app", &git::branches(&System, &desk.repo).unwrap(), &repos[0].worktrees, &[], &desk.terminals);
    let worktree_target = |path: &Path| {
        let tree = repos[0].worktrees.iter().find(|tree| tree.path == path).unwrap().clone();
        Target::Worktree { repo: "app".into(), tree }
    };
    let parents = [desk.branch("parent"), worktree_target(&parent)];
    let children = [desk.branch("child"), worktree_target(&child)];
    let answers = Answers::new();
    let open = format!("open.url:{url}");
    let kill = Cmd::new("hc").args(["kill", "child-server"]);

    // Stopping a running server stays possible even after its command is removed from settings.
    for configured in [true, false] {
        repos[0].server = desk.config.repos[0].server.clone().filter(|_| configured);
        let env =
            Env { config: &desk.config, repos: &repos, terminals: &desk.terminals, herdr_spaces: &[], items: &items, statuses: &desk.statuses, use_wt: false };
        for target in &parents {
            let items = menu(target, &env);
            assert!(!items.iter().any(|item| item.id == open || item.id == "server.stop-here"), "{target:?} offers the child server");
            assert_eq!(items.iter().find(|item| item.id == "server.start").unwrap().disabled.is_none(), configured);
            assert!(plan("server.stop-here", target, &answers, &env).unwrap().is_empty());
            assert!(matches!(plan("worktree.remove", target, &answers, &env).unwrap().as_slice(), [Step::Run(cmd)] if cmd.program == "git"));
        }
        for target in &children {
            let items = menu(target, &env);
            assert!(items.iter().any(|item| item.id == open && item.disabled.is_none()));
            assert!(items.iter().any(|item| item.id == "server.stop-here" && item.disabled.is_none()));
            assert_eq!(plan("server.stop-here", target, &answers, &env).unwrap(), [Step::Run(kill.clone())]);
            assert!(
                matches!(plan("worktree.remove", target, &answers, &env).unwrap().as_slice(), [Step::Run(stop), Step::Run(remove)] if stop == &kill && remove.program == "git")
            );
        }
    }
}

#[test]
fn dragging_a_branch_merges_rebases_and_fast_forwards() {
    let desk = TestDesk::new();
    desk.git("git checkout -q -b feature/ABC-1-a && echo two > b.txt && git add . && git commit -qm 'feature work' && git checkout -q main");

    // Onto a branch nobody has checked out: the ref moves, no folder changes.
    desk.ok(&desk.drop_on(local("feature/ABC-1-a"), local("dev")), "drop.ff", &[]);
    assert_eq!(desk.git("git rev-parse dev"), desk.git("git rev-parse feature/ABC-1-a"));
    assert_eq!(desk.git("git branch --show-current"), "main");

    // Onto the checked-out branch: a merge in place.
    desk.git("echo three > c.txt && git add . && git commit -qm 'main work'");
    desk.ok(&desk.drop_on(local("feature/ABC-1-a"), local("main")), "drop.merge", &[]);
    assert_eq!(desk.git("git log -1 --format=%P | wc -w").trim(), "2", "a merge commit");
    assert!(desk.repo.join("b.txt").exists());

    // Onto a branch checked out in another worktree: the merge happens there.
    desk.git("git worktree add -q -b release ../wt-release dev~0 && git -C ../wt-release reset -q --hard HEAD~1 2>/dev/null || true");
    desk.git("git branch -f hotfix main");
    desk.ok(&desk.drop_on(local("hotfix"), local("release")), "drop.merge", &[]);
    assert!(desk.root.join("wt-release/c.txt").exists());
    assert_eq!(desk.git("git branch --show-current"), "main");

    // Rebase the dragged branch onto the target.
    desk.git(
        "git checkout -q -b topic HEAD~1 2>/dev/null || git checkout -q -b topic; echo t > t.txt && git add . && git commit -qm topic && git checkout -q main",
    );
    desk.ok(&desk.drop_on(local("topic"), local("main")), "drop.rebase", &[]);
    assert_eq!(desk.git("git merge-base topic main"), desk.git("git rev-parse main"));
}

#[test]
fn dragging_a_branch_onto_another_starts_a_pull_request() {
    let desk = TestDesk::new();
    desk.git("git checkout -q -b feature/ABC-134-login dev && echo x > x.txt && git add . && git commit -qm 'ABC-134 login' && git checkout -q main");
    let target = desk.drop_on(local("feature/ABC-134-login"), remote("origin/dev"));
    let report = desk.ok(&target, "drop.pr", &[("title", "ABC-134 Fix login")]);
    assert_eq!(report.created.len(), 1);
    let pr = &report.created[0];
    assert_eq!((pr.source.as_str(), pr.target.as_str(), pr.state), ("feature/ABC-134-login", "dev", PrState::Open));
    assert_eq!(
        sh(&desk.root, "git -C origin.git rev-parse feature/ABC-134-login"),
        desk.git("git rev-parse feature/ABC-134-login"),
        "the branch was pushed first"
    );
    assert_eq!(desk.status_of("ABC-134"), "리뷰 중", "opening the pull request moved the ticket");

    // Right-click on the pull request: merge it.
    let target = Target::PullRequest { repo: "app".into(), pr: pr.clone() };
    desk.ok(&target, "pr.approve", &[]);
    desk.ok(&target, "pr.comment", &[("body", "looks good")]);
    desk.ok(&target, "pr.merge:squash", &[]);
    let after = desk.forges["app"].pull_requests().unwrap();
    assert_eq!((after[0].state, after[0].approvals, after[0].comments), (PrState::Merged, 1, 1));

    // The source branch can go once the pull request is closed, not before.
    assert_eq!(desk.disabled(&target, "pr.delete-branch").as_deref(), Some("the pull request is still open"));
    desk.ok(&Target::PullRequest { repo: "app".into(), pr: after[0].clone() }, "pr.delete-branch", &[]);
    assert_eq!(sh(&desk.root, "git -C origin.git branch --list feature/ABC-134-login"), "");
}

#[test]
fn dragging_a_branch_onto_another_can_start_a_pull_request_with_agent() {
    let mut desk = TestDesk::new();
    desk.git("git checkout -q -b feature/ABC-134-login dev && echo x > x.txt && git add . && git commit -qm 'ABC-134 login' && git checkout -q main");

    let target = desk.drop_on(local("feature/ABC-134-login"), remote("origin/dev"));
    let report = desk.ok(&target, "drop.pr-agent:claude", &[("draft", "true"), ("request", "Summarize in Korean")]);
    assert!(report.created.is_empty(), "the agent opens the PR instead of the direct Forge API");
    let seen = desk.runner.seen.lock().unwrap();
    let launch = seen.iter().find(|cmd| cmd.argv().starts_with(&["hc", "run"]) || cmd.argv().starts_with(&["herdr-app", "do", "tab.new"])).unwrap();
    let prompt = launch.args.last().unwrap();
    for expected in [
        "# Git with Agent",
        "Target: feature/ABC-134-login (local branch)",
        "Base: origin/dev (target is 1 ahead, 0 behind)",
        "Tools: tracker — none configured; forge — simple-pr (Bitbucket)",
        "Push `feature/ABC-134-login` to `origin` if needed, then use simple-pr (Bitbucket) to check for an existing PR and open a draft pull request from `feature/ABC-134-login` into `dev`",
        "Summarize in Korean",
    ] {
        assert!(prompt.contains(expected), "missing {expected:?} in:\n{prompt}");
    }
    drop(seen);

    // Multiple agents turn the drop item into a submenu; missing forge disables it cleanly.
    desk.config.agents.push(hj_desk_core::herdr::AgentSpec { name: "pi".into(), argv: vec!["pi".into()], oneshot: vec![], view_limit: Default::default() });
    let repos = desk.repos();
    let env = Env { config: &desk.config, repos: &repos, terminals: &[], herdr_spaces: &[], items: &[], statuses: &desk.statuses, use_wt: false };
    let pr_agents: Vec<_> = menu(&target, &env).into_iter().filter(|item| item.id.starts_with("drop.pr-agent:")).collect();
    assert_eq!(pr_agents.iter().map(|i| i.id.as_str()).collect::<Vec<_>>(), ["drop.pr-agent:claude", "drop.pr-agent:pi"]);
    assert!(pr_agents.iter().all(|i| i.submenu == Some("Start pull request with Agent")));

    let mut no_forge_repos = desk.repos();
    no_forge_repos[0].forge = None;
    let no_forge_env = Env { repos: &no_forge_repos, ..env };
    let disabled = menu(&target, &no_forge_env).into_iter().find(|item| item.id == "drop.pr-agent").unwrap();
    assert_eq!(disabled.disabled.as_deref(), Some("no Bitbucket or GitHub remote"));
    assert!(plan("drop.pr-agent:claude", &target, &Answers::from([("target".into(), "dev".into())]), &no_forge_env).is_err());

    // Remote source on GitHub skips the push instruction and names gh.
    let mut gh_repos = desk.repos();
    gh_repos[0].forge = Some(ForgeRef::Github { owner: "acme".into(), repo: "app".into() });
    let gh_env = Env { repos: &gh_repos, ..env };
    let remote_target = desk.drop_on(remote("origin/dev"), local("main"));
    let steps = plan("drop.pr-agent:pi", &remote_target, &Answers::from([("target".into(), "main".into())]), &gh_env).unwrap();
    assert_eq!(success_class("drop.pr-agent:pi", &steps), Some(SuccessClass::SmallLocalStep));
    assert!(matches!(steps.as_slice(), [Step::GitAgent(_)]));
    assert_eq!(exec::phase(&steps[0]), "Starting Agent");
}

#[test]
fn branch_menu_covers_the_everyday_git_moves() {
    let desk = TestDesk::new();
    desk.git("git checkout -q -b work && echo w > w.txt && git add . && git commit -qm work && git checkout -q main");
    let work = desk.branch("work");

    assert_eq!(desk.disabled(&desk.branch("main"), "branch.checkout").as_deref(), Some("already checked out"));
    assert!(desk.disabled(&desk.branch("main"), "branch.delete").is_some(), "the checked-out branch cannot be deleted");

    desk.ok(&work, "branch.push", &[]);
    assert_eq!(sh(&desk.root, "git -C origin.git rev-parse work"), desk.git("git rev-parse work"));
    desk.ok(&work, "branch.merge-into-head", &[]);
    assert!(desk.repo.join("w.txt").exists());
    desk.ok(&work, "branch.rename", &[("name", "work2")]);
    assert!(desk.pick(&desk.branch("work2"), "branch.rename", &[("name", "bad name")]).failed.is_some(), "a name git refuses is caught before git runs");
    desk.ok(&desk.branch("work2"), "branch.create-here", &[("name", "from-work"), ("checkout", "false")]);
    desk.ok(&desk.branch("work2"), "tag.create-here", &[("name", "v1"), ("message", "first")]);
    assert_eq!(desk.git("git cat-file -t v1"), "tag", "a message makes the tag annotated");
    desk.ok(&desk.branch("from-work"), "branch.delete", &[]);
    desk.ok(&desk.branch("origin/work"), "branch.delete-remote", &[]);
    assert_eq!(sh(&desk.root, "git -C origin.git branch --list work"), "");
    desk.ok(&desk.branch("dev"), "branch.checkout", &[]);
    assert_eq!(desk.git("git branch --show-current"), "dev");
    desk.ok(&desk.branch("work2"), "worktree.create", &[]);
    let tree = git::worktrees(&System, &desk.repo).unwrap().into_iter().find(|t| t.branch.as_deref() == Some("work2")).unwrap();
    std::fs::write(tree.path.join("dirty.txt"), "x").unwrap();
    let refused = desk.pick(&desk.branch("work2"), "worktree.remove", &[]);
    assert!(refused.failed.is_some(), "a worktree with uncommitted work is not removed");
    std::fs::remove_file(tree.path.join("dirty.txt")).unwrap();
    desk.ok(&desk.branch("work2"), "worktree.remove", &[]);
    assert!(!tree.path.exists(), "the folder is gone, not orphaned");
}

#[test]
fn remote_checkout_tracks_the_selected_remote_and_preserves_an_existing_local_branch() {
    let mut desk = TestDesk::new();
    desk.git(
        "git init -q --bare ../upstream.git
         git remote add upstream ../upstream.git
         git config checkout.defaultRemote origin
         git update-ref refs/remotes/origin/feature/ABC-1 HEAD
         tip=$(git commit-tree 'HEAD^{tree}' -p HEAD -m 'Upstream tip')
         git update-ref refs/remotes/upstream/feature/ABC-1 \"$tip\"",
    );
    let upstream = desk.git("git rev-parse refs/remotes/upstream/feature/ABC-1");
    assert_ne!(upstream, desk.git("git rev-parse refs/remotes/origin/feature/ABC-1"));
    assert!(desk.git("git branch --list feature/ABC-1").is_empty());
    desk.ok(&desk.branch("upstream/feature/ABC-1"), "branch.checkout", &[]);
    assert_eq!(desk.git("git branch --show-current"), "feature/ABC-1");
    assert_eq!(desk.git("git rev-parse HEAD"), upstream);
    assert_eq!(desk.git("git rev-parse --abbrev-ref '@{upstream}'"), "upstream/feature/ABC-1");

    desk.git("git switch -q main");
    let branches = git::branches(&System, &desk.repo).unwrap();
    let worktrees = git::worktrees(&System, &desk.repo).unwrap();
    desk.items = workitem::build("app", &branches, &worktrees, &[], &[]);
    // An existing local branch keeps its tip and upstream even when opened via another remote's row.
    desk.ok(&desk.branch("origin/feature/ABC-1"), "branch.checkout", &[]);
    assert_eq!(desk.git("git branch --show-current"), "feature/ABC-1");
    assert_eq!(desk.git("git rev-parse HEAD"), upstream);
    assert_eq!(desk.git("git rev-parse --abbrev-ref '@{upstream}'"), "upstream/feature/ABC-1");

    desk.git("git switch -q main && git worktree add -q ../occupied feature/ABC-1");
    assert_eq!(desk.disabled(&desk.branch("feature/ABC-1"), "branch.checkout").as_deref(), Some("checked out in its own worktree"));
    assert!(desk.pick(&desk.branch("origin/feature/ABC-1"), "branch.checkout", &[]).failed.is_some());
    assert_eq!(desk.git("git branch --show-current"), "main");
}

#[test]
fn multi_cherry_pick_uses_one_command_in_oldest_first_graph_order() {
    let desk = TestDesk::new();
    desk.git(
        "git switch -qc source
              for value in one two three; do
                  printf '%s\n' \"$value\" > new.txt
                  git add new.txt && git commit -qm \"$value\"
              done
              git switch -q main",
    );
    let order = desk.git("git log --format=%H main..source");
    let shas = order.lines().map(str::to_owned).collect::<Vec<_>>();
    assert_eq!(shas.len(), 3);
    let target = Target::Commits { repo: "app".into(), shas: shas.clone().into() };
    let repos = desk.repos();
    let env = Env { config: &desk.config, repos: &repos, terminals: &[], herdr_spaces: &[], items: &[], statuses: &desk.statuses, use_wt: false };
    let command = git::git(&desk.repo).args(["cherry-pick", "--", &shas[2], &shas[1], &shas[0]]);
    assert_eq!(plan("commits.cherry-pick", &target, &Answers::new(), &env).unwrap(), [Step::Run(command)]);
    desk.ok(&target, "commits.cherry-pick", &[]);
    assert_eq!(desk.git("git log -3 --format=%s"), "three\ntwo\none");
}

#[test]
fn multi_cherry_pick_requires_an_attached_head_outside_the_selection() {
    let desk = TestDesk::new();
    let head = desk.git("git rev-parse HEAD");
    let target = Target::Commits { repo: "app".into(), shas: ["abc1234".into(), head].into() };
    assert_eq!(desk.disabled(&target, "commits.cherry-pick").as_deref(), Some("the selection includes HEAD"));
    desk.git("git switch -q --detach HEAD");
    assert_eq!(desk.disabled(&target, "commits.cherry-pick").as_deref(), Some("HEAD is detached"));
    let repos = desk.repos();
    let env = Env { config: &desk.config, repos: &repos, terminals: &[], herdr_spaces: &[], items: &[], statuses: &desk.statuses, use_wt: false };
    assert!(plan("commits.cherry-pick", &target, &Answers::new(), &env).is_err());
    assert!(menu(&desk.commit("HEAD"), &env).iter().any(|item| item.id == "commit.cherry-pick"));
}

#[test]
fn commit_tag_and_stash_menus_do_what_they_say() {
    let desk = TestDesk::new();
    desk.git("echo 2 > a.txt && git commit -qam second && git checkout -q -b side HEAD~1 && echo s > s.txt && git add . && git commit -qm side && git checkout -q main");
    desk.ok(&desk.commit("side"), "commit.cherry-pick", &[]);
    assert!(desk.repo.join("s.txt").exists());
    desk.ok(&desk.commit("HEAD"), "commit.reword", &[("message", "picked side")]);
    assert_eq!(desk.git("git log -1 --format=%s"), "picked side");
    desk.ok(&desk.commit("HEAD"), "commit.revert", &[]);
    assert!(!desk.repo.join("s.txt").exists());
    desk.ok(&desk.commit("HEAD~2"), "commit.reset:hard", &[]);
    assert_eq!(desk.git("git log -1 --format=%s"), "second");
    desk.ok(&desk.commit("HEAD~1"), "commit.reset:soft", &[]);
    assert_eq!(desk.git("git diff --cached --name-only"), "a.txt");
    desk.git("git commit -qm second-again");
    desk.ok(&desk.commit("HEAD"), "commit.worktree", &[("name", "from-commit")]);
    assert!(git::worktrees(&System, &desk.repo).unwrap().iter().any(|t| t.branch.as_deref() == Some("from-commit")));
    let interactive = desk.ok(&desk.commit("HEAD~1"), "commit.rebase-head-interactive", &[]);
    assert!(desk.runner.lines().iter().any(|l| l.starts_with("herdr-app do tab.new") && l.contains("rebase")), "{:?}", interactive.done);

    desk.git("git tag v1");
    let tag = Target::Tag { repo: "app".into(), name: "v1".into() };
    desk.ok(&tag, "tag.push", &[]);
    assert_eq!(sh(&desk.root, "git -C origin.git tag"), "v1");
    desk.ok(&tag, "tag.annotate", &[("message", "release")]);
    assert_eq!(desk.git("git cat-file -t v1"), "tag");
    desk.ok(&tag, "tag.delete-remote", &[]);
    desk.ok(&tag, "tag.delete", &[]);
    assert_eq!(desk.git("git tag"), "");

    desk.git("echo wip > a.txt && git stash push -q -m first");
    let stash = Target::Stash { repo: "app".into(), name: "stash@{0}".into() };
    desk.ok(&stash, "stash.rename", &[("message", "renamed")]);
    assert!(desk.git("git stash list").contains("renamed"));
    desk.ok(&stash, "stash.apply", &[]);
    assert_eq!(std::fs::read_to_string(desk.repo.join("a.txt")).unwrap().trim(), "wip");
    desk.git("git checkout -q -- a.txt");
    desk.ok(&stash, "stash.pop", &[]);
    assert_eq!(desk.git("git stash list"), "");
}

fn conflicting_checkout(rebase: bool) -> TestDesk {
    let desk = TestDesk::new();
    desk.git(
        "git checkout -qb topic && echo feature > a.txt && git commit -qam 'feature' &&
        echo next > later.txt && git add later.txt && git commit -qm 'next' &&
        git checkout -q main && echo base > a.txt && git commit -qam 'base'",
    );
    desk.git(if rebase { "git checkout -q topic && ! git rebase main" } else { "! git merge topic -m merge" });
    assert!(desk.git("git ls-files -u").contains("a.txt"));
    desk
}

#[test]
fn unresolved_markers_are_not_a_resolution() {
    let desk = conflicting_checkout(false);
    let dir = desk.repo.clone();
    let file = Target::File { dir: dir.clone(), path: "a.txt".into(), staged: None, unstaged: Some(Change::Conflicted) };
    let unmerged = desk.git("git ls-files -u");
    let report = desk.pick(&file, "file.mark-resolved", &[]);
    assert!(!report.ok(), "unresolved markers must not be staged");
    assert_eq!(desk.git("git ls-files -u"), unmerged);
    for id in ["changes.stage-all", "changes.unstage-all"] {
        let changes = Target::Changes { dir: dir.clone() };
        assert!(desk.disabled(&changes, id).is_some() || !desk.pick(&changes, id, &[]).ok());
        assert_eq!(desk.git("git ls-files -u"), unmerged);
    }
}

#[test]
fn saved_resolutions_are_bound_to_previewed_bytes_and_index_stages() {
    use hj_desk_core::diff::Conflict;
    let desk = conflicting_checkout(false);
    let path = desk.repo.join("a.txt");
    let preview = Conflict::read(&System, &desk.repo, "a.txt").unwrap();
    let target = Target::Resolution(preview.resolve("mixed\r\nlast line".to_owned()));
    let stages = desk.git("git ls-files -u");
    std::fs::write(&path, "manual edit\n").unwrap();
    assert!(!desk.pick(&target, "file.resolve", &[]).ok());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "manual edit\n");
    assert_eq!(desk.git("git ls-files -u"), stages);
    std::fs::write(&path, preview.source()).unwrap();
    desk.ok(&target, "file.resolve", &[]);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "mixed\r\nlast line");
    assert_eq!(desk.git("git ls-files -u"), "");
    assert_eq!(desk.git("git show :a.txt"), "mixed\r\nlast line");
    assert!(!desk.pick(&target, "file.resolve", &[]).ok());
}

#[test]
fn merge_and_rebase_continue_only_the_reviewed_checkout() {
    for rebase in [false, true] {
        let desk = conflicting_checkout(rebase);
        let dir = desk.repo.clone();
        let file = Target::File { dir: dir.clone(), path: "a.txt".into(), staged: None, unstaged: Some(Change::Conflicted) };
        let changes = Target::Changes { dir: dir.clone() };
        let operation = || git::operation::Operation::read(&System, &dir).unwrap().unwrap();
        let first = operation();
        assert_eq!(first.conflicts, ["a.txt"]);
        assert_eq!(first.title(), if rebase { "Rebase 1/2 · topic" } else { "Merge in progress" });
        assert!(desk.disabled(&changes, "changes.continue").is_some());
        if rebase {
            assert_eq!(first.sides(), ("new base plus earlier commits", "commit being replayed"));
            desk.ok(&file, "file.take:theirs", &[]);
        } else {
            assert_eq!(first.sides(), ("checked-out branch", "branch being merged"));
            std::fs::write(dir.join("a.txt"), "hand edit\n").unwrap();
            desk.ok(&file, "file.mark-resolved", &[]);
        }
        assert!(operation().conflicts.is_empty());
        assert!(!desk.pick(&file, "file.take:ours", &[]).ok(), "a stale conflict choice cannot overwrite resolved edits");
        assert!(desk.disabled(&changes, "changes.continue").is_none());
        desk.ok(&changes, "changes.continue", &[]);
        assert!(git::operation::Operation::read(&System, &dir).unwrap().is_none());
        assert_eq!(desk.git("git show HEAD:a.txt"), if rebase { "feature" } else { "hand edit" });
        assert_eq!(desk.git("git show HEAD:later.txt"), "next");
        assert_eq!(desk.git("git branch --show-current"), if rebase { "topic" } else { "main" });
    }
}

#[test]
fn abort_recovers_the_starting_head_and_does_not_run_on_a_different_operation() {
    use hj_desk_core::git::operation::{Finish, Operation};
    for rebase in [true, false] {
        let desk = conflicting_checkout(rebase);
        let dir = desk.repo.clone();
        let original = desk.git("git rev-parse ORIG_HEAD");
        let op = Operation::read(&System, &dir).unwrap().unwrap();
        let changes = Target::Changes { dir: dir.clone() };
        desk.ok(&changes, "changes.abort", &[]);
        assert_eq!(desk.git("git rev-parse HEAD"), original);
        assert_eq!(desk.git("git status --short"), "");
        desk.git("git checkout -q main && git commit --allow-empty -qm newer && ! git merge topic -m merge");
        let step = Step::FinishOperation { dir: dir.clone(), operation: Box::new(op), how: Finish::Abort };
        assert_eq!(exec::phase(&step), if rebase { "Aborting rebase" } else { "Aborting merge" });
        let before = desk.git("git ls-files -u");
        assert!(!exec::run(&[step], &Services { runner: &desk.runner, tickets: &Trackers::default(), forges: &desk.forges }).ok());
        assert_eq!(desk.git("git ls-files -u"), before);
        assert!(Operation::read(&System, &dir).unwrap().is_some());
    }
}

#[test]
fn a_hunk_round_trips_through_the_index_without_touching_another_edit() {
    use hj_desk_core::diff::{self, FileText, Scope, StageSide};

    let desk = TestDesk::new();
    let dir = desk.repo.clone();
    let path = "two [edits].txt";
    let lines = (0..36).map(|n| format!("row {n:02}")).collect::<Vec<_>>().join("\n");
    let first = lines.replace("row 02", "first\nextra");
    let both = first.replace("row 35", "last");
    let last = lines.replace("row 35", "last");
    std::fs::write(dir.join(path), &lines).unwrap();
    desk.git("git add . && git commit -qm base");
    std::fs::write(dir.join(path), &both).unwrap();
    let changes = |side| diff::changes(&System, &dir, &Scope::Staging { dir: dir.clone(), side }).unwrap();
    let targets = |side| {
        let list = changes(side);
        let patch = diff::patch(&System, &dir, &list, path).unwrap();
        list.hunks(path, patch).into_iter().map(Target::Hunk).collect::<Vec<_>>()
    };
    let hunks = targets(StageSide::Unstaged);
    assert_eq!(hunks.len(), 2);
    let Target::Hunk(hunk) = &hunks[1] else { unreachable!() };
    assert_eq!(exec::phase(&Step::ApplyHunk(hunk.clone())), "Applying hunk");
    desk.ok(&hunks[1], "file.stage-hunk", &[]);
    let staged = changes(StageSide::Staged);
    assert_eq!(diff::file_at(&System, &dir, &staged.new, path).unwrap(), FileText::Text(last.clone()));
    let unstaged = changes(StageSide::Unstaged);
    assert_eq!(unstaged.old, staged.new);
    let left = diff::patch(&System, &dir, &unstaged, path).unwrap();
    assert!(left.text.contains("+first") && !left.text.contains("+last"));
    assert!(!desk.pick(&hunks[0], "file.stage-hunk", &[]).ok(), "stale preview");
    assert_eq!(desk.git("git show ':two [edits].txt'"), last);
    desk.ok(&targets(StageSide::Staged)[0], "file.unstage-hunk", &[]);
    assert_eq!(desk.git("git diff --cached"), "");
    desk.ok(&targets(StageSide::Unstaged)[0], "file.stage-hunk", &[]);
    desk.ok(&Target::Changes { dir: dir.clone() }, "changes.commit", &[("message", "just the first")]);
    assert_eq!(desk.git("git show 'HEAD:two [edits].txt'"), first);
    assert_eq!(std::fs::read_to_string(dir.join(path)).unwrap(), both);
    assert_eq!(targets(StageSide::Unstaged).len(), 1);
}

#[test]
fn file_stage_and_unstage_affect_only_the_displayed_literal_path() {
    let desk = TestDesk::new();
    let dir = desk.repo.clone();
    let name = "sample[1].txt";
    for path in [name, "sample1.txt"] {
        std::fs::write(dir.join(path), path).unwrap();
    }
    let file = |staged, unstaged| Target::File { dir: dir.clone(), path: name.into(), staged, unstaged };
    desk.ok(&file(None, Some(Change::Untracked)), "file.stage", &[]);
    assert_eq!(desk.git("git diff --cached --name-only"), name);
    desk.git("git add sample1.txt");
    desk.ok(&file(Some(Change::Added), None), "file.unstage", &[]);
    assert_eq!(desk.git("git diff --cached --name-only"), "sample1.txt");
}

#[test]
fn file_and_change_menus_stage_discard_ignore_and_commit() {
    let desk = TestDesk::new();
    let dir = desk.repo.clone();
    std::fs::write(dir.join("a.txt"), "changed").unwrap();
    std::fs::create_dir_all(dir.join("logs")).unwrap();
    std::fs::write(dir.join("logs/x.log"), "l").unwrap();
    std::fs::write(dir.join("new.txt"), "n").unwrap();
    let file = |path: &str, staged, unstaged| Target::File { dir: dir.clone(), path: path.into(), staged, unstaged };

    desk.ok(&file("a.txt", None, Some(Change::Modified)), "file.stage", &[]);
    assert_eq!(desk.git("git diff --cached --name-only"), "a.txt");
    desk.ok(&file("a.txt", Some(Change::Modified), None), "file.unstage", &[]);
    assert_eq!(desk.git("git diff --cached --name-only"), "");
    desk.ok(&file("a.txt", None, Some(Change::Modified)), "file.discard", &[]);
    assert_eq!(std::fs::read_to_string(dir.join("a.txt")).unwrap().trim(), "one");
    desk.ok(&file("logs/x.log", None, Some(Change::Untracked)), "file.ignore:ext", &[]);
    assert_eq!(desk.git("git status --porcelain --untracked-files=all"), "?? .gitignore\n?? new.txt");
    desk.ok(&file("new.txt", None, Some(Change::Untracked)), "file.discard", &[]);
    assert!(!dir.join("new.txt").exists());

    let changes = Target::Changes { dir: dir.clone() };
    desk.ok(&changes, "changes.stage-all", &[]);
    assert!(desk.pick(&changes, "changes.commit", &[]).failed.is_some(), "an empty message is refused");
    desk.ok(&changes, "changes.commit", &[("message", "ignore logs")]);
    assert_eq!((desk.git("git log -1 --format=%s"), desk.git("git status --porcelain")), ("ignore logs".to_owned(), String::new()));
}

#[test]
fn repository_toolbar_fetches_pulls_pushes_stashes_and_cleans_up() {
    let desk = TestDesk::new();
    let repo = Target::Repo { repo: "app".into() };
    sh(
        &desk.root,
        "git clone -q -b main origin.git other && cd other && git config user.email o@example.test && git config user.name O && git config commit.gpgsign false && echo r > r.txt && git add . && git commit -qm remote && git push -q origin main",
    );
    let theirs = sh(&desk.root, "git -C other rev-parse HEAD");

    desk.ok(&repo, "repo.fetch", &[]);
    assert_eq!(desk.git("git rev-parse origin/main"), theirs);
    assert!(!desk.repo.join("r.txt").exists(), "fetch does not touch the folder");
    desk.ok(&repo, "repo.pull:ff-only", &[]);
    assert!(desk.repo.join("r.txt").exists());

    desk.git("echo mine > m.txt && git add . && git commit -qm mine");
    desk.ok(&repo, "repo.push", &[]);
    assert_eq!(sh(&desk.root, "git -C origin.git rev-parse main"), desk.git("git rev-parse HEAD"));

    // The other clone moves on; a rebase pull replays the local commit on top.
    sh(&desk.root, "cd other && git pull -q && echo r2 > r2.txt && git add . && git commit -qm remote2 && git push -q origin main");
    desk.git("echo mine2 > m2.txt && git add . && git commit -qm mine2");
    desk.ok(&repo, "repo.pull:rebase", &[]);
    assert_eq!((desk.git("git log -1 --format=%s"), desk.git("git log -1 --format=%P | wc -w").trim().to_owned()), ("mine2".to_owned(), "1".to_owned()));

    desk.ok(&repo, "repo.branch", &[("name", "topic"), ("checkout", "false")]);
    assert_eq!((desk.git("git rev-parse topic"), desk.git("git branch --show-current")), (desk.git("git rev-parse HEAD"), "main".to_owned()));

    desk.git("echo wip > a.txt && echo new > untracked.txt");
    desk.ok(&repo, "repo.stash", &[("message", "wip")]);
    assert_eq!(desk.git("git status --porcelain"), "", "untracked files are stashed too");
    desk.ok(&repo, "repo.stash-apply", &[]);
    assert!(desk.repo.join("untracked.txt").exists() && desk.git("git stash list").contains("wip"));
    desk.git("git checkout -q -- a.txt && rm untracked.txt");
    desk.ok(&repo, "repo.stash-pop", &[]);
    assert_eq!(desk.git("git stash list"), "");
    desk.git("git checkout -q -- a.txt && rm untracked.txt");

    // Cleanup deletes what is merged into the base, and nothing in use or unmerged.
    desk.git("git branch merged-one dev && git worktree add -q -b in-a-worktree ../wt-t dev");
    desk.ok(&repo, "repo.cleanup", &[]);
    assert_eq!(desk.git("git branch --format='%(refname:short)' | sort | tr '\n' ' '"), "dev in-a-worktree main topic");

    std::fs::remove_dir_all(desk.root.join("wt-t")).unwrap();
    desk.ok(&repo, "worktree.prune", &[]);
    assert_eq!(git::worktrees(&System, &desk.repo).unwrap().len(), 1);
}

#[test]
fn remotes_are_added_edited_fetched_and_removed() {
    let desk = TestDesk::new();
    sh(&desk.root, "git init -q --bare second.git && git init -q --bare third.git && git -C app push -q ../second.git main:seed");
    let second = desk.root.join("second.git").to_string_lossy().into_owned();
    let third = desk.root.join("third.git").to_string_lossy().into_owned();
    let repo = Target::Repo { repo: "app".into() };
    assert!(desk.pick(&repo, "remote.add", &[("name", "second")]).failed.is_some(), "a remote needs a URL");
    desk.ok(&repo, "remote.add", &[("name", "second"), ("url", &second)]);
    assert_eq!(desk.git("git rev-parse second/seed"), desk.git("git rev-parse main"), "adding a remote fetches it");

    let remote = Target::Remote { repo: "app".into(), name: "second".into(), url: second.clone() };
    sh(&desk.root, "git -C app push -q ../second.git main:later");
    desk.ok(&remote, "remote.fetch", &[]);
    assert_eq!(desk.git("git rev-parse second/later"), desk.git("git rev-parse main"));
    desk.ok(&remote, "copy.url", &[]);
    assert!(desk.runner.lines().iter().any(|l| l.starts_with("pbcopy")), "{:?}", desk.runner.lines());
    desk.ok(&remote, "remote.edit", &[("url", &third)]);
    assert_eq!(desk.git("git remote get-url second"), third);
    desk.ok(&remote, "remote.remove", &[]);
    assert_eq!(desk.git("git remote"), "origin");
}

#[test]
fn a_file_is_restored_from_an_older_commit() {
    let desk = TestDesk::new();
    desk.git("echo two > a.txt && git commit -qam second");
    let old = desk.git("git rev-parse HEAD~1");
    let file = Target::CommitFile { repo: "app".into(), sha: old, path: "a.txt".into() };
    desk.ok(&file, "file.restore", &[]);
    assert_eq!(std::fs::read_to_string(desk.repo.join("a.txt")).unwrap().trim(), "one");
    assert_eq!(desk.git("git log -1 --format=%s"), "second", "history is untouched");
    desk.ok(&file, "file.blame", &[]);
    assert!(desk.runner.lines().iter().any(|l| l.starts_with("herdr-app do tab.new") && l.contains("blame")));
}

#[test]
fn the_commit_box_fills_its_template_generates_a_message_and_honours_hooks() {
    let mut desk = TestDesk::new();
    // The stand-in generator prints the added lines it was piped and the prompt it was given.
    desk.config.commit.generator = vec!["sh".into(), "-c".into(), "grep '^+[a-z]'; echo \"$1\"".into(), "gen".into()];
    desk.config.commit.instructions = "Write in Korean.".into();
    desk.git("git worktree add -q -b feature/ABC-134,ABC-135-login ../wt-login dev");
    let dir = desk.root.join("wt-login");
    let changes = Target::Changes { dir: dir.clone() };

    let repos = desk.repos();
    let env = Env { config: &desk.config, repos: &repos, terminals: &desk.terminals, herdr_spaces: &[], items: &[], statuses: &desk.statuses, use_wt: false };
    let form = menu(&changes, &env).into_iter().find(|item| item.id == "changes.commit").unwrap().form;
    assert_eq!(form.iter().find(|f| f.key == "message").unwrap().initial, "ABC-134, ABC-135 ", "the box starts with the branch's ticket keys");

    let nothing = desk.pick(&changes, "changes.generate-message", &[]);
    assert!(nothing.failed.as_ref().is_some_and(|(_, err)| err.contains("nothing is staged")), "{:?}", nothing.failed);
    std::fs::write(dir.join("a.txt"), "changed\n").unwrap();
    desk.ok(&changes, "changes.stage-all", &[]);
    let generated = desk.ok(&changes, "changes.generate-message", &[]).output;
    assert!(generated.starts_with("ABC-134, ABC-135 +changed") && generated.contains("Write in Korean."), "{generated}");
    desk.config.commit.template = "[{keys}] ".into();
    for (raw, summary, expected) in [
        ("Implement login\n\nBody", "[ABC-134, ABC-135] ", "[ABC-134, ABC-135] Implement login\n\nBody"),
        ("[ABC-134, ABC-135] Implement login", "[ABC-134, ABC-135] ", "[ABC-134, ABC-135] Implement login"),
        ("Implement login", "", "Implement login"),
        ("  \n", "[ABC-134, ABC-135] ", "  \n"),
    ] {
        desk.config.commit.generator = vec!["printf".into(), raw.into()];
        // The inline commit form supplies the current summary without opening a menu form.
        let env =
            Env { config: &desk.config, repos: &repos, terminals: &desk.terminals, herdr_spaces: &[], items: &[], statuses: &desk.statuses, use_wt: false };
        let answers = Answers::from([("summary".into(), summary.into())]);
        let steps = plan("changes.generate-message", &changes, &answers, &env).unwrap();
        let report = exec::run(&steps, &Services { runner: &desk.runner, tickets: &Trackers::default(), forges: &desk.forges });
        assert_eq!(report.failed, None);
        assert_eq!(report.output, expected);
    }

    std::fs::write(desk.repo.join(".git/hooks/pre-commit"), "#!/bin/sh\necho 'hook says no' >&2\nexit 1\n").unwrap();
    sh(&desk.repo, "chmod +x .git/hooks/pre-commit");
    let refused = desk.pick(&changes, "changes.commit", &[("message", "ABC-134, ABC-135 login")]);
    assert!(refused.failed.as_ref().is_some_and(|(_, err)| err.contains("hook says no")), "the hook's own words reach the user: {:?}", refused.failed);
    desk.ok(&changes, "changes.commit", &[("message", "ABC-134, ABC-135 login"), ("no_verify", "true"), ("push", "true")]);
    assert_eq!(sh(&dir, "git log -1 --format=%s"), "ABC-134, ABC-135 login");
    assert_eq!(sh(&desk.root, "git -C origin.git rev-parse 'feature/ABC-134,ABC-135-login'"), sh(&dir, "git rev-parse HEAD"), "the push box pushed it");

    std::fs::write(dir.join("a.txt"), "amended\n").unwrap();
    desk.ok(&changes, "changes.stage-all", &[]);
    desk.ok(&changes, "changes.commit", &[("message", "ABC-134, ABC-135 login again"), ("amend", "true"), ("no_verify", "true")]);
    assert_eq!(sh(&dir, "git rev-list --count dev..HEAD"), "1", "amend replaced the commit");

    desk.config.commit.generator.clear();
    assert_eq!(desk.disabled(&changes, "changes.generate-message").as_deref(), Some("no generator command in settings"));
}

#[test]
fn a_ticket_leads_back_to_the_work_already_started_for_it() {
    let mut desk = TestDesk::new();
    desk.git("git branch feature/ABC-134-a dev && git worktree add -q -b feature/ABC-135-b ../wt-b dev");
    let branches = git::branches(&System, &desk.repo).unwrap();
    let trees = git::worktrees(&System, &desk.repo).unwrap();
    desk.items = workitem::build("app", &branches, &trees, &[], &[]);
    let ticket = |key: &str| Target::Ticket { ticket: desk.tickets.ticket(&TicketKey::parse(key).unwrap()).unwrap(), transitions: Vec::new() };

    desk.ok(&ticket("ABC-134"), "work.checkout:app:feature/ABC-134-a", &[]);
    assert_eq!(desk.git("git branch --show-current"), "feature/ABC-134-a");
    let repos = desk.repos();
    let mut terminals = hj_desk_core::herdr::parse_terminals(r#"[{"address":"t-legacy","state":"live"},{"address":"t-labelled","state":"live","labels":{"hj-desk.branch":"feature/ABC-135-b","hj-desk.tickets":"ABC-135"}}]"#).unwrap();
    for terminal in &mut terminals {
        terminal.cwd = Some(desk.root.join("wt-b/src"));
    }
    let spaces = hj_desk_core::herdr::parse_spaces(r#"{"spaces":[{"id":"legacy","tabs":[{"id":"tb-legacy","active":true,"terminals":[{"terminal":"t-legacy"}]}]},{"id":"repo","tabs":[{"id":"tb-labelled","terminals":[{"terminal":"t-labelled"}]}]}]}"#).unwrap();
    let env =
        Env { config: &desk.config, repos: &repos, terminals: &terminals, herdr_spaces: &spaces, items: &desk.items, statuses: &desk.statuses, use_wt: false };
    let target = ticket("ABC-135");
    let item = menu(&target, &env).into_iter().find(|item| item.id.starts_with("herdr.open:")).unwrap();
    assert!(item.disabled.is_none());
    let open = |env: &Env| plan(&item.id, &target, &Answers::new(), env).unwrap();
    assert_eq!(open(&env)[0], Step::Run(Cmd::new("herdr-app").args(["do", "tab.select", "--id", "tb-labelled"])));
    assert_eq!(open(&Env { terminals: &terminals[..1], ..env })[0], Step::Run(Cmd::new("herdr-app").args(["do", "pane.focus", "--terminal", "t-legacy"])));
}

#[test]
fn drop_menu_starts_with_compare_and_keeps_every_old_item() {
    use hj_desk_core::{
        action::ViewOp,
        diff::{Rev, Scope},
    };

    let desk = TestDesk::new();
    let repos = desk.repos();
    let env = Env { config: &desk.config, repos: &repos, terminals: &[], herdr_spaces: &[], items: &[], statuses: &desk.statuses, use_wt: false };
    let commit = || RefTarget::Commit { sha: "abc1234".into() };
    for (dragged, onto, from, to, old_items) in [
        (
            local("dev"),
            local("main"),
            "dev",
            "main",
            &["drop.merge", "drop.ff", "drop.rebase", "drop.rebase-interactive", "drop.pr", "drop.pr-agent:claude"][..],
        ),
        (
            local("dev"),
            remote("origin/main"),
            "dev",
            "origin/main",
            &["drop.rebase", "drop.rebase-interactive", "drop.pr", "drop.pr-agent:claude", "drop.push"][..],
        ),
        (commit(), local("main"), "abc1234", "main", &["drop.cherry-pick", "drop.reset"][..]),
        (local("dev"), commit(), "dev", "abc1234", &["drop.rebase", "drop.reset"][..]),
    ] {
        let target = desk.drop_on(dragged, onto);
        let items = menu(&target, &env);
        assert_eq!(items[0].id, "drop.compare");
        assert_eq!(items[0].label, format!("Compare {from} with {to}"));
        assert!(items[1].section > items[0].section);
        assert!(items[1..].iter().map(|item| item.id.as_str()).eq(old_items.iter().copied()));
        assert_eq!(
            plan("drop.compare", &target, &Answers::new(), &env).unwrap(),
            [Step::View(ViewOp::Diff { scope: Scope::Compare { old: Rev::Sha(to.into()), new: Rev::Sha(from.into()) }, file: None })]
        );
    }
}

fn navigation_pr(desk: &TestDesk, source: &str, title: &str) -> hj_desk_core::forge::PullRequest {
    desk.forges["app"]
        .create(&hj_desk_core::forge::NewPullRequest { title: title.into(), body: String::new(), source: source.into(), target: "dev".into(), draft: false })
        .unwrap()
}

#[test]
fn ticket_pr_navigation_offers_each_linked_repo_and_validates_the_plan() {
    use hj_desk_core::action::ViewOp;

    let mut desk = TestDesk::new();
    desk.add_start_repo();
    let mut open = navigation_pr(&desk, "feature/ABC-134-login", "Fix login");
    open.id = 7;
    let mut merged = navigation_pr(&desk, "feature/alternate-login", "ABC-134 Fix login in the API");
    merged.id = 7; // PR numbers are scoped to their Repository.
    merged.state = PrState::Merged;
    let unrelated = navigation_pr(&desk, "feature/maintenance", "Maintenance");
    let items = [workitem::build("api", &[], &[], &[merged], &[]), workitem::build("app", &[], &[], &[unrelated, open.clone(), open], &[])].concat();
    let repos = desk.repos();
    let env = Env { config: &desk.config, repos: &repos, terminals: &[], herdr_spaces: &[], items: &items, statuses: &desk.statuses, use_wt: false };
    let target = |key| Target::Ticket { ticket: desk.tickets.ticket(&TicketKey::parse(key).unwrap()).unwrap(), transitions: vec![] };
    let links = |target: &Target, env: &Env| {
        menu(target, env).into_iter().filter(|item| item.id.starts_with("view.pr:")).map(|item| (item.id, item.label)).collect::<Vec<_>>()
    };
    assert!(links(&target("ABC-135"), &env).is_empty());
    let ticket = target("ABC-134");
    let one = Env { items: &items[1..], ..env };
    assert_eq!(links(&ticket, &one), [("view.pr:app:7".into(), "View PR".into())]);
    assert_eq!(links(&ticket, &env), [("view.pr:app:7".into(), "View PR #7 (app)".into()), ("view.pr:api:7".into(), "View PR #7 (api)".into())]);
    for repo in ["app", "api"] {
        assert_eq!(plan(&format!("view.pr:{repo}:7"), &ticket, &Answers::new(), &env).unwrap(), [Step::View(ViewOp::ShowPr { repo: repo.into(), id: 7 })]);
    }
    for id in ["view.pr:app:113", "view.pr:api:bad", "view.pr:7"] {
        assert!(plan(id, &ticket, &Answers::new(), &env).is_err());
    }
    assert!(plan("view.pr:app:7", &target("ABC-135"), &Answers::new(), &env).is_err());
}

#[test]
fn pr_ticket_navigation_uses_work_item_source_and_title_in_order() {
    use hj_desk_core::action::ViewOp;

    let desk = TestDesk::new();
    let pr = navigation_pr(&desk, "feature/ABC-135-fix", "ABC-135 then ABC-136");
    let mut items = workitem::build("app", &[], &[], std::slice::from_ref(&pr), &[]);
    items[0].tickets = vec![TicketKey::parse("ABC-134").unwrap()];
    let repos = desk.repos();
    let env = Env { config: &desk.config, repos: &repos, terminals: &[], herdr_spaces: &[], items: &items, statuses: &desk.statuses, use_wt: false };
    let target = Target::PullRequest { repo: "app".into(), pr };
    let menu_ids = |target, env: &Env| menu(target, env).into_iter().map(|item| item.id).collect::<Vec<_>>();
    assert_eq!(&menu_ids(&target, &env)[..3], ["view.ticket:ABC-134", "view.ticket:ABC-135", "view.ticket:ABC-136"]);
    let unjoined = Env { items: &[], ..env };
    let unjoined_ids = menu_ids(&target, &unjoined);
    assert_eq!(&unjoined_ids[..2], ["view.ticket:ABC-135", "view.ticket:ABC-136"]);
    assert!(unjoined_ids[2].starts_with("open.url:"));
    for key in ["ABC-134", "ABC-135", "ABC-136"] {
        assert_eq!(
            plan(&format!("view.ticket:{key}"), &target, &Answers::new(), &env).unwrap(),
            [Step::View(ViewOp::ShowTicket(TicketKey::parse(key).unwrap()))]
        );
    }
    assert!(plan("view.ticket:ABC-999", &target, &Answers::new(), &env).is_err());
    assert!(plan("view.ticket:ABC-134", &target, &Answers::new(), &unjoined).is_err());
    let unrelated = Target::PullRequest { repo: "app".into(), pr: navigation_pr(&desk, "docs/guide", "Update guide") };
    assert!(!menu_ids(&unrelated, &env).iter().any(|id| id.starts_with("view.ticket:")));
}

#[test]
fn every_offered_item_has_a_plan() {
    let mut desk = TestDesk::new();
    desk.add_start_repo();
    desk.config.editors = ["Zed", "Cursor"].map(|name| hj_desk_core::config::Editor { name: name.into(), app: name.into() }).to_vec();
    desk.git("git checkout -q -b feature/ABC-1-a && git checkout -q main && git worktree add -q -b feature/ABC-2-b ../wt-b dev && git tag v1 && echo w > a.txt && git stash push -q");
    let repos = desk.repos();
    let tree = repos[0].worktrees.iter().find(|t| !t.is_main).unwrap().clone();
    let pr = navigation_pr(&desk, "feature/ABC-1-a", "ABC-134 Fix login");
    let items = workitem::build("app", &[], &[], std::slice::from_ref(&pr), &[]);
    let env =
        Env { config: &desk.config, repos: &repos, terminals: &desk.terminals, herdr_spaces: &[], items: &items, statuses: &desk.statuses, use_wt: false };
    let ticket = desk.tickets.ticket(&TicketKey::parse("ABC-134").unwrap()).unwrap();
    let transitions = desk.tickets.transitions(&ticket.key).unwrap();
    let terminal = Terminal {
        address: "t1".into(),
        parent: None,
        agent: Some("claude-code".into()),
        cwd: Some(tree.path.clone()),
        state: "live".into(),
        status: Some("idle".into()),
        turn: None,
        place: None,
        name: None,
        labels: [("hj.url".to_owned(), "https://x.test:1/".to_owned())].into(),
    };
    let targets = vec![
        Target::Ticket { ticket: ticket.clone(), transitions },
        Target::Tickets { tickets: vec![ticket.clone(), ticket] },
        desk.branch("main"),
        desk.branch("feature/ABC-1-a"),
        desk.branch("feature/ABC-2-b"),
        desk.branch("origin/dev"),
        desk.commit("HEAD"),
        desk.commit("dev"),
        Target::Commits { repo: "app".into(), shas: ["def2345".into(), "abc1234".into()].into() },
        Target::Tag { repo: "app".into(), name: "v1".into() },
        Target::Stash { repo: "app".into(), name: "stash@{0}".into() },
        Target::Worktree { repo: "app".into(), tree },
        Target::File { dir: desk.repo.clone(), path: "src/a.txt".into(), staged: Some(Change::Modified), unstaged: Some(Change::Modified) },
        Target::File { dir: desk.repo.clone(), path: "a.txt".into(), staged: None, unstaged: Some(Change::Conflicted) },
        Target::Changes { dir: desk.repo.clone() },
        Target::PullRequests { prs: vec![("app".into(), pr.clone())] },
        Target::PullRequest { repo: "app".into(), pr },
        Target::Agent { terminal: terminal.clone() },
        Target::Server { terminal },
        Target::Repo { repo: "app".into() },
        Target::Remote { repo: "app".into(), name: "origin".into(), url: "git@bitbucket.org:ws/app.git".into() },
        Target::CommitFile { repo: "app".into(), sha: "abc1234".into(), path: "a.txt".into() },
        desk.drop_on(local("feature/ABC-1-a"), local("main")),
        desk.drop_on(local("feature/ABC-1-a"), remote("origin/dev")),
        desk.drop_on(RefTarget::Commit { sha: "abc1234".into() }, local("main")),
        desk.drop_on(local("feature/ABC-1-a"), RefTarget::Commit { sha: "abc1234".into() }),
    ];
    let mut count = 0;
    let mut open_with = 0;
    for target in &targets {
        let items = menu(target, &env);
        assert!(!items.is_empty(), "{target:?} has no menu");
        // Every menu that opens a folder or file offers it the same way: editors and apps in one Open with submenu.
        let opens: Vec<_> =
            items.iter().filter(|item| ["open.editor", "open.default", "open.finder", "open.herdr"].contains(&item.id.split(':').next().unwrap())).collect();
        assert!(opens.iter().all(|item| item.submenu == Some("Open with")), "{target:?} opens outside Open with: {opens:?}");
        if !opens.is_empty() {
            assert_eq!(opens.iter().filter(|item| item.id.starts_with("open.editor:")).count(), 2, "{target:?} lacks an editor");
            open_with += 1;
        }
        for item in items {
            assert!(success_class(&item.id, &[]).is_some(), "{} on {target:?} has no notification class", item.id);
            if item.disabled.is_some() {
                continue;
            }
            let answers: Answers =
                item.form.iter().map(|f| (f.key.to_owned(), if f.initial.is_empty() { "x".to_owned() } else { f.initial.clone() })).collect();
            let steps = plan(&item.id, target, &answers, &env).unwrap_or_else(|err| panic!("{} on {target:?}: {err}", item.id));
            assert!(!steps.is_empty(), "{} plans nothing", item.id);
            assert!(steps.iter().all(|s| !matches!(s, Step::Run(cmd) if cmd.program.is_empty())));
            count += 1;
        }
    }
    assert!(count > 180, "only {count} items");
    assert!(open_with >= 7, "only {open_with} menus open a folder or file");
}

#[test]
fn review_actions_resolve_for_every_scope_and_a_clean_draft_cannot_commit_with_review() {
    use hj_desk_core::{
        action::{ReviewView, ViewOp},
        review::{ScopeKey, Subject},
    };

    let mut desk = TestDesk::new();
    desk.add_start_repo();
    let repos = desk.repos();
    let env = Env { config: &desk.config, repos: &repos, terminals: &[], herdr_spaces: &[], items: &[], statuses: &desk.statuses, use_wt: false };
    let subject = Subject { repo: "app".into(), scope: ScopeKey::Draft(desk.repo.clone()) };
    let clean = Target::ReviewScope { subject: subject.clone(), dirty: false };
    let draft = Target::ReviewScope { subject, dirty: true };
    let pr = desk.forges["app"]
        .create(&hj_desk_core::forge::NewPullRequest {
            title: "Review candidate".into(),
            body: String::new(),
            source: "main".into(),
            target: "dev".into(),
            draft: false,
        })
        .unwrap();
    for target in [&draft, &desk.branch("main"), &desk.commit("HEAD"), &Target::PullRequest { repo: "app".into(), pr }] {
        let start = menu(target, &env).into_iter().find(|item| item.id.starts_with("review.start:")).unwrap();
        assert!(start.disabled.is_none());
        assert!(matches!(
            plan(&start.id, target, &Answers::new(), &env).unwrap().as_slice(),
            [Step::View(ViewOp::Review(ReviewView::Start { commit: false, .. }))]
        ));
    }
    let commit = menu(&clean, &env).into_iter().find(|item| item.id.starts_with("review.commit:")).unwrap();
    assert_eq!(commit.disabled.as_deref(), Some("no uncommitted changes"));
    assert!(plan(&commit.id, &clean, &Answers::new(), &env).is_err());
    assert!(matches!(
        plan(&commit.id, &draft, &Answers::new(), &env).unwrap().as_slice(),
        [Step::View(ViewOp::Review(ReviewView::Start { commit: true, .. }))]
    ));
    let mut no_agent = desk.config.clone();
    no_agent.agents.clear();
    let empty = Env { config: &no_agent, ..env };
    let start = menu(&draft, &empty).into_iter().find(|item| item.id == "review.start").unwrap();
    assert_eq!(start.disabled.as_deref(), Some("no agent command in settings"));
}

#[test]
fn executing_a_ticket_comment_plan_refuses_a_read_only_tracker() {
    let ticket = fixture::ticket("ABC-12", "Guard fixture", "To Do", None);
    let key = ticket.key.clone();
    let fake = Arc::new(fixture::Tickets::new(vec![ticket.clone()]));
    let mut trackers = Trackers::default();
    trackers.connect("lab", ["ABC"], Ok(Arc::new(ReadOnlyTicketProvider::new(fake.clone(), "lab/bugs"))));
    let env = Env { config: &Config::default(), repos: &[], terminals: &[], herdr_spaces: &[], items: &[], statuses: &BTreeMap::new(), use_wt: false };
    let target = Target::Ticket { ticket, transitions: vec![] };
    let steps = plan("ticket.comment", &target, &Answers::from([("body".into(), "Must not be sent".into())]), &env).unwrap();
    let runner = Recording::default();
    let results = exec::run(&steps, &Services { runner: &runner, tickets: &trackers, forges: &BTreeMap::new() });
    assert!(results.done.is_empty());
    assert_eq!(results.failed.unwrap().1, "Tracker lab/bugs is read-only: cannot add a comment");
    assert!(fake.comments(&key).unwrap().is_empty());
    assert!(runner.lines().is_empty());
}

#[test]
fn action_success_notification_classes() {
    use SuccessClass::{LastingChange, ReadOrOpen, RemoteWrite, SmallLocalStep};
    for (id, class, toast) in [
        ("ticket.transition:in-review", RemoteWrite, true),
        ("tag.delete-remote", RemoteWrite, true),
        ("changes.commit", LastingChange, true),
        ("work.start:app", LastingChange, true),
        ("repo.pull:ff", LastingChange, true),
        ("stash.pop", LastingChange, true),
        ("file.stage", SmallLocalStep, false),
        ("file.unstage", SmallLocalStep, false),
        ("branch.checkout", SmallLocalStep, false),
        ("stash.apply", SmallLocalStep, false),
        ("agent.reply:t42", SmallLocalStep, false),
        ("repo.fetch", ReadOrOpen, false),
        ("herdr.open", ReadOrOpen, false),
        ("copy.path", ReadOrOpen, false),
    ] {
        assert_eq!(success_class(id, &[]), Some(class), "{id}");
        assert_eq!(class.shows_toast(), toast, "{id}");
    }
    assert_eq!(success_class("copy.new", &[]), None);
}

#[test]
fn action_plans_raise_the_notification_class_for_remote_writes() {
    let fixture = WorkspaceMenu::new();
    let env = fixture.env();
    let changes = Target::Changes { dir: fixture.desk.repo.clone() };
    let mut answers = Answers::from([("message".into(), "ABC-1 Wrap lines".into())]);
    let commit = |answers: &Answers| plan("changes.commit", &changes, answers, &env).unwrap();
    assert_eq!(success_class("changes.commit", &commit(&answers)), Some(SuccessClass::LastingChange));
    answers.insert("push".into(), "true".into());
    assert_eq!(success_class("changes.commit", &commit(&answers)), Some(SuccessClass::RemoteWrite));

    let ticket = fixture.ticket();
    let transition = plan("ticket.transition:1", &ticket, &Answers::new(), &env).unwrap();
    assert_eq!(success_class("work.start:app", &transition), Some(SuccessClass::RemoteWrite));
    let forge = Step::Forge { repo: "app".into(), op: hj_desk_core::action::ForgeOp::Approve { id: 1 } };
    assert_eq!(success_class("work.start:app", &[forge]), Some(SuccessClass::RemoteWrite));
}

const WORKSPACE_BRANCH: &str = "feature/ABC-1-mail";

struct WorkspaceMenu {
    desk: TestDesk,
    repos: Vec<RepoEnv>,
}

impl WorkspaceMenu {
    fn new() -> Self {
        let mut desk = TestDesk::new();
        desk.config.repos[0].projects = vec!["ABC".into()];
        desk.config.desks[0].projects[0].key = "ABC".into();
        desk.config.editors = ["Zed", "Cursor"].map(|name| hj_desk_core::config::Editor { name: name.into(), app: name.into() }).to_vec();
        desk.git(&format!("git branch feature/ABC-2-unchecked && git worktree add -q -b {WORKSPACE_BRANCH} ../mail dev"));
        let repos = desk.repos();
        let mail = repos[0].dir_of(WORKSPACE_BRANCH).unwrap();
        desk.terminals = hj_desk_core::herdr::parse_terminals(r#"[{"address":"t42","agent":"pi","state":"live","status":"blocked"}]"#).unwrap();
        desk.terminals[0].cwd = Some(mail.to_owned());
        let branches = git::branches(&System, &desk.repo).unwrap();
        desk.items = workitem::build("app", &branches, &repos[0].worktrees, &[], &desk.terminals);
        Self { desk, repos }
    }

    fn env(&self) -> Env<'_> {
        let desk = &self.desk;
        Env {
            config: &desk.config,
            repos: &self.repos,
            terminals: &desk.terminals,
            herdr_spaces: &[],
            items: &desk.items,
            statuses: &desk.statuses,
            use_wt: false,
        }
    }

    fn ticket(&self) -> Target {
        let status = Status { name: "Todo".into(), category: StatusCategory::Todo };
        let ticket =
            serde_json::from_value(serde_json::json!({"key":"ABC-1", "title":"Mail", "status":status, "url":"https://tracker.example/ABC-1"})).unwrap();
        let transitions = vec![hj_desk_core::ticket::Transition { id: "1".into(), name: "Todo".into(), to: status }];
        Target::Ticket { ticket, transitions }
    }
}

fn menu_agent(address: &str, parent: Option<&str>) -> serde_json::Value {
    serde_json::json!({"address": address, "parent": parent, "agent": "pi", "state": "live", "status": "idle"})
}

fn ticket_menu_with_agents(fixture: &mut WorkspaceMenu, terminals: Vec<serde_json::Value>) -> Vec<hj_desk_core::action::MenuItem> {
    let dir = fixture.repos[0].dir_of(WORKSPACE_BRANCH).unwrap();
    fixture.desk.terminals = serde_json::from_value(serde_json::Value::Array(terminals)).unwrap();
    for terminal in &mut fixture.desk.terminals {
        terminal.cwd.get_or_insert_with(|| dir.to_owned());
    }
    workitem::link_terminals(&mut fixture.desk.items, &fixture.desk.terminals);
    menu(&fixture.ticket(), &fixture.env())
}

fn agent_menu_targets(items: &[hj_desk_core::action::MenuItem]) -> (Vec<&str>, Vec<&str>) {
    let for_action = |prefix| items.iter().filter_map(|item| item.id.strip_prefix(prefix)).collect();
    (for_action("agent.focus:"), for_action("agent.ask:"))
}

#[test]
fn ticket_menu_parent_hides_workers_and_keeps_branch_and_worktree_menus() {
    let mut fixture = WorkspaceMenu::new();
    let items =
        ticket_menu_with_agents(&mut fixture, vec![menu_agent("worker-1", Some("root")), menu_agent("root", None), menu_agent("worker-2", Some("root"))]);
    assert_eq!(agent_menu_targets(&items), (vec!["root"], vec!["root"]));
    assert_eq!(items.iter().find(|item| item.id == "agent.focus:root").unwrap().label, "Go to agent (pi, idle)");
    assert_eq!(items.iter().find(|item| item.id == "agent.ask:root").unwrap().label, "Ask agent…");

    let tree = fixture.repos[0].worktrees.iter().find(|tree| tree.branch.as_deref() == Some(WORKSPACE_BRANCH)).unwrap().clone();
    for target in [fixture.desk.branch(WORKSPACE_BRANCH), Target::Worktree { repo: "app".into(), tree }] {
        let all = vec!["worker-1", "root", "worker-2"];
        assert_eq!(agent_menu_targets(&menu(&target, &fixture.env())), (all.clone(), all));
    }
}

#[test]
fn ticket_menu_leaves_team_members_to_the_agent_that_leads_them_and_never_repeats_an_item() {
    let member = |address: &str, role: &str| {
        let mut agent = menu_agent(address, None);
        agent["labels"] = serde_json::json!({"hc.team.run": "r1", "hc.team.role": role});
        agent
    };
    let team = || vec![member("investigator", "investigator"), member("fixer", "fixer"), member("verifier", "verifier")];
    let mut fixture = WorkspaceMenu::new();
    let mut terminals = team();
    terminals.push(menu_agent("lead", None));
    let items = ticket_menu_with_agents(&mut fixture, terminals);
    assert_eq!(agent_menu_targets(&items), (vec!["lead"], vec!["lead"]), "members started without a parent link still work for the lead");

    // With no agent outside the team, the members are the ones at work; each is named once, inside one submenu per action.
    let items = ticket_menu_with_agents(&mut fixture, team());
    assert_eq!(agent_menu_targets(&items), (vec!["investigator", "fixer", "verifier"], vec!["investigator", "fixer", "verifier"]));
    for prefix in ["agent.focus:", "agent.ask:"] {
        let group: Vec<_> = items.iter().filter(|item| item.id.starts_with(prefix)).collect();
        assert!(group.windows(2).all(|pair| pair[0].submenu == pair[1].submenu && pair[0].submenu.is_some()), "{group:?}");
        let mut labels: Vec<_> = group.iter().map(|item| item.label.as_str()).collect();
        labels.dedup();
        assert_eq!(labels.len(), 3, "{labels:?}");
    }
    assert_eq!(items.iter().find(|item| item.id == "agent.ask:fixer").unwrap().label, "pi (fixer)…");
}

#[test]
fn ticket_menu_parent_deduplicates_in_first_seen_order() {
    let mut fixture = WorkspaceMenu::new();
    let items = ticket_menu_with_agents(
        &mut fixture,
        vec![
            menu_agent("child-b", Some("root-b")),
            menu_agent("root-a", None),
            menu_agent("child-a", Some("root-a")),
            menu_agent("root-b", None),
            menu_agent("other-b", Some("root-b")),
        ],
    );
    assert_eq!(agent_menu_targets(&items), (vec!["root-b", "root-a"], vec!["root-b", "root-a"]));

    // Legacy listings have no parent addresses. A repeated terminal still gets one entry.
    let items = ticket_menu_with_agents(&mut fixture, vec![menu_agent("legacy-b", None), menu_agent("legacy-a", None), menu_agent("legacy-b", None)]);
    assert_eq!(agent_menu_targets(&items), (vec!["legacy-b", "legacy-a"], vec!["legacy-b", "legacy-a"]));
}

#[test]
fn ticket_menu_parent_follows_multiple_hops_outside_the_worktree() {
    let mut fixture = WorkspaceMenu::new();
    let outside = fixture.desk.repo.with_file_name("outside");
    let mut root = menu_agent("root", None);
    root["cwd"] = serde_json::json!(outside);
    let mut child = menu_agent("child", Some(" root "));
    child["cwd"] = serde_json::json!(outside);
    let items = ticket_menu_with_agents(&mut fixture, vec![menu_agent("grandchild", Some("child")), child, root]);
    let env = fixture.env();
    assert_eq!(env.items.iter().flat_map(|item| item.agents.iter().map(|agent| agent.address.as_str())).collect::<Vec<_>>(), ["grandchild"]);
    assert_eq!(agent_menu_targets(&items), (vec!["root"], vec!["root"]));

    let answers = [("text".into(), "fixture".into())].into();
    let steps = plan("agent.ask:root", &fixture.ticket(), &answers, &env).unwrap();
    let [Step::Run(command)] = steps.as_slice() else { panic!("expected one send command") };
    assert_eq!(command.argv(), ["hc", "send", "--", "root", "fixture"]);
}

#[test]
fn ticket_menu_parent_omits_cycles_and_orphans_but_keeps_an_agent_under_a_shell() {
    let mut fixture = WorkspaceMenu::new();
    let shell = serde_json::json!({"address":"shell","agent":"fish","state":"live"});
    let items = ticket_menu_with_agents(
        &mut fixture,
        vec![
            menu_agent("self", Some("self")),
            menu_agent("a", Some("b")),
            menu_agent("b", Some("a")),
            menu_agent("orphan", Some("missing")),
            menu_agent("under-shell", Some("shell")),
            menu_agent("blank-parent", Some("  ")),
            shell,
        ],
    );
    assert_eq!(agent_menu_targets(&items), (vec!["under-shell", "blank-parent"], vec!["under-shell", "blank-parent"]));
}

#[test]
fn ticket_menu_parent_omits_non_live_ancestors_before_classifying_them_as_agents_or_shells() {
    let mut fixture = WorkspaceMenu::new();
    for (state, status) in [("lost", Some("idle")), ("lost", None), ("finished", Some("idle"))] {
        for parent in [None, Some("live-root")] {
            let mut unavailable = menu_agent("unavailable", parent);
            unavailable["state"] = serde_json::json!(state);
            unavailable["status"] = serde_json::json!(status);
            unavailable["cwd"] = serde_json::json!(fixture.desk.repo.with_file_name("outside"));
            let mut live_root = menu_agent("live-root", None);
            live_root["cwd"] = unavailable["cwd"].clone();
            let items =
                ticket_menu_with_agents(&mut fixture, vec![menu_agent("child", Some("unavailable")), unavailable, live_root, menu_agent("direct", None)]);
            assert_eq!(agent_menu_targets(&items), (vec!["direct"], vec!["direct"]), "{state}, {status:?}, {parent:?}");
        }
    }
}

#[test]
fn ticket_menu_parent_omits_a_non_live_direct_root_without_parent_lookups() {
    let mut fixture = WorkspaceMenu::new();
    let mut lost = menu_agent("lost", None);
    lost["state"] = serde_json::json!("lost");
    let items = ticket_menu_with_agents(&mut fixture, vec![lost, menu_agent("live", None)]);
    assert_eq!(agent_menu_targets(&items), (vec!["live"], vec!["live"]));
}

#[test]
fn existing_branch_fields_carry_their_repository_and_scope() {
    let mut fixture = WorkspaceMenu::new();
    let branch = fixture.desk.branch(WORKSPACE_BRANCH);
    let branch_menu = menu(&branch, &fixture.env());
    let kind = |repo: &str, scope| FieldKind::Branch { repo: repo.into(), scope };
    let field = |id: &str, key: &str| branch_menu.iter().find(|item| item.id == id).unwrap().form.iter().find(|field| field.key == key).unwrap().kind.clone();
    assert_eq!(field("branch.set-upstream", "upstream"), kind("app", BranchScope::Remote));
    assert_eq!(field("pr.start", "target"), kind("app", BranchScope::All));
    assert_eq!(field("branch.create-here", "name"), FieldKind::Text);

    // Give this Ticket no existing Work Item, so every mapped Repository can choose a base.
    fixture.desk.items.clear();
    let ticket = fixture.ticket();
    let start_menu = menu(&ticket, &fixture.env());
    let start = start_menu.iter().find(|item| item.id == "work.start:app").unwrap();
    assert_eq!(start.form.iter().find(|field| field.key == "base").unwrap().kind, kind("app", BranchScope::All));
    assert_eq!(start.form.iter().find(|field| field.key == "branch").unwrap().kind, FieldKind::Text);

    fixture.desk.add_start_repo();
    fixture.repos = fixture.desk.repos();
    let multi_menu = menu(&ticket, &fixture.env());
    let multi = multi_menu.iter().find(|item| item.id == "work.start").unwrap();
    for repo in ["app", "api"] {
        let field = multi.form.iter().find(|field| field.key == format!("base:{repo}")).unwrap();
        assert_eq!(field.kind, kind(repo, BranchScope::All));
    }
}

#[test]
fn branch_actions_follow_the_configured_checkout_not_the_main_worktree() {
    let mut fixture = WorkspaceMenu::new();
    let linked = fixture.repos[0].dir_of(WORKSPACE_BRANCH).unwrap().to_owned();
    fixture.repos[0].path = linked.clone();
    sh(&linked, "git commit -qm linked --allow-empty");
    fixture.repos[0].worktrees = git::worktrees(&System, &linked).unwrap();
    let target = fixture.desk.branch("main");
    let actions = menu(&target, &fixture.env());
    let merge = actions.iter().find(|action| action.id == "branch.merge-into-head").expect("main is not checked out here");
    assert_eq!(merge.label, format!("Merge main into {WORKSPACE_BRANCH}"));
    assert!(!menu(&fixture.desk.branch(WORKSPACE_BRANCH), &fixture.env()).iter().any(|action| action.id == "branch.merge-into-head"));

    let picks = Target::Commits { repo: "app".into(), shas: [sh(&linked, "git rev-parse HEAD"), "abc1234".into()].into() };
    let picks_menu = menu(&picks, &fixture.env());
    let pick = picks_menu.iter().find(|item| item.id == "commits.cherry-pick").unwrap();
    assert_eq!(pick.disabled.as_deref(), Some("the selection includes HEAD"));

    sh(&linked, "git switch -q --detach");
    fixture.repos[0].worktrees = git::worktrees(&System, &linked).unwrap();
    assert_eq!(fixture.repos[0].head(), None);
    assert!(!menu(&fixture.desk.branch("dev"), &fixture.env()).iter().any(|action| action.id == "branch.merge-into-head"));
}

#[test]
fn branch_and_worktree_actions_protect_both_the_configured_and_main_checkouts() {
    let mut fixture = WorkspaceMenu::new();
    fixture.repos[0].path = fixture.repos[0].dir_of(WORKSPACE_BRANCH).unwrap().to_owned();
    let env = fixture.env();
    for tree in &fixture.repos[0].worktrees {
        let target = Target::Worktree { repo: "app".into(), tree: tree.clone() };
        let items = menu(&target, &env);
        for action in ["worktree.remove", "worktree.remove-branch", "worktree.remove-branch-remote"] {
            assert!(!items.iter().any(|item| item.id == action && item.disabled.is_none()), "{action} at {:?}", tree.path);
            assert!(plan(action, &target, &Answers::new(), &env).is_err());
        }
        let branch = fixture.desk.branch(tree.branch.as_deref().unwrap());
        assert!(!menu(&branch, &env).iter().any(|item| item.id == "worktree.remove"));
        assert!(plan("worktree.remove", &branch, &Answers::new(), &env).is_err());
    }
}

#[test]
fn an_editor_comparison_exports_only_the_reviewed_commits_and_never_the_checkout() {
    let mut fixture = WorkspaceMenu::new();
    let desk = &fixture.desk;
    desk.git("mkdir 'my src' && echo original > 'my src/a[1].txt' && echo gone > removed.txt && git add . && git commit -qm base");
    let base = desk.git("git rev-parse HEAD");
    desk.git("echo edited > 'my src/a[1].txt' && git rm -q removed.txt && echo new > added.txt && ln -s ../outside link && git add . && git commit -qm next");
    let head = desk.git("git rev-parse HEAD");
    desk.git("echo staged > added.txt && git add added.txt && echo local > 'my src/a[1].txt' && echo ignore > untracked");
    fixture.repos = desk.repos();
    let target = desk.commit(&base);
    let env = fixture.env();
    let items = menu(&target, &env);
    assert!(items.iter().any(|i| i.id == "commit.diff-editor" && i.label == "Compare with HEAD in Zed" && i.submenu.is_none()));
    assert!(!menu(&desk.commit("HEAD"), &env).iter().any(|i| i.id == "commit.diff-editor"));
    let steps = plan("commit.diff-editor", &target, &Answers::new(), &env).unwrap();
    let [Step::View(ViewOp::EditorDiff(diff))] = steps.as_slice() else { panic!("editor action") };
    assert_eq!((&diff.old, &diff.new), (&base, &head));
    let git_state = || desk.git("git status --short && git diff && git diff --cached && git rev-parse HEAD");
    let before = git_state();
    let folder = diff.open(&desk.runner).unwrap();
    let cmd = desk.runner.seen.lock().unwrap().last().unwrap().clone();
    let [flag, left, right] = cmd.args.as_slice() else { panic!("{cmd:?}") };
    assert_eq!(flag, "--diff");
    let (left, right) = (Path::new(left), Path::new(right));
    let project = folder.path().join(format!("{} → {}", &base[..8], &head[..8]));
    assert_eq!(cmd.cwd.as_deref(), Some(project.as_path()), "Zed must not open the launch directory (often /)");
    assert_eq!(left.parent(), Some(project.as_path()));
    assert_eq!(right.parent(), Some(project.as_path()));
    let read = |p: &Path, name: &str| std::fs::read_to_string(p.join(name)).unwrap();
    assert_eq!(read(left, "my src/a[1].txt"), "original\n");
    assert_eq!(read(right, "my src/a[1].txt"), "edited\n");
    assert_eq!(read(left, "removed.txt"), "gone\n");
    assert!(!left.join("added.txt").exists() && !right.join("removed.txt").exists());
    assert_eq!(read(right, "added.txt"), "new\n");
    assert!(!right.join("untracked").exists() && !right.join("a.txt").exists());
    assert!(!right.join("link").is_symlink());
    assert_eq!(read(right, "link"), "../outside");
    assert!(right.join("added.txt").metadata().unwrap().permissions().readonly());
    assert_eq!(before, git_state());
    drop(folder);
    assert!(!left.exists() && !right.exists());
    let mut reversed = diff.clone();
    std::mem::swap(&mut reversed.old, &mut reversed.new);
    reversed.file = Some("my src/a[1].txt".into());
    let _dir = reversed.open(&desk.runner).unwrap();
    let cmd = desk.runner.seen.lock().unwrap().last().unwrap().clone();
    let left = Path::new(&cmd.args[1]);
    assert_eq!(read(left, "my src/a[1].txt"), "edited\n");
    assert!(!left.join("added.txt").exists());
    reversed.editor = env.config.editors[1].clone();
    let _dir = reversed.open(&desk.runner).unwrap();
    let cmd = desk.runner.seen.lock().unwrap().last().unwrap().clone();
    assert_eq!(cmd.program, "open");
    assert_eq!(&cmd.args[..2], ["-a", "Cursor"]);
    let patch = std::fs::read_to_string(&cmd.args[2]).unwrap();
    assert!(patch.contains("-edited\n+original") && !patch.contains("added.txt"));
}

#[test]
fn branch_diff_compares_committed_tips_in_order_without_touching_the_checkout() {
    use hj_desk_core::diff::{self, Rev};

    let mut fixture = WorkspaceMenu::new();
    let desk = &fixture.desk;
    desk.git(
        "git switch -q dev
         echo incoming > incoming.txt && git add . && git commit -qm incoming
         git update-ref refs/remotes/origin/dev HEAD
         git switch -q main
         echo local > local.txt && git add . && git commit -qm local
         git tag dev
         echo staged > staged.txt && git add staged.txt
         echo unstaged > a.txt && echo other > untracked.txt",
    );
    fixture.repos = desk.repos();
    let env = fixture.env();
    let state = || desk.git("git symbolic-ref HEAD && git rev-parse HEAD && git status --porcelain && git diff --cached && git diff");
    let before = state();
    let head = desk.git("git rev-parse HEAD");
    let chosen = desk.git("git rev-parse refs/heads/dev");
    for name in ["dev", "origin/dev"] {
        let target = desk.branch(name);
        let items = menu(&target, &env);
        let mut git = items.iter().filter(|item| item.title == Some("Git"));
        let compare = git.next().unwrap();
        assert_eq!(compare.id, "branch.diff-head");
        assert_eq!(git.next().unwrap().id, "branch.diff-wip");
        assert!(compare.disabled.is_none());
        let steps = plan(&compare.id, &target, &Answers::new(), &env).unwrap();
        assert_eq!(success_class(&compare.id, &steps), Some(SuccessClass::ReadOrOpen));
        let [Step::View(ViewOp::Diff { scope, file: None })] = steps.as_slice() else { panic!("expected a read-only diff") };
        let diff = diff::changes(&System, &desk.repo, scope).unwrap();
        assert_eq!(diff.old, Rev::Sha(head.clone()));
        assert_eq!(diff.new, Rev::Sha(chosen.clone()));
        let files = diff.files.iter().map(|f| (f.path.as_str(), f.change)).collect::<Vec<_>>();
        assert_eq!(files, [("incoming.txt", Change::Added), ("local.txt", Change::Deleted)]);
    }
    assert_eq!(state(), before);
    let current = desk.branch("main");
    assert!(!menu(&current, &env).iter().any(|item| item.id == "branch.diff-head" && item.disabled.is_none()));
    assert!(plan("branch.diff-head", &current, &Answers::new(), &env).is_err());
}

#[test]
fn branch_menu_links_each_ticket_once() {
    use hj_desk_core::config::{DeskTracker, Tracker};

    let mut fixture = WorkspaceMenu::new();
    let desk = &mut fixture.desk.config.desks[0];
    desk.trackers.push(DeskTracker::new("jira", Tracker::jira("acme.atlassian.net", "")));
    desk.projects[0].tracker = "jira".into();
    let items = menu(&fixture.desk.branch(WORKSPACE_BRANCH), &fixture.env());
    assert_eq!(items.iter().filter(|item| item.id == "open.url:https://acme.atlassian.net/browse/ABC-1").count(), 1);
}

#[test]
fn a_branch_menu_opens_with_agent_and_workspace() {
    let fixture = WorkspaceMenu::new();
    let target = fixture.desk.branch(WORKSPACE_BRANCH);
    let items = menu(&target, &fixture.env());
    assert_eq!(items.first().unwrap().title, Some("Agent & Workspace"));
    let workspace: Vec<_> = items.iter().take_while(|item| item.title == Some("Agent & Workspace")).collect();
    assert_eq!(
        workspace.iter().map(|item| item.id.split(':').next().unwrap()).collect::<Vec<_>>(),
        [
            "agent.focus",
            "agent.ask",
            "work.start-agent",
            "git.agent",
            "server.start",
            "pr.start",
            "herdr.open",
            "open.editor",
            "open.editor",
            "open.herdr",
            "open.finder",
            "copy.name",
            "review.start"
        ]
    );
    assert_eq!(workspace[0].label, "Go to agent (pi, blocked)");
    assert_eq!(workspace[1].disabled.as_deref(), Some("blocked: reply in Herdr"));
    assert_eq!((&workspace[2].label[..], workspace[3].label.as_str()), ("Start with Agent…", "Git with Agent…"));
    let open_with: Vec<_> = workspace[7..11].iter().map(|item| (item.label.as_str(), item.submenu)).collect();
    assert_eq!(
        open_with,
        [
            ("Open in Zed", Some("Open with")),
            ("Open in Cursor", Some("Open with")),
            ("Open terminal in Herdr", Some("Open with")),
            ("Reveal in Finder", Some("Open with"))
        ]
    );
    let mut titles: Vec<_> = items.iter().filter_map(|item| item.title).collect();
    titles.dedup();
    assert_eq!(titles, ["Agent & Workspace", "Git", "Destructive"]);
}

#[test]
fn ref_menus_group_variants_but_leave_frequent_and_single_actions_direct() {
    let fixture = WorkspaceMenu::new();
    let env = fixture.env();
    let desk = &fixture.desk;
    let tree = fixture.repos[0].worktrees.iter().find(|tree| !tree.is_main).unwrap().clone();
    let cases = [
        (desk.branch(WORKSPACE_BRANCH), "branch.diff-head branch.diff-wip branch.checkout branch.pull branch.push copy.name server.start"),
        (desk.branch("origin/dev"), "branch.diff-head branch.diff-wip branch.checkout copy.name branch.delete-remote branch.open-forge"),
        (desk.commit("dev"), "diff.open commit.diff-wip commit.checkout commit.cherry-pick copy.sha commit.open-forge"),
        (Target::Tag { repo: "app".into(), name: "v1".into() }, "tag.checkout tag.push copy.name"),
        (Target::Worktree { repo: "app".into(), tree }, "copy.name copy.path worktree.lock"),
    ];
    for (target, direct) in cases {
        let items = menu(&target, &env);
        let mut ids = std::collections::HashSet::new();
        let mut groups = BTreeMap::new();
        for (pos, item) in items.iter().enumerate() {
            assert!(ids.insert(&item.id), "duplicate action {}", item.id);
            if let Some(title) = item.submenu {
                let (section, next, count) = groups.entry(title).or_insert((item.section, pos, 0));
                assert_eq!((*section, *next), (item.section, pos), "{title} must form a single contiguous submenu");
                *next += 1;
                *count += 1;
            }
        }
        for id in direct.split_whitespace() {
            assert!(items.iter().any(|item| item.id == id && item.submenu.is_none()), "{id} should be direct on {target:?}");
        }
        assert!(groups.values().all(|(_, _, count)| *count > 1), "{groups:?}");
        let group = |title| items.iter().filter(|item| item.submenu == Some(title)).map(|item| item.id.as_str()).collect::<Vec<_>>();
        match target {
            Target::Branch { kind, .. } => {
                assert_eq!(group("Create here"), ["branch.create-here", "tag.create-here"]);
                assert_eq!(group("Merge & rebase"), ["branch.merge-into-head", "branch.rebase-head-onto", "branch.rebase-head-interactive", "branch.ff-head"]);
                assert_eq!(group("Graph"), ["view.hide", "view.solo"]);
                if kind == RefKind::Local {
                    assert_eq!(group("Copy"), ["copy.sha", "copy.link", "copy.path"]);
                    assert_eq!(group("Links"), ["branch.open-forge", "ticket.unavailable:ABC-1"]);
                    assert_eq!(group("Branch settings"), ["branch.set-upstream", "branch.rename"]);
                    assert_eq!(group("Delete branch"), ["branch.delete", "branch.delete-force"]);
                }
            }
            Target::Commit { .. } => {
                assert_eq!(group("Create here"), ["branch.create-here", "tag.create-here", "commit.worktree"]);
                assert_eq!(group("Copy"), ["copy.subject", "copy.link"]);
            }
            Target::Tag { .. } => {
                assert_eq!(group("Create here"), ["branch.create-here", "commit.worktree"]);
                assert_eq!(group("Merge & rebase"), ["branch.merge-into-head", "branch.rebase-head-onto", "branch.ff-head"]);
                assert_eq!(group("Graph"), ["view.hide", "view.solo"]);
                assert_eq!(group("Delete tag"), ["tag.delete", "tag.delete-remote"]);
            }
            Target::Worktree { .. } => assert_eq!(group("Remove worktree"), ["worktree.remove", "worktree.remove-branch", "worktree.remove-branch-remote"]),
            _ => unreachable!(),
        }
    }
}

#[test]
fn only_the_nested_work_item_offers_its_agent() {
    let mut fixture = WorkspaceMenu::new();
    const CHILD: &str = "feature/ABC-3-nested";
    fixture.desk.git(&format!("git worktree add -q -b {CHILD} nested dev"));
    fixture.repos = fixture.desk.repos();
    let trees = &fixture.repos[0].worktrees;
    let parent = trees.iter().find(|tree| tree.is_main).unwrap().clone();
    let child = trees.iter().find(|tree| tree.branch.as_deref() == Some(CHILD)).unwrap().clone();
    assert!(child.path.starts_with(&parent.path));
    fixture.desk.terminals[0].cwd = Some(child.path.join("src"));
    let branches = git::branches(&System, &fixture.desk.repo).unwrap();
    fixture.desk.items = workitem::build("app", &branches, trees, &[], &fixture.desk.terminals);
    let env = fixture.env();
    for (branch, tree, owned) in [("main", parent, false), (CHILD, child, true)] {
        for target in [fixture.desk.branch(branch), Target::Worktree { repo: "app".into(), tree }] {
            let items = menu(&target, &env);
            for id in ["agent.focus:t42", "agent.ask:t42"] {
                assert_eq!(items.iter().any(|item| item.id == id), owned, "{target:?}: {id}");
            }
        }
    }
}

#[test]
fn a_ticket_menu_opens_with_agent_and_workspace() {
    let fixture = WorkspaceMenu::new();
    let items = menu(&fixture.ticket(), &fixture.env());
    assert_eq!((items[0].title, items[0].id.as_str()), (Some("Agent & Workspace"), "agent.focus:t42"));
    let mut titles: Vec<_> = items.iter().filter_map(|item| item.title).collect();
    titles.dedup();
    assert_eq!(titles, ["Agent & Workspace", "Ticket", "Open and copy"]);
    assert!(items.iter().all(|item| item.confirm.is_none()));
}

#[test]
fn branches_and_worktrees_share_the_agent_launch_group_and_tickets_do_not_offer_it() {
    let fixture = WorkspaceMenu::new();
    let env = fixture.env();
    let tree = fixture.repos[0].worktrees.iter().find(|tree| !tree.is_main).unwrap().clone();
    let launch = |items: &[MenuItem]| {
        items.iter().filter(|item| [START_WITH_AGENT, GIT_AGENT].contains(&item.id.split(':').next().unwrap())).cloned().collect::<Vec<_>>()
    };
    let branch = fixture.desk.branch(WORKSPACE_BRANCH);
    let worktree = Target::Worktree { repo: "app".into(), tree };
    let groups = [&branch, &worktree].map(|target| launch(&menu(target, &env)));
    assert_eq!(groups[0], groups[1], "one group, offered the same way on both");
    assert_eq!(
        groups[0].iter().map(|item| (item.id.as_str(), item.label.as_str())).collect::<Vec<_>>(),
        [(START_WITH_AGENT, "Start with Agent…"), ("git.agent:claude", "Git with Agent…")]
    );
    for target in [&branch, &worktree] {
        let items = menu(target, &env);
        assert!(!items.iter().any(|item| item.id.starts_with("herdr.start") || item.label == "Start in Herdr"), "{target:?} still offers Start in Herdr");
        let start = plan(START_WITH_AGENT, target, &Answers::new(), &env).unwrap();
        let [Step::View(ViewOp::StartWithAgent(start))] = start.as_slice() else { panic!("{start:?}") };
        assert_eq!((start.repo.as_str(), start.branch.as_str(), start.from.as_deref()), ("app", WORKSPACE_BRANCH, None));
        let git = plan("git.agent:claude", target, &Answers::from([("request".into(), "Squash the fixups".into())]), &env).unwrap();
        assert!(matches!(git.as_slice(), [Step::GitAgent(agent)] if agent.item.branch == WORKSPACE_BRANCH && agent.agent.name == "claude"));
    }

    let remote = fixture.desk.branch("origin/dev");
    let start = plan(START_WITH_AGENT, &remote, &Answers::new(), &env).unwrap();
    let [Step::View(ViewOp::StartWithAgent(start))] = start.as_slice() else { panic!("{start:?}") };
    assert_eq!((start.branch.as_str(), start.from.as_deref()), ("dev", None), "a remote branch with a local twin starts on the local one");

    let ticket = fixture.ticket();
    let unlinked = Env { items: &[], ..fixture.env() };
    for (state, env) in [("linked", &env), ("unlinked", &unlinked)] {
        let items = menu(&ticket, env);
        assert!(items.iter().any(|item| item.id == "work.start:app"), "{state} Ticket retains Start work");
        assert!(launch(&items).is_empty(), "{state} Ticket offers the branch agent group");
    }
}

#[test]
fn a_ticket_with_one_work_item_offers_and_plans_its_workspace_items() {
    let mut fixture = WorkspaceMenu::new();
    let target = fixture.ticket();
    let branch = fixture.desk.branch(WORKSPACE_BRANCH);
    let env = fixture.env();
    let items = menu(&target, &env);
    for id in ["open.editor:Zed", "open.editor:Cursor", "server.start", "pr.start"] {
        let item = items.iter().find(|item| item.id.split_once(":[").is_some_and(|(unbound, _)| unbound == id)).expect(id);
        let answers = item.form.iter().map(|field| (field.key.clone(), field.initial.clone())).collect();
        assert_eq!(plan(&item.id, &target, &answers, &env).unwrap(), plan(id, &branch, &answers, &env).unwrap(), "{}", item.id);
    }
    let extra = fixture.desk.items.iter().find(|item| item.branch == "feature/ABC-2-unchecked").unwrap();
    let Target::Ticket { ticket, .. } = &target else { unreachable!() };
    fixture.desk.items.push(WorkItem { tickets: vec![ticket.key.clone()], ..extra.clone() });
    let items = menu(&target, &fixture.env());
    assert!(items.iter().any(|item| item.id.starts_with("work.checkout:")));
    assert!(!items.iter().any(|item| item.id.starts_with("open.editor:") || item.id.starts_with("pr.start") || item.id.starts_with("server.start")));
}

#[test]
fn pr_title_prefers_the_ticket_that_opened_the_bound_action() {
    let mut fixture = WorkspaceMenu::new();
    let first = TicketKey::parse("ABC-1").unwrap();
    let clicked = fixture::ticket("ABC-2", "Use signed reset links", "Todo", None);
    let item = fixture.desk.items.iter_mut().find(|item| item.branch == WORKSPACE_BRANCH).unwrap();
    item.tickets = vec![first.clone(), clicked.key.clone()];
    let action = format!("pr.start:{}", serde_json::json!(["app", WORKSPACE_BRANCH]));
    let target = Target::Ticket { ticket: clicked.clone(), transitions: vec![] };
    let env = fixture.env();
    let title = hj_desk_core::action::PrTitle::for_action(&action, &target, &env).unwrap();
    assert_eq!(
        title.ticket_title(|key| if *key == first {
            Some("Add mail templates")
        } else if *key == clicked.key {
            Some(&clicked.title)
        } else {
            None
        }),
        Some("ABC-2 Use signed reset links".into()),
    );
}

#[test]
fn only_items_that_confirm_sit_in_the_last_section() {
    let fixture = WorkspaceMenu::new();
    for name in ["main", "feature/ABC-2-unchecked", "origin/dev", WORKSPACE_BRANCH] {
        let items = menu(&fixture.desk.branch(name), &fixture.env());
        let last = items.last().unwrap().section;
        assert_eq!(items.last().unwrap().title, Some("Destructive"));
        assert!(items.iter().all(|item| (item.section == last) == item.confirm.is_some()), "{name}");
    }
    let tree = fixture.repos[0].worktrees.iter().find(|tree| !tree.is_main).unwrap().clone();
    let items = menu(&Target::Worktree { repo: "app".into(), tree }, &fixture.env());
    assert!(items.iter().all(|item| (item.title == Some("Destructive")) == item.confirm.is_some()));
}

#[test]
fn the_new_order_keeps_every_item() {
    let fixture = WorkspaceMenu::new();
    let desk = &fixture.desk;
    let env = fixture.env();
    let tree = fixture.repos[0].worktrees.iter().find(|tree| !tree.is_main).unwrap().clone();
    let terminal = desk.terminals[0].clone();
    // Baseline action names, collected before the menu reorder, for every affected target shape.
    let branch = "branch.apply-patch branch.checkout branch.create-here branch.diff-head branch.diff-wip branch.open-forge copy.link copy.name copy.sha git.agent pr.start tag.create-here view.hide view.solo work.start-agent";
    let local = "branch.delete branch.delete-force branch.pull branch.push branch.push-force branch.rename branch.set-upstream";
    let against_head = "branch.ff-head branch.merge-into-head branch.rebase-head-interactive branch.rebase-head-onto";
    let folder = "copy.path herdr.open open.editor open.finder open.herdr server.start";
    let frozen = [
        (desk.branch("main"), format!("{branch} {local} {folder} branch.delete-both branch.delete-remote")),
        (desk.branch("feature/ABC-2-unchecked"), format!("{branch} {local} {against_head} worktree.create ticket.unavailable")),
        (desk.branch(WORKSPACE_BRANCH), format!("{branch} {local} {folder} {against_head} worktree.remove agent.focus ticket.unavailable")),
        (desk.branch("origin/dev"), format!("{branch} {against_head} branch.delete-remote")),
        (
            fixture.ticket(),
            "agent.focus herdr.open ticket.assign-me ticket.comment ticket.copy-key ticket.copy-link ticket.open ticket.transition work.start".into(),
        ),
        (
            Target::Worktree { repo: "app".into(), tree },
            format!(
                "{folder} copy.name git.agent work.start-agent agent.focus worktree.lock worktree.prune worktree.remove worktree.remove-branch worktree.remove-branch-remote"
            ),
        ),
        (Target::Agent { terminal }, "agent.focus agent.interrupt agent.kill agent.send copy.address herdr.open agent.reply".into()),
    ];
    for (target, ids) in frozen {
        let items = menu(&target, &env);
        let missing: Vec<_> = ids.split_whitespace().filter(|id| !items.iter().any(|item| item.id.split(':').next() == Some(*id))).collect();
        assert!(missing.is_empty(), "{target:?} lost {missing:?}");
    }
}

#[test]
fn ask_and_reply_type_only_into_the_named_terminal() {
    let fixture = WorkspaceMenu::new();
    let env = fixture.env();
    let branch = fixture.desk.branch(WORKSPACE_BRANCH);
    let terminal = fixture.desk.terminals[0].clone();
    let agent = Target::Agent { terminal: terminal.clone() };
    let message = "-continue after reading";
    let answers = [("text".into(), message.into())].into();
    assert!(plan("agent.ask:t42", &branch, &answers, &env).is_err());
    assert!(plan("agent.reply:other", &agent, &answers, &env).is_err());
    let [reply] = plan("agent.reply:t42", &agent, &answers, &env).unwrap().try_into().expect("one step");
    let Step::Run(ref cmd) = reply else { panic!("expected hc send") };
    assert!(cmd.is_private());
    assert_eq!(exec::phase(&reply), "Sending message");
    assert_eq!(cmd.argv(), ["hc", "send", "--force", "--", "t42", message]);
    let tickets = Trackers::default();
    let report = exec::run(&[reply], &Services { runner: &fixture.desk.runner, tickets: &tickets, forges: &fixture.desk.forges });
    assert_eq!(report.done, ["reply to t42"]);
    assert_eq!(fixture.desk.runner.seen.lock().unwrap()[0].argv(), ["hc", "send", "--force", "--", "t42", message]);
    assert_eq!(fixture.desk.runner.seen.lock().unwrap().len(), 1);

    let done = Terminal { status: Some("done".into()), ..terminal };
    let unblocked = Env { terminals: std::slice::from_ref(&done), ..env };
    let target = Target::Agent { terminal: done.clone() };
    for (id, target) in [("agent.reply:t42", &target), ("agent.send", &target), ("agent.ask:t42", &branch)] {
        let steps = plan(id, target, &answers, &unblocked).unwrap();
        let [Step::Run(cmd)] = steps.as_slice() else { panic!("{id} should plan one command") };
        assert_eq!(cmd.argv(), ["hc", "send", "--", "t42", message]);
        assert_eq!(exec::describe(&steps[0]).contains(message), !id.starts_with("agent.reply:"));
    }
}

#[test]
fn reply_uses_the_current_terminal_status() {
    let fixture = WorkspaceMenu::new();
    let env = fixture.env();
    let captured = &fixture.desk.terminals[0];
    let target = Target::Agent { terminal: captured.clone() };
    let id = "agent.reply:t42";
    let answers = [("text".into(), "fixture".into())].into();
    assert!(menu(&target, &env).iter().any(|item| item.id == id));

    let working = Terminal { status: Some("working".into()), ..captured.clone() };
    let current = Env { terminals: std::slice::from_ref(&working), ..env };
    assert!(plan(id, &target, &answers, &current).is_err());
    let missing = Env { terminals: &[], ..env };
    assert!(plan(id, &target, &answers, &missing).is_err());

    let done = Terminal { status: Some("done".into()), ..captured.clone() };
    let current = Env { terminals: std::slice::from_ref(&done), ..env };
    let steps = plan(id, &target, &answers, &current).unwrap();
    let [Step::Run(cmd)] = steps.as_slice() else { panic!("expected one reply command") };
    assert_eq!(cmd.argv(), ["hc", "send", "--", "t42", "fixture"]);
}

#[test]
fn undo_and_redo_reverse_the_last_commit_from_the_repository_menu() {
    let desk = TestDesk::new();
    let repo = Target::Repo { repo: "app".into() };
    desk.git("git commit -q --allow-empty -m 'Fix login'");
    let label = |id: &str| {
        let repos = desk.repos();
        let env = Env {
            config: &desk.config,
            repos: &repos,
            terminals: &desk.terminals,
            herdr_spaces: &[],
            items: &desk.items,
            statuses: &desk.statuses,
            use_wt: false,
        };
        menu(&repo, &env).into_iter().find(|item| item.id == id).map(|item| item.label).unwrap()
    };
    assert_eq!(label("repo.undo"), "Undo commit \"Fix login\"");
    let undo::Offer::Ready { plan, .. } = undo::offers(&System, &desk.repo).unwrap().undo else { panic!("expected undo") };
    assert_eq!(exec::phase(&Step::History(plan)), "Updating local history");
    assert_eq!(desk.disabled(&repo, "repo.redo").as_deref(), Some("No recent undo to redo"));
    desk.ok(&repo, "repo.undo", &[]);
    assert_ne!(desk.git("git log -1 --format=%s"), "Fix login");
    assert!(desk.disabled(&repo, "repo.undo").unwrap().contains("Redo puts it back"));
    assert_eq!(label("repo.redo"), "Redo commit \"Fix login\"");
    desk.ok(&repo, "repo.redo", &[]);
    assert_eq!(desk.git("git log -1 --format=%s"), "Fix login");
}

#[test]
fn preset_start_attaches_roles_to_the_repository_herdr_space() {
    let mut desk = TestDesk::new();
    desk.runner.herdr_window = Some((
        serde_json::json!({
            "spaces": [
                { "id": "other-active", "name": "hj-agent-tools", "folder": "/other/hj-agent-tools", "active": true, "tabs": [{ "id": "tb-other", "terminals": [{ "terminal": "t-other" }] }] },
                { "id": "repo-space", "name": "app", "folder": "/stale/folder", "active": false, "tabs": [{ "id": "tb-repo", "terminals": [{ "terminal": "t-live" }] }] }
            ]
        }),
        serde_json::json!({
            "terminals": [
                { "address": "t-other", "cwd": "/other/hj-agent-tools", "state": "live" },
                { "address": "t-live", "cwd": desk.repo, "state": "live" }
            ]
        }),
    ));
    desk.runner.preset_launch = Some(Output {
        code: 0,
        stdout: serde_json::json!({
            "runId": "r-team",
            "roles": [
                { "id": "dev", "address": "t10", "sent": true, "started": true },
                { "id": "reviewer", "address": "t11", "sent": true, "started": true }
            ]
        })
        .to_string(),
        stderr: String::new(),
    });
    let ticket = desk.tickets.ticket(&TicketKey::parse("ABC-134").unwrap()).unwrap();
    let target = Target::Tickets { tickets: vec![ticket.clone()] };
    let input = AutoWorkInput {
        desk: desk.config.desks[0].name.clone(),
        repo: "app".into(),
        mode: WorkMode::Combined,
        create_worktree: true,
        start_server: false,
        base: "main".into(),
        head: Some("main".into()),
        available_presets: vec!["jira-ticket-delivery".into()],
        manual: Some(ExecutionChoice::TeamPreset("jira-ticket-delivery".into())),
        edited_prompts: vec![],
        branch: None,
        summaries: Default::default(),
    };
    let repos = desk.repos();
    let env = Env { config: &desk.config, repos: &repos, terminals: &[], herdr_spaces: &[], items: &[], statuses: &desk.statuses, use_wt: false };
    let answers = Answers::from([("request".into(), serde_json::to_string(&input).unwrap())]);
    let steps = plan(START_AUTO, &target, &answers, &env).unwrap();
    let report = exec::run(&steps, &Services { runner: &desk.runner, tickets: &Trackers::default(), forges: &desk.forges });
    assert!(report.ok(), "{:?}", report.failed);
    assert!(report.warnings.is_empty(), "{:?}", report.warnings);
    let seen = desk.runner.seen.lock().unwrap();
    let expected_branch = desk.config.branch.name(std::slice::from_ref(&ticket.key), &ticket.title);
    for address in ["t10", "t11"] {
        assert!(
            seen.iter().any(|cmd| {
                cmd.argv() == ["hc", "label", "--", address, "herdr.space=repo-space", &format!("hj-desk.branch={expected_branch}"), "hj-desk.tickets=ABC-134"]
            }),
            "missing herdr.space adoption label for {address}: {:?}",
            seen.iter().map(Cmd::argv).collect::<Vec<_>>()
        );
    }
}

#[test]
fn focusing_an_unattached_repo_agent_adopts_it_into_the_repository_space_before_focusing() {
    let mut fixture = WorkspaceMenu::new();
    let worktree_dir = fixture.repos[0].worktrees.iter().find(|tree| tree.branch.as_deref() == Some(WORKSPACE_BRANCH)).unwrap().path.clone();
    let spaces = herdr::parse_spaces(
        &serde_json::json!({
            "spaces": [
                { "id": "other-active", "name": "hj-agent-tools", "folder": "/other/hj-agent-tools", "active": true, "tabs": [{ "id": "tb-other", "terminals": [{ "terminal": "t-other" }] }] },
                { "id": "repo-space", "name": "app", "folder": "/stale/folder", "active": false, "tabs": [{ "id": "tb-repo", "terminals": [{ "terminal": "t-attached" }] }] }
            ]
        })
        .to_string(),
    )
    .unwrap();
    let orphan = Terminal { address: "t-orphan".into(), cwd: Some(worktree_dir.clone()), parent: None, ..fixture.desk.terminals[0].clone() };
    let attached = Terminal { address: "t-attached".into(), cwd: Some(fixture.desk.repo.clone()), parent: None, ..fixture.desk.terminals[0].clone() };
    let sub = Terminal { address: "t-sub".into(), cwd: Some(worktree_dir), parent: Some("t-attached".into()), ..fixture.desk.terminals[0].clone() };
    let outside = Terminal { address: "t-outside".into(), cwd: Some(PathBuf::from("/outside/project")), parent: None, ..fixture.desk.terminals[0].clone() };
    let other = Terminal { address: "t-other".into(), cwd: Some(PathBuf::from("/other/hj-agent-tools")), parent: None, ..fixture.desk.terminals[0].clone() };
    fixture.desk.terminals = vec![orphan.clone(), attached.clone(), sub.clone(), outside.clone(), other];
    let branches = git::branches(&System, &fixture.desk.repo).unwrap();
    let trees = git::worktrees(&System, &fixture.desk.repo).unwrap();
    fixture.desk.items = workitem::build("app", &branches, &trees, &[], &fixture.desk.terminals);
    let env = Env { herdr_spaces: &spaces, ..fixture.env() };
    let target = fixture.ticket();

    let cmds = |id: &str| {
        plan(id, &target, &Answers::new(), &env)
            .unwrap()
            .into_iter()
            .map(|step| match step {
                Step::Run(cmd) => cmd.argv().into_iter().map(str::to_owned).collect::<Vec<_>>(),
                other => panic!("unexpected step {other:?}"),
            })
            .collect::<Vec<_>>()
    };

    assert_eq!(
        cmds("agent.focus:t-orphan"),
        vec![
            vec!["hc", "label", "--", "t-orphan", "herdr.space=repo-space"],
            vec!["herdr-app", "do", "space.select", "--id", "repo-space"],
            vec!["herdr-app", "do", "agent.focus", "--terminal", "t-orphan"],
            vec!["open", "-b", "dev.herdr.app"],
        ]
    );
    assert_eq!(cmds("agent.focus:t-attached"), vec![vec!["herdr-app", "do", "agent.focus", "--terminal", "t-attached"], vec!["open", "-b", "dev.herdr.app"]]);
    assert_eq!(cmds("agent.focus:t-sub"), vec![vec!["herdr-app", "do", "agent.focus", "--terminal", "t-sub"], vec!["open", "-b", "dev.herdr.app"]]);
    assert_eq!(cmds("agent.focus:t-outside"), vec![vec!["herdr-app", "do", "agent.focus", "--terminal", "t-outside"], vec!["open", "-b", "dev.herdr.app"]]);
}

#[test]
fn start_auto_blocks_combined_when_branch_exists_and_allows_branch_mode() {
    let mut desk = TestDesk::new();
    let ticket = desk.tickets.ticket(&TicketKey::parse("ABC-134").unwrap()).unwrap();
    let branch = desk.config.branch.name(std::slice::from_ref(&ticket.key), &ticket.title);
    let tree_dir = desk.root.join("existing-worktree");
    desk.git(&format!("git worktree add -q -b {branch} {} main", tree_dir.display()));
    let agent = Terminal {
        address: "t-existing".into(),
        parent: None,
        agent: Some("pi".into()),
        cwd: Some(tree_dir.clone()),
        state: "live".into(),
        status: Some("idle".into()),
        turn: Some(1),
        place: None,
        name: Some("existing-dev".into()),
        labels: BTreeMap::new(),
    };
    desk.terminals.push(agent);
    let branches = git::branches(&System, &desk.repo).unwrap();
    let trees = git::worktrees(&System, &desk.repo).unwrap();
    desk.items = workitem::build("app", &branches, &trees, &[], &desk.terminals);
    let repos = desk.repos();
    let env =
        Env { config: &desk.config, repos: &repos, terminals: &desk.terminals, herdr_spaces: &[], items: &desk.items, statuses: &desk.statuses, use_wt: false };

    let input = AutoWorkInput {
        desk: desk.config.desks[0].name.clone(),
        repo: "app".into(),
        mode: WorkMode::Combined,
        create_worktree: false,
        start_server: false,
        base: "main".into(),
        head: Some("main".into()),
        available_presets: vec!["jira-ticket-delivery".into()],
        manual: Some(ExecutionChoice::TeamPreset("jira-ticket-delivery".into())),
        edited_prompts: vec![],
        branch: None,
        summaries: Default::default(),
    };
    let preview = plan_auto_work(&env, std::slice::from_ref(&ticket), &input).unwrap();
    let conflict = preview.blocking_existing_branch().expect("existing branch detected");
    assert_eq!(conflict.branch, branch);
    assert!(conflict.has_worktree);
    assert_eq!(conflict.running_agents, 1);
    assert_eq!(conflict.sendable_agent.as_deref(), Some("t-existing"));

    let target = Target::Tickets { tickets: vec![ticket.clone()] };
    let answers = Answers::from([("request".into(), serde_json::to_string(&input).unwrap())]);
    let error = plan(START_AUTO, &target, &answers, &env).unwrap_err();
    assert!(error.to_string().contains("already exists"), "{error}");

    let reuse = AutoWorkInput { mode: WorkMode::Branch, branch: Some(BranchStart { repo: "app".into(), branch: branch.clone(), from: None }), ..input };
    let reuse_answers = Answers::from([("request".into(), serde_json::to_string(&reuse).unwrap())]);
    let steps = plan(START_AUTO, &target, &reuse_answers, &env).unwrap();
    assert_eq!(steps.len(), 1);
    let Step::StartAuto(work) = &steps[0] else { panic!("expected StartAuto") };
    assert!(work.blocking_existing_branch().is_none());
    assert_eq!(work.launches[0].item.worktree_path().map(PathBuf::as_path), Some(tree_dir.as_path()));
}
