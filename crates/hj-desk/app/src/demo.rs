//! Demo state lives as long as its backend and never calls a live service.

use crate::model::{Backend, Slack};
use anyhow::{Context, Result, bail};
use hj_desk_core::automation::Audit;
use hj_desk_core::config::{Config, DeployRule, Desk, DeskTracker, Project, Repo, ServerSpec, Tracker, View};
use hj_desk_core::feed::{PrActivity, PrActivityKind};
use hj_desk_core::fixture::{self, demo_keys};
use hj_desk_core::forge::{BuildState, Forge, ForgeRef, PrState, PullRequest, ReviewState, Reviewer};
use hj_desk_core::herdr;
use hj_desk_core::run::{CancelToken, Cmd, GitStream, Lines, Output, Runner, System};
use hj_desk_core::ticket::{GroupBy, TicketProvider, Trackers};
use hj_desk_providers::http::{Http, Request};
use serde_json::{Value, json};
use smol::{channel, stream, stream::StreamExt as _};
use std::collections::{BTreeMap, BTreeSet};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

pub use demo_keys::{MAIL, PAGING};
/// The demo's two desks, each one top tab.
pub const SHOP: &str = "Shop";
pub const PAY: &str = "Pay";
const GENERATOR: [&str; 2] = ["printf", "Update the staged changes\n"];
/// A test's Branch Naming generator; it prints what `set_branch_summary` gave.
#[cfg(test)]
pub const BRANCH_NAMER: &str = "demo-branch-namer";
const DEMO_TEAMS: [(&str, &str); 5] = [
    ("arch-plan-review", "Architecture plan review"),
    ("bugfix-triage", "Bugfix triage"),
    ("jira-ticket-delivery", "Jira ticket delivery"),
    ("test-and-review", "Test and review"),
    ("web-feature-squad", "Web feature squad"),
];

const SEEDED: &str = ".hj-desk-demo";
// Bump when the seed's repositories or default configuration change.
const SEED_VERSION: &str = "3";
const SEED_DIR_PREFIX: &str = "hj-desk-demo-";

// Keep these on the completed image-cache Ticket: the other demo Tickets
// exercise Start Work and Detail with their original linked work.
const BATCH_PRS: [(u64, &str, &str); 3] = [
    (5, "Keep image cache keys stable", "stable-image-cache-keys"),
    (4, "Skip expired image entries", "skip-expired-images"),
    (3, "Refresh cached image metadata", "image-cache-metadata"),
];

fn batch_pr_branch(slug: &str) -> String {
    format!("feature/{}-{slug}", demo_keys::PRODUCT_IMAGES)
}

struct PersistentState(PathBuf);

impl PersistentState {
    fn from_env() -> Result<Option<Self>> {
        let Some(root) = std::env::var_os("HJ_DESK_STATE").filter(|_| !cfg!(test)) else { return Ok(None) };
        Self::in_temp_dir(Path::new(&root), &std::env::temp_dir().canonicalize()?).map(Some)
    }

    fn in_temp_dir(root: &Path, base: &Path) -> Result<Self> {
        let root = root.canonicalize().context("create an empty demo folder with mktemp -d first")?;
        if root == base || !root.starts_with(base) || !root.is_dir() {
            bail!("the demo state folder must be inside {}", base.display());
        }
        if !root.join(SEEDED).is_file() && std::fs::read_dir(&root)?.next().is_some() {
            bail!("the demo state folder must be empty or an existing demo sandbox");
        }
        Ok(Self(root))
    }

    fn current(&self) -> Option<PathBuf> {
        let stamp = std::fs::read_to_string(self.0.join(SEEDED)).ok()?;
        let mut lines = stamp.lines();
        if lines.next()? != SEED_VERSION {
            return None;
        }
        let name = lines.next()?;
        let suffix = name.strip_prefix(SEED_DIR_PREFIX)?;
        if suffix.is_empty() || !suffix.bytes().all(|b| b.is_ascii_alphanumeric()) {
            return None;
        }
        let root = self.0.join(name);
        (root.canonicalize().ok()? == root && root.join("config.json").is_file()).then_some(root)
    }

    fn mark_seeded(&self, root: &Path) -> Result<()> {
        let name = root.file_name().and_then(|name| name.to_str()).context("invalid demo sandbox name")?;
        let mut stamp = tempfile::NamedTempFile::new_in(&self.0)?;
        writeln!(stamp, "{SEED_VERSION}\n{name}")?;
        stamp.persist(self.0.join(SEEDED))?;
        Ok(())
    }
}

struct Sandbox {
    root: PathBuf,
    persistent: bool,
}

impl Sandbox {
    fn fresh(base: &Path) -> Result<Self> {
        let root = tempfile::Builder::new().prefix(SEED_DIR_PREFIX).tempdir_in(base)?.keep();
        Ok(Self { root, persistent: false })
    }

    fn contains(&self, path: &Path) -> bool {
        path.canonicalize().is_ok_and(|path| path.starts_with(&self.root))
    }

    /// Ignore inherited Git settings and allow only the local transport.
    /// The command's own variables go first, so the sandbox's settings win over them.
    fn command(&self, cmd: &Cmd) -> Cmd {
        let mut local = cmd.clone().clean_env().cwd(cmd.cwd.as_deref().unwrap_or(&self.root));
        local.env.extend(
            [
                ("PATH", "/usr/bin:/bin"),
                ("LC_ALL", "C"),
                ("GIT_TERMINAL_PROMPT", "0"),
                ("GIT_EDITOR", "true"),
                ("GIT_CONFIG_NOSYSTEM", "1"),
                ("GIT_CONFIG_GLOBAL", "/dev/null"),
                ("GIT_ALLOW_PROTOCOL", "file"),
                ("GIT_CONFIG_COUNT", "1"),
                ("GIT_CONFIG_KEY_0", "core.hooksPath"),
                ("GIT_CONFIG_VALUE_0", "/dev/null"),
                ("HOME", &self.root.display().to_string()),
            ]
            .map(|(name, value)| (name.to_owned(), value.to_owned())),
        );
        local
    }

    fn run(&self, cmd: &Cmd) -> Result<Output> {
        System.run(&self.command(cmd))
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        if !self.persistent {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }
}

pub(crate) struct DemoRunner {
    sandbox: Arc<Sandbox>,
    terminals: Value,
    events: (channel::Sender<String>, channel::Receiver<String>),
    spaces: Mutex<Vec<herdr::Space>>,
    preset_roles: Mutex<BTreeSet<String>>,
    #[cfg(test)]
    preset_listing: Mutex<Option<Value>>,
    seen: Mutex<Vec<Cmd>>,
    #[cfg(test)]
    generated_message: Mutex<Option<String>>,
    #[cfg(test)]
    branch_summary: Mutex<Option<String>>,
    #[cfg(test)]
    skip_view_write: std::sync::atomic::AtomicBool,
    #[cfg(test)]
    terminal_screens: Mutex<BTreeMap<String, String>>,
    /// The demo's keychain: what Connect kept, and `None` for what Disconnect
    /// removed. Every other secret is there, so the demo starts connected.
    keychain: Mutex<BTreeMap<String, Option<String>>>,
}

/// The quoted words of a `security -i` line, with their escapes undone.
fn quoted_words(line: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut chars = line.chars();
    while chars.by_ref().any(|c| c == '"') {
        let mut word = String::new();
        while let Some(c) = chars.next().filter(|c| *c != '"') {
            word.push(if c == '\\' { chars.next().unwrap_or(c) } else { c });
        }
        words.push(word);
    }
    words
}

impl DemoRunner {
    #[cfg(test)]
    pub fn emit(&self, event: Value) {
        self.events.0.try_send(event.to_string()).unwrap();
    }

    #[cfg(test)]
    pub fn commands(&self) -> Vec<Cmd> {
        self.seen.lock().unwrap().clone()
    }

    #[cfg(test)]
    pub fn set_preset_listing(&self, listing: Value) {
        *self.preset_listing.lock().unwrap() = Some(listing);
    }

    #[cfg(test)]
    pub fn add_herdr_space(&self, id: &str, folder: PathBuf) {
        self.spaces.lock().unwrap().push(herdr::Space { id: id.into(), name: None, folder: Some(folder), machine: None, active: false, tabs: vec![] });
    }

    #[cfg(test)]
    pub fn clear_herdr_spaces(&self) {
        self.spaces.lock().unwrap().clear();
    }

    #[cfg(test)]
    pub fn set_generated_message(&self, message: &str) {
        *self.generated_message.lock().unwrap() = Some(message.to_owned());
    }

    /// What the fixture Branch Naming generator, `BRANCH_NAMER`, prints.
    #[cfg(test)]
    pub fn set_branch_summary(&self, output: &str) {
        *self.branch_summary.lock().unwrap() = Some(output.to_owned());
    }

    #[cfg(test)]
    pub fn skip_view_write(&self) {
        self.skip_view_write.store(true, std::sync::atomic::Ordering::Relaxed);
    }

    #[cfg(test)]
    pub fn set_terminal_screen(&self, address: &str, screen: String) {
        self.terminal_screens.lock().unwrap().insert(address.into(), screen);
    }

    fn terminal_screen(&self, address: &str) -> String {
        #[cfg(test)]
        if let Some(screen) = self.terminal_screens.lock().unwrap().get(address) {
            return screen.clone();
        }
        match address {
            "demo-agent" => concat!(
                "Inspect the reset flow\nFound src/mail/reset.ts\n",
                "╭──────────────────────────╮\n",
                "Edit src/mail/reset.ts?\n  1. Yes\n  2. Yes, and don't ask again\n  3. No\n>\n",
                "╰──────────────────────────╯\n",
            ),
            "demo-done" => concat!(
                "Read src/paging.ts\nCheck the paging fixture\nUpdate the product list\n",
                "Keep the current page visible\nRun the paging tests\n12 tests passed\nDone\n",
            ),
            _ => "Watching the demo Worktree.\n",
        }
        .into()
    }

    fn write_review_fixture(&self, id: &str) -> Result<()> {
        let dir = hj_desk_core::review::record_dir(&self.sandbox.root, id)?;
        std::fs::write(dir.join(hj_desk_core::review::RESULT_FILE), "Verdict: findings\n\nCheck that loading a second page keeps the current selection.\n")?;
        Ok(())
    }

    fn finish_review_fixture(&self, address: &str) {
        // Tests deliver the completion explicitly, so they can inspect Reviewing first.
        if !cfg!(test) && std::env::var_os("HJ_DESK_DEMO_REVIEW_CONTROL").is_none() {
            let _ =
                self.events.0.try_send(json!({"method":"event","params":{"type":"status","terminal":address,"data":{"status":{"state":"done"}}}}).to_string());
        }
    }

    fn review_agent(&self, cmd: &Cmd) -> Result<Option<Output>> {
        let [run, bg, json_flag, parent, cwd_flag, cwd, args @ ..] = cmd.args.as_slice() else { return Ok(None) };
        if run != "run" {
            return Ok(None);
        }
        let Some(end) = args.iter().position(|arg| arg == "--") else { return Ok(None) };
        let labels: BTreeMap<_, _> = args[..end].windows(2).filter(|pair| pair[0] == "--label").filter_map(|pair| pair[1].split_once('=')).collect();
        let Some(id) = labels.get(herdr::REVIEW_LABEL) else { return Ok(None) };
        anyhow::ensure!(
            [bg, json_flag, parent, cwd_flag] == ["--bg", "--json", "--no-parent", "--cwd"] && self.sandbox.contains(Path::new(cwd)),
            "the demo only starts review agents in its sandbox"
        );
        let agent = args.get(end + 1).context("the demo review has no agent")?;
        let address = format!("demo-review-{id}");
        self.write_review_fixture(id)?;
        let _ = self.events.0.try_send(
            json!({"method":"event","params":{"type":"created","terminal":address,"data":{
                "address":address,"cwd":cwd,"state":"live","status":{"app":agent,"state":"working"},"labels":labels
            }}})
            .to_string(),
        );
        self.finish_review_fixture(&address);
        Ok(Some(Output { code: 0, stdout: json!({"address":address}).to_string(), stderr: String::new() }))
    }

    fn view_agent(&self, cmd: &Cmd) -> Result<Option<Output>> {
        let [run, bg, json_flag, parent, cwd_flag, cwd, label_flag, label, separator, agent, tail @ ..] = cmd.args.as_slice() else {
            return Ok(None);
        };
        let Some((kind, desk)) = label.split_once('=') else { return Ok(None) };
        if (run.as_str(), label_flag.as_str(), kind) != ("run", "--label", herdr::VIEW_LABEL) {
            return Ok(None);
        }
        anyhow::ensure!(
            [bg, json_flag, parent, cwd_flag, separator] == ["--bg", "--json", "--no-parent", "--cwd", "--"] && self.sandbox.contains(Path::new(cwd)),
            "the demo only starts View agents inside its sandbox"
        );
        let path = self.sandbox.root.join("config.json");
        let config = Config::load(&path)?;
        let configured = config.desk(desk).context("the demo View agent needs a Desk")?;
        let view = configured.views.first().context("the demo View agent needs a configured View")?;
        let task = tail.last().context("the demo View agent needs a task")?;
        anyhow::ensure!(task.contains("Read only.") && task.contains(" view add --new "), "the demo requires a read-only View task");
        let address = format!("demo-view-{}-{}", configured.name, configured.views.len());
        let _ = self.events.0.try_send(
            json!({"method":"event","params":{"type":"created","terminal":address,"data":{
                "address":address,"cwd":cwd,"state":"live","status":{"app":agent,"state":"working"},"labels":{(herdr::VIEW_LABEL): desk}
            }}})
            .to_string(),
        );
        let query = if view.query.trim().is_empty() {
            &configured.projects.iter().find(|project| project.tracker == view.tracker).context("the demo View agent needs a Project")?.key
        } else {
            &view.query
        };
        let args = ["view", "add", "--new", "--desk", desk, "--tracker", &view.tracker, "--name", "My agent view", "--query", query].map(str::to_owned);
        #[cfg(test)]
        if !self.skip_view_write.load(std::sync::atomic::Ordering::Relaxed) {
            hj_desk_core::cli::run(&args, &path)?;
        }
        #[cfg(not(test))]
        {
            // Model a running agent as distinct from the hc launch response. GPUI
            // tests instead hold the injectable file event to control this boundary.
            let (sandbox, events, terminal, agent) = (self.sandbox.clone(), self.events.0.clone(), address.clone(), agent.clone());
            smol::spawn(async move {
                smol::Timer::after(std::time::Duration::from_secs(3)).await;
                if !sandbox.contains(&path) || hj_desk_core::cli::run(&args, &path).is_err() {
                    let _ = events.try_send(
                        json!({"method":"event","params":{"type":"status","terminal":terminal,"data":{"status":{"app":agent,"state":"blocked"}}}}).to_string(),
                    );
                }
            })
            .detach();
        }
        Ok(Some(Output { code: 0, stdout: json!({"address": address}).to_string(), stderr: String::new() }))
    }

    fn security(&self, cmd: &Cmd) -> Output {
        let mut keychain = self.keychain.lock().unwrap();
        let args: Vec<_> = cmd.args.iter().map(String::as_str).collect();
        let (code, stdout) = match args.as_slice() {
            ["-i"] => {
                if let [name, value] = quoted_words(cmd.stdin.as_deref().unwrap_or_default()).as_slice() {
                    keychain.insert(name.clone(), Some(value.clone()));
                }
                (0, String::new())
            }
            ["find-generic-password", "-s", _, "-a", name, "-w"] => match keychain.get(*name) {
                Some(None) => (44, String::new()),
                Some(Some(value)) => (0, format!("{value}\n")),
                None => (0, "demo\n".into()),
            },
            ["delete-generic-password", "-s", _, "-a", name] => {
                keychain.insert((*name).to_owned(), None);
                (0, String::new())
            }
            _ => (1, String::new()),
        };
        Output { code, stdout, stderr: String::new() }
    }
}

impl Runner for DemoRunner {
    fn run_cancellable(&self, cmd: &Cmd, stop: &CancelToken, emit: &(dyn Fn(GitStream, &[u8]) + Sync)) -> Result<Output> {
        stop.check()?;
        // Delay only an explicit Fetch, never seeding, background reads or review setup.
        // The desktop engine filters the environment, so it passes milliseconds as a launch default.
        if !cfg!(test) && matches!(cmd.argv().as_slice(), ["git", "-C", _, "fetch", "--all", ..]) {
            let delay = std::env::var("HJ_DESK_DEMO_ACTION_DELAY").ok().or_else(|| std::env::args().skip_while(|arg| arg != "-HJDeskDemoActionDelay").nth(1));
            if let Some(ms) = delay.and_then(|value| value.parse::<u64>().ok()).filter(|ms| *ms > 0) {
                let wait = Cmd::new("/bin/sleep").arg(std::time::Duration::from_millis(ms).as_secs_f64().to_string());
                System.run_cancellable(&self.sandbox.command(&wait), stop, emit)?.ok()?;
                stop.check()?;
            }
        }
        self.run_streaming(cmd, emit)
    }

    fn run(&self, cmd: &Cmd) -> Result<Output> {
        if matches!(cmd.program.as_str(), "git" | "sh" | "rm") {
            let in_sandbox = |path: &str| self.sandbox.contains(Path::new(path));
            if cmd.cwd.as_ref().is_some_and(|dir| !self.sandbox.contains(dir)) {
                bail!("demo commands must run inside the sandbox");
            }
            if cmd.program == "git" {
                let args: Vec<_> = cmd.args.iter().map(String::as_str).collect();
                let ["-C", path, tail @ ..] = args.as_slice() else { bail!("demo Git requires a repository path") };
                if !in_sandbox(path) {
                    bail!("demo Git must run inside the sandbox");
                }
                if let ["remote", "add" | "set-url", _, url] = tail {
                    let origin = self.sandbox.root.join("origin.git");
                    if *url != origin.to_string_lossy() {
                        bail!("the demo only allows its own local Git remote");
                    }
                }
            }
            if cmd.program == "rm" && !matches!(cmd.args.as_slice(), [flag, path] if flag == "--" && in_sandbox(path)) {
                bail!("demo rm must target a file inside the sandbox");
            }
            // Core's Generate shell step invokes the configured generator. In
            // the demo it may only invoke the canned, local printf command.
            if cmd.program == "sh" && cmd.args.get(1).is_some_and(|script| script.contains("\"$@\"")) {
                if !cmd.args.get(3..5).is_some_and(|argv| argv == GENERATOR) {
                    bail!("the demo only runs its fixture commit generator");
                }
                #[cfg(test)]
                if let Some(stdout) = self.generated_message.lock().unwrap().take() {
                    return Ok(Output { code: 0, stdout, stderr: String::new() });
                }
            }
            #[cfg(test)]
            if cmd.program == "git" {
                let args = &cmd.args[2..]; // The sandbox check above requires `git -C <repo>`.
                let command = match args {
                    [flag, command, ..] if flag == "--no-optional-locks" => Some(command),
                    _ => args.first(),
                };
                if command
                    .is_some_and(|arg| matches!(arg.as_str(), "for-each-ref" | "status" | "log" | "pull" | "push" | "commit" | "checkout" | "cherry-pick"))
                    || args.iter().any(|arg| matches!(arg.as_str(), "--no-ext-diff" | "--is-ancestor"))
                {
                    self.seen.lock().unwrap().push(cmd.clone());
                }
            }
            return self.sandbox.run(cmd);
        }
        if *cmd == herdr::list_terminals_cmd() {
            self.seen.lock().unwrap().push(cmd.clone());
            return Ok(Output { code: 0, stdout: self.terminals.to_string(), stderr: String::new() });
        }
        if cmd.program == "security" {
            return Ok(self.security(cmd));
        }
        self.seen.lock().unwrap().push(cmd.clone());
        if cmd.program == "hc"
            && let [verb, separator, address] = cmd.args.as_slice()
            && verb == "read"
            && separator == "--"
        {
            return Ok(Output { code: 0, stdout: self.terminal_screen(address), stderr: String::new() });
        }
        if cmd.program == "hc"
            && let Some(output) = self.review_agent(cmd)?.or(self.view_agent(cmd)?)
        {
            return Ok(output);
        }
        if cmd.program == "hj-team" {
            let args: Vec<_> = cmd.args.iter().map(String::as_str).collect();
            let stdout = match args.as_slice() {
                ["preset", "list", "--json"] => {
                    #[cfg(test)]
                    if let Some(listing) = self.preset_listing.lock().unwrap().clone() {
                        return Ok(Output { code: 0, stdout: listing.to_string(), stderr: String::new() });
                    }
                    json!({"presets": DEMO_TEAMS.map(|(id, name)| json!({"id": id, "name": name}))})
                }
                ["launch", preset, "--no-parent", "--json", task]
                    if DEMO_TEAMS.iter().any(|(id, _)| *id == *preset)
                        && task.starts_with("--task=")
                        && cmd.cwd.as_ref().is_some_and(|path| self.sandbox.contains(path)) =>
                {
                    let mut roles = self.preset_roles.lock().unwrap();
                    let number = roles.len() + 1;
                    let run_id = format!("demo-team-{number}");
                    let address = format!("{run_id}-dev");
                    roles.insert(address.clone());
                    let _ = self.events.0.try_send(
                        json!({"method":"event","params":{"type":"created","terminal":address,"data":{
                            "address":address,"cwd":cmd.cwd,"state":"live","status":{"app":"claude","state":"working"},"labels":{}
                        }}})
                        .to_string(),
                    );
                    json!({"runId":run_id,"roles":[{"id":"dev","address":address,"sent":true,"started":true,"reason":null}]})
                }
                _ => bail!("unknown demo hj-team command"),
            };
            return Ok(Output { code: 0, stdout: stdout.to_string(), stderr: String::new() });
        }
        if *cmd == herdr::list_spaces_cmd() {
            return Ok(Output { code: 0, stdout: json!({ "spaces": *self.spaces.lock().unwrap() }).to_string(), stderr: String::new() });
        }
        if cmd.program == "herdr-app"
            && let [verb, command, args] = cmd.args.as_slice()
            && verb == "do"
        {
            match command.as_str() {
                "space.new" => {
                    let args: Value = serde_json::from_str(args)?;
                    let folder = args["folder"].as_str().context("new space has no folder")?;
                    let mut spaces = self.spaces.lock().unwrap();
                    let id = format!("demo-space-{}", spaces.len() + 1);
                    let shell = herdr::Tab { id: format!("{id}-shell"), active: true, terminals: vec![] };
                    let name = args["name"].as_str().map(str::to_owned);
                    spaces.push(herdr::Space { id: id.clone(), name, folder: Some(folder.into()), machine: None, active: false, tabs: vec![shell] });
                    return Ok(Output { code: 0, stdout: json!({"space": id}).to_string(), stderr: String::new() });
                }
                "tab.new" if args.starts_with('{') => {
                    let args: Value = serde_json::from_str(args)?;
                    let folder = args["folder"].as_str().context("new tab has no folder")?;
                    let mut spaces = self.spaces.lock().unwrap();
                    let space = spaces.iter_mut().find(|space| args["space"] == space.id).context("new tab has no Repository space")?;
                    let tab = format!("{}-tab-{}", space.id, space.tabs.len() + 1);
                    let address = format!("{tab}-agent");
                    space.tabs.push(herdr::Tab { id: tab.clone(), active: false, terminals: vec![herdr::TabTerminal { terminal: address.clone() }] });
                    let _ = self.events.0.try_send(json!({"method":"event","params":{"type":"created","terminal":address,"data":{
                        "address":address,"cwd":folder,"state":"live","status":{"app":args["argv"][0],"state":"working"},"labels":{"herdr.space":space.id,"herdr.tab":tab}
                    }}}).to_string());
                    return Ok(Output { code: 0, stdout: json!({"tab": tab, "terminal": address}).to_string(), stderr: String::new() });
                }
                _ => {}
            }
        }
        if cmd.program == "hc"
            && let [verb, args @ ..] = cmd.args.as_slice()
            && verb == "label"
        {
            let args = if args.first().is_some_and(|arg| arg == "--") { &args[1..] } else { args };
            let [address, labels @ ..] = args else { bail!("no demo terminal to label") };
            let mut spaces = self.spaces.lock().unwrap();
            let existing_tab = spaces.iter().find_map(|space| {
                space.tabs.iter().find(|tab| tab.terminals.iter().any(|terminal| terminal.terminal == *address)).map(|tab| (space.id.clone(), tab.id.clone()))
            });
            let mut map = if let Some((space, tab)) = &existing_tab {
                BTreeMap::from([("herdr.space".to_owned(), space.clone()), ("herdr.tab".to_owned(), tab.clone())])
            } else if self.preset_roles.lock().unwrap().contains(address)
                || self.terminals.as_array().is_some_and(|list| list.iter().any(|t| t["address"] == *address))
            {
                BTreeMap::new()
            } else {
                bail!("cannot label an unknown demo terminal");
            };
            map.extend(
                labels.iter().filter_map(|label| label.split_once('=')).filter(|(_, value)| !value.is_empty()).map(|(k, v)| (k.to_owned(), v.to_owned())),
            );
            if existing_tab.is_none()
                && let Some(space_id) = map.get("herdr.space")
                && let Some(space) = spaces.iter_mut().find(|space| space.id == *space_id)
            {
                let tab = format!("adopt:tb:{address}");
                space.tabs.push(herdr::Tab { id: tab.clone(), active: false, terminals: vec![herdr::TabTerminal { terminal: address.clone() }] });
                map.entry("herdr.tab".to_owned()).or_insert(tab);
            }
            let review = map.get(herdr::REVIEW_LABEL).cloned();
            if let Some(id) = review.as_deref() {
                self.write_review_fixture(id)?;
            }
            let _ = self.events.0.try_send(json!({"method":"event","params":{"type":"labels","terminal":address,"data":{"labels":map}}}).to_string());
            if review.is_some() {
                self.finish_review_fixture(address);
            }
            return Ok(Output { code: 0, stdout: String::new(), stderr: String::new() });
        }
        #[cfg(test)]
        if cmd.program == BRANCH_NAMER
            && let Some(stdout) = self.branch_summary.lock().unwrap().clone()
        {
            return Ok(Output { code: 0, stdout, stderr: String::new() });
        }
        // `gh` is signed in as the demo account.
        let stdout = if cmd.program == "gh" && matches!(cmd.args.first().map(String::as_str), Some("auth" | "api")) { "demo\n".into() } else { String::new() };
        Ok(Output { code: 0, stdout, stderr: String::new() })
    }

    fn checked_lines(&self, cmd: &Cmd) -> Result<Lines> {
        let args: Vec<_> = cmd.args.iter().map(String::as_str).collect();
        anyhow::ensure!(
            cmd.program == "git"
                && matches!(args.as_slice(), ["-C", path, "--no-optional-locks", "log", ..] if self.sandbox.contains(Path::new(path)))
                && cmd.cwd.as_ref().is_none_or(|dir| self.sandbox.contains(dir)),
            "the demo only streams Git history inside the sandbox"
        );
        #[cfg(test)]
        self.seen.lock().unwrap().push(cmd.clone());
        System.checked_lines(&self.sandbox.command(cmd))
    }

    fn lines(&self, cmd: &Cmd) -> Result<Lines> {
        if *cmd != herdr::events_cmd() {
            bail!("the demo only streams fake Herdr events");
        }
        self.seen.lock().unwrap().push(cmd.clone());
        let mut terminals = self.terminals.clone();
        for terminal in terminals.as_array_mut().expect("demo terminal list") {
            if let Some(state) = terminal["status"].as_str() {
                terminal["status"] = json!({ "app": terminal["agent"], "state": state });
            }
        }
        let initial = json!({"seq": 0, "terminals": terminals}).to_string();
        Ok(Box::pin(stream::once(Ok(initial)).chain(self.events.1.clone().map(Ok))))
    }
}

/// The demo's network. Its deploy channel's messages are the Slack answer in
/// `slack.json` in the sandbox, none when the file is absent; every read is
/// noted in `slack.log`. Summary and Connect use their own canned answers.
struct DemoHttp(PathBuf);

pub const SLACK_ANSWER: &str = "slack.json";
pub const SLACK_LOG: &str = "slack.log";
pub(crate) const SLACK_SUMMARY_TOKEN: &str = "xoxp-demo-summary";

/// `Basic` and `Bearer` values of the token `wrong`, with any email before it.
fn refused(request: &Request) -> bool {
    let sent = request.headers.iter().find(|(name, _)| name == "Authorization").map_or("", |(_, value)| value.as_str());
    let wrong = |email: &str| hj_desk_providers::http::basic_auth(email, "wrong");
    matches!(sent, "Bearer wrong" | "wrong") || sent == wrong("demo@example.test") || sent == wrong("me@example.test")
}

impl Http for DemoHttp {
    fn send(&self, request: &Request) -> Result<Value> {
        let url = request.url.as_str();
        if url == "https://slack.com/api/auth.test" {
            return Ok(if refused(request) {
                json!({ "ok": false, "error": "invalid_auth" })
            } else {
                json!({ "ok": true, "user_id": "UDEMO", "user": "demo", "team": "Demo", "url": "https://example.slack.com/" })
            });
        }
        let slack_fixture = request.headers.iter().any(|(key, value)| key == "Authorization" && value.strip_prefix("Bearer ") == Some(SLACK_SUMMARY_TOKEN));
        if url.starts_with("https://slack.com/api/search.messages?") {
            return Ok(if slack_fixture {
                let at = hj_desk_providers::time::now() - 480;
                json!({"ok":true,"messages":{"matches":[{
                    "ts":format!("{at}.000001"),"channel":{"id":"CDEMOFEED","name":"release-coordination-and-checkout-updates"},
                    "user":"UDEMO2","username":"Release coordinator",
                    "text":"<@UDEMO> could you check the staging checklist before the next release window?"
                }]}})
            } else {
                json!({"ok":true,"messages":{"matches":[]}})
            });
        }
        if url.starts_with("https://slack.com/api/conversations.list?") {
            return Ok(if slack_fixture {
                json!({"ok":true,"channels":[{"id":"DDEMOFEED","is_im":true,"user":"UDEMO2"}]})
            } else {
                json!({"ok":true,"channels":[]})
            });
        }
        if url.starts_with("https://slack.com/api/conversations.history?channel=DDEMOFEED&") && slack_fixture {
            let at = hj_desk_providers::time::now() - 720;
            return Ok(json!({"ok":true,"messages":[{
                "ts":format!("{at}.000002"),"user":"UDEMO2","text":"The staging smoke test passed. I have two follow-up notes for tomorrow."
            }]}));
        }
        if url == "https://slack.com/api/users.info?user=UDEMO2" && slack_fixture {
            return Ok(json!({"ok":true,"user":{"profile":{"display_name":"Release coordinator"}}}));
        }
        if url.ends_with("/rest/api/3/myself") || url == "https://api.bitbucket.org/2.0/user" {
            if refused(request) {
                bail!("GET {url} returned 401: the token is not valid");
            }
            return Ok(json!({ "displayName": "Demo User", "display_name": "Demo User" }));
        }
        if url == "https://api.linear.app/graphql" {
            let body = request.body.as_ref().context("the demo Linear request needs a body")?;
            if refused(request) {
                return Ok(json!({"errors": [{"message": "the demo API key is not valid"}]}));
            }
            let query = body["query"].as_str().unwrap_or_default();
            if query.starts_with("query Identity") {
                return Ok(json!({"data": {"viewer": {"name": "Demo User"}, "organization": {"urlKey": "demo"}}}));
            }
            if query.starts_with("query Workflow") {
                let nodes = if body["variables"]["filter"]["team"]["key"]["eq"] == "XYZ" {
                    json!([{"id": "started", "name": "In Progress", "type": "started", "position": 1}])
                } else {
                    json!([])
                };
                return Ok(json!({"data": {"workflowStates": {"nodes": nodes, "pageInfo": {"hasNextPage": false, "endCursor": null}}}}));
            }
            if query.starts_with("query SearchIssues") {
                let nodes = if body["variables"]["filter"] == json!({"team":{"key":{"eq":"XYZ"}}}) {
                    json!([{
                        "identifier": "XYZ-12", "title": "Add unified customer search", "url": "https://linear.app/demo/issue/XYZ-12",
                        "description": null, "updatedAt": "2026-12-01T15:20:00Z", "priority": 0, "priorityLabel": "No priority",
                        "assignee": null, "state": {"name": "In Progress", "type": "started"}, "cycle": {"name": "Cycle 9", "number": 9}
                    }])
                } else {
                    json!([])
                };
                return Ok(json!({"data": {"issues": {"nodes": nodes, "pageInfo": {"hasNextPage": false, "endCursor": null}}}}));
            }
            bail!("the demo has no answer for this Linear operation");
        }
        if !url.starts_with("https://slack.com/api/conversations.history?") {
            bail!("the demo only reads its own deploy channel");
        }
        let mut log = std::fs::OpenOptions::new().create(true).append(true).open(self.0.join(SLACK_LOG))?;
        std::io::Write::write_all(&mut log, format!("{}\n", request.url).as_bytes())?;
        match std::fs::read_to_string(self.0.join(SLACK_ANSWER)) {
            Ok(text) => Ok(serde_json::from_str(&text)?),
            Err(_) => Ok(json!({ "ok": true, "messages": [] })),
        }
    }
}

/// A seeded demo can show its saved Snapshot without building the fake services.
pub fn cached_settings() -> Option<(PathBuf, PathBuf)> {
    let root = PersistentState::from_env().ok()??.current()?;
    Some((root.join("config.json"), root))
}

pub fn build() -> Result<(Config, Backend)> {
    // Existing tests use the smaller demo; batch tests opt into the same PRs as `--demo`.
    build_in(PersistentState::from_env()?.as_ref(), std::env::var_os("HJ_DESK_DEMO_INBOX").as_deref() == Some(std::ffi::OsStr::new("1")), !cfg!(test))
}

#[cfg(test)]
pub(crate) fn build_inbox_fixture() -> Result<(Config, Backend)> {
    build_in(None, true, false)
}

#[cfg(test)]
pub(crate) fn build_batch_fixture() -> Result<(Config, Backend)> {
    build_in(None, false, true)
}

fn build_in(state: Option<&PersistentState>, inbox_fixture: bool, batch_fixture: bool) -> Result<(Config, Backend)> {
    let current = state.and_then(PersistentState::current);
    let seeded = current.is_some();
    let mut sandbox = if let Some(root) = current {
        Sandbox { root, persistent: true }
    } else {
        // Do not overwrite old demo work. Seed in a new directory; Git worktree
        // links use its final path, and the stamp switches generations on success.
        let base = state.map_or_else(|| std::env::temp_dir().canonicalize(), |state| Ok(state.0.clone()))?;
        Sandbox::fresh(&base)?
    };
    let root = &sandbox.root;
    use demo_keys::{
        CACHE_IMAGES, CARD_BRAND, CARD_BRAND_BRANCH, PAY_PROJECT, PRODUCT_IMAGES, PRODUCT_PAGING, REFUND, REFUND_BRANCH, SHOP_PROJECT, VAT, VAT_BRANCH,
    };

    if !seeded {
        sandbox.run(&seed_command(inbox_fixture, batch_fixture)).and_then(Output::ok).context("could not seed demo repositories")?;
    }
    let forge = |slug: &str| ForgeRef::Bitbucket { workspace: "demo".into(), slug: slug.into() };
    let (shop, pay) = (forge("shop"), forge("pay"));
    let server =
        ServerSpec { argv: vec!["pnpm".into(), "dev".into(), "--port".into(), "{port}".into()], url: "https://shop-local.test:{port}/".into(), port: 3394 };
    let mail_tree = root.join("shop.worktrees").join(mail_tree_name());
    let paging_tree = root.join("shop.worktrees/paging");
    let done_tree = if inbox_fixture && paging_tree.is_dir() { paging_tree } else { root.join("shop.worktrees/spike-search-ranking") };
    let terminals = json!([
        {"address": "demo-agent", "agent": "pi", "cwd": mail_tree, "state": "live", "status": "blocked", "name": "Password reset mail", "labels": {"herdr.space": "demo-mail"}},
        {"address": "demo-spike", "agent": "claude", "cwd": root.join("shop.worktrees/spike-search-ranking/src"), "state": "live", "status": "working", "name": "Search ranking spike"},
        {"address": "demo-done", "agent": "codex", "cwd": done_tree, "state": "live", "status": "done", "turn": 1, "name": "Fixture review"},
        {"address": "demo-try", "agent": "codex", "cwd": root.join("pay.worktrees/try-refund"), "state": "live", "status": "idle", "name": "Refund experiment"},
        {"address": "demo-server", "cwd": mail_tree, "state": "live", "name": "Shop dev server", "labels": {
            "hj-desk.server": MAIL,
            "hj.url": server.fill(&server.url, server.port, MAIL),
        }},
    ]);
    // Keep an ADR 0002 space in the fixture to exercise existing layouts.
    let spaces = Mutex::new(vec![herdr::Space {
        id: "demo-mail".into(),
        name: None,
        folder: Some(mail_tree),
        machine: None,
        active: true,
        tabs: vec![herdr::Tab { id: "demo-mail-tab".into(), active: true, terminals: vec![herdr::TabTerminal { terminal: "demo-agent".into() }] }],
    }]);
    let config_path = root.join("config.json");
    let tracker = || DeskTracker::new("jira", Tracker::jira("example.atlassian.net", "demo@example.test"));
    let mut config = Config {
        repos: vec![
            Repo {
                id: "shop".into(),
                path: root.join("shop"),
                projects: vec![SHOP_PROJECT.into()],
                forge: Some(shop.clone()),
                read_only: false,
                base: Some("dev".into()),
                server: Some(server),
                worktree: true,
                start_server: false,
            },
            Repo {
                id: "pay".into(),
                path: root.join("pay"),
                projects: vec![PAY_PROJECT.into()],
                forge: Some(pay.clone()),
                read_only: false,
                base: None,
                server: None,
                worktree: true,
                start_server: false,
            },
        ],
        // The trackers are Jira-shaped so Settings reads as it does live; the
        // backend below answers for both desks from one in-memory board.
        desks: vec![
            Desk {
                name: SHOP.into(),
                read_only: false,
                trackers: vec![tracker()],
                views: [("mine", "Mine", GroupBy::Status), ("sprint", "Sprint", GroupBy::Sprint)]
                    .into_iter()
                    .map(|(id, name, group_by)| View { id: id.into(), name: name.into(), tracker: "jira".into(), query: String::new(), group_by })
                    .collect(),
                projects: vec![Project {
                    key: SHOP_PROJECT.into(),
                    tracker: "jira".into(),
                    on_start: Some("진행 중".into()),
                    on_pr_opened: Some("리뷰 중".into()),
                    deploys: vec![DeployRule {
                        channel: "C0DEMO".into(),
                        contains: "deploy finished".into(),
                        repo: Some("shop".into()),
                        branch: "dev".into(),
                        status: "dev 반영".into(),
                        enabled: true,
                    }],
                }],
                repos: vec!["shop".into()],
            },
            Desk {
                name: PAY.into(),
                read_only: false,
                trackers: vec![tracker()],
                views: vec![View { id: "pay".into(), name: "Payments".into(), tracker: "jira".into(), query: PAY_PROJECT.into(), group_by: GroupBy::Status }],
                projects: vec![Project {
                    key: PAY_PROJECT.into(),
                    tracker: "jira".into(),
                    on_start: Some("진행 중".into()),
                    on_pr_opened: Some("QA".into()),
                    deploys: Vec::new(),
                }],
                repos: vec!["pay".into()],
            },
        ],
        ..Config::default()
    };
    // The demo starts no Agent to name a branch, so new branches are named by title.
    config.branch.generator.clear();
    if !seeded {
        config.commit.generator = GENERATOR.map(str::to_owned).to_vec();
        config.save(&config_path)?;
    }
    let mut config = Config::load(&config_path)?;
    // A demo seeded before Branch Naming had a generator reads the default one.
    config.branch.generator.clear();
    if !seeded && let Some(state) = state {
        state.mark_seeded(root)?;
        sandbox.persistent = true;
    }

    let now = hj_desk_providers::time::now();
    let pr = |forge: &ForgeRef, id, key: &str, title: &str, source: &str, state| PullRequest {
        id,
        title: format!("{key} {title}"),
        source: source.into(),
        target: "dev".into(),
        state,
        url: format!("{}/pull-requests/{id}", forge.home_url()),
        author: "demo".into(),
        author_id: Some("demo-account".into()),
        description: if id == 7 { "Keep the last product on the current page when loading the next one.".into() } else { String::new() },
        reviewers: if id == 7 {
            vec![
                Reviewer { name: "Mina".into(), account_id: Some("mina".into()), state: Some(ReviewState::Approved) },
                Reviewer { name: "Jules".into(), account_id: Some("jules".into()), state: None },
            ]
        } else {
            Vec::new()
        },
        approvals: u32::from(id == 7),
        comments: 0,
        build: None,
        merged_at: (state == PrState::Merged).then_some(now - 2 * 86_400),
        updated_at: None,
    };
    let review = PullRequest {
        author: "Lee".into(),
        author_id: Some("lee".into()),
        reviewers: vec![Reviewer { name: "Demo".into(), account_id: Some("demo-account".into()), state: Some(ReviewState::ChangesRequested) }],
        comments: 3,
        updated_at: Some(now - 3_600),
        ..pr(&pay, 12, REFUND, "Retry refund webhooks safely", REFUND_BRANCH, PrState::Open)
    };
    let failing = PullRequest {
        author: "Sam".into(),
        author_id: Some("sam".into()),
        build: Some(BuildState::Failed),
        updated_at: Some(now - 7_200),
        ..pr(&pay, 11, CARD_BRAND, "Show the card brand on receipts", CARD_BRAND_BRANCH, PrState::Open)
    };
    let activity = |pr: &PullRequest, id: &str, author: &str, at, kind, excerpt: &str, location: Option<&str>| PrActivity {
        id: id.into(),
        pr_id: pr.id,
        pr_title: pr.title.clone(),
        source_branch: pr.source.clone(),
        url: pr.url.clone(),
        author: author.into(),
        at,
        kind,
        excerpt: excerpt.into(),
        location: location.map(str::to_owned),
    };
    let paging = pr(&shop, 7, PRODUCT_PAGING, "Fix product list paging", PAGING, PrState::Open);
    let shop_activity = activity(
        &paging,
        "paging-review",
        "Mina",
        now - 1_500,
        PrActivityKind::Review { state: ReviewState::Approved },
        "Verified that the previously loaded products remain visible while the next page loads.",
        None,
    );
    // The older conversation stays in each PR thread without adding Summary cards.
    let shop_comment = activity(
        &paging,
        "paging-context",
        "Mina",
        now - 32 * 86_400,
        PrActivityKind::Comment { comment_id: "paging-context".into(), inline: false },
        "Please keep the already loaded products visible while the next page is fetched.",
        None,
    );
    let pay_activity = vec![
        activity(
            &review,
            "retry-replays",
            "Alex",
            now - 33 * 86_400,
            PrActivityKind::Comment { comment_id: "retry-replays".into(), inline: false },
            "We saw the same provider delivery twice on staging. Could the second delivery reuse the result instead of scheduling another retry?",
            None,
        ),
        activity(
            &review,
            "retry-reproduce",
            "Demo",
            now - 32 * 86_400,
            PrActivityKind::Comment { comment_id: "retry-reproduce".into(), inline: false },
            "I reproduced it with a timeout on the first attempt. The webhook ID stays stable across both deliveries, so there is enough information to deduplicate them.",
            None,
        ),
        activity(
            &review,
            "retry-inline",
            "Lee",
            now - 180,
            PrActivityKind::Comment { comment_id: "retry-inline".into(), inline: true },
            "Could we cap the retry delay here? A duplicate provider response currently keeps this worker occupied longer than the next scheduled delivery.",
            Some("packages/checkout-billing-validation/src/validators/retry-policy-backoff.ts:48"),
        ),
        activity(
            &review,
            "retry-review",
            "Demo",
            now - 3_600,
            PrActivityKind::Review { state: ReviewState::ChangesRequested },
            "Please pin the timeout regression before we ship this retry policy.",
            None,
        ),
    ];
    let fakes = Arc::new(Fakes {
        root: root.clone(),
        http: Arc::new(DemoHttp(root.clone())),
        git_logs: Default::default(),
        runner: Arc::new(DemoRunner {
            sandbox: Arc::new(sandbox),
            terminals,
            spaces,
            preset_roles: Mutex::default(),
            #[cfg(test)]
            preset_listing: Mutex::default(),
            events: channel::unbounded(),
            seen: Mutex::new(Vec::new()),
            #[cfg(test)]
            generated_message: Mutex::default(),
            #[cfg(test)]
            branch_summary: Mutex::default(),
            #[cfg(test)]
            skip_view_write: Default::default(),
            #[cfg(test)]
            terminal_screens: Mutex::default(),
            keychain: Mutex::default(),
        }),
        config_path,
        forges: BTreeMap::from([
            (
                "shop",
                (
                    shop.clone(),
                    fixture::Prs::new(
                        [paging, pr(&shop, 6, PRODUCT_IMAGES, "Cache product images", CACHE_IMAGES, PrState::Merged)]
                            .into_iter()
                            .chain(
                                BATCH_PRS
                                    .into_iter()
                                    .filter(|_| batch_fixture)
                                    .map(|(id, title, slug)| pr(&shop, id, PRODUCT_IMAGES, title, &batch_pr_branch(slug), PrState::Open)),
                            )
                            .collect(),
                    )
                    .with_activities(vec![shop_activity, shop_comment]),
                ),
            ),
            (
                "pay",
                (
                    pay.clone(),
                    fixture::Prs::new(vec![
                        PullRequest {
                            target: "main".into(),
                            updated_at: Some(now - 1_800),
                            ..pr(&pay, 13, VAT, "Cover VAT rounding edge cases", VAT_BRANCH, PrState::Draft)
                        },
                        PullRequest { target: "main".into(), ..review },
                        PullRequest { target: "main".into(), ..failing },
                    ])
                    .with_activities(pay_activity),
                ),
            ),
        ]),
        board: Arc::new(ticket_board(now)),
    });
    Ok((config.clone(), backend(&config, fakes)))
}

fn ticket_board(now: i64) -> fixture::Tickets {
    fixture::Tickets::demo().with_document().with_story_parent(demo_keys::RESET_MAIL, demo_keys::DOCUMENT_KEY).with_demo_feed(now).with_demo_watched_ticket(now)
}

pub(crate) fn preview_provider(tracker: &Tracker) -> Box<dyn TicketProvider> {
    match tracker {
        Tracker::Jira { .. } => Box::new(ticket_board(hj_desk_providers::time::now())),
        Tracker::Linear { .. } => Box::new(hj_desk_providers::linear::Linear::new(Arc::new(DemoHttp(PathBuf::new())), "demo")),
    }
}

/// What every demo backend shares, so a settings change rebuilds the backend
/// as it does live and keeps the sandbox, the keychain, the board and the PRs.
struct Fakes {
    root: PathBuf,
    http: Arc<dyn Http>,
    git_logs: crate::model::git_logs::GitLogs,
    runner: Arc<DemoRunner>,
    config_path: PathBuf,
    forges: BTreeMap<&'static str, (ForgeRef, fixture::Prs)>,
    board: Arc<dyn TicketProvider>,
}

/// The demo's counterpart of `Backend::connect`: Jira reads the in-memory
/// board; Linear uses the same provider as production against demo HTTP.
fn backend(config: &Config, fakes: Arc<Fakes>) -> Backend {
    let mut trackers = Trackers::default();
    for desk in &config.desks {
        trackers.add_desk(&desk.name);
        for entry in &desk.trackers {
            let provider: Arc<dyn TicketProvider> = match &entry.tracker {
                Tracker::Jira { .. } => fakes.board.clone(),
                Tracker::Linear { .. } => Arc::new(hj_desk_providers::linear::Linear::new(fakes.http.clone(), "demo")),
            };
            trackers.connect_tracker(&desk.name, &entry.id, Ok(provider));
        }
        for project in &desk.projects {
            trackers.route_project(&project.key, &desk.name, &project.tracker);
        }
    }
    let slack = config
        .desks
        .iter()
        .filter(|desk| desk.projects.iter().any(|project| project.deploys.iter().any(|rule| rule.enabled)))
        .map(|desk| (desk.name.clone(), Slack { http: fakes.http.clone(), token: if cfg!(test) { "demo" } else { SLACK_SUMMARY_TOKEN }.into() }))
        .collect();
    let mut forges = BTreeMap::new();
    let mut forge_refs = BTreeMap::new();
    for repo in &config.repos {
        if let Some((forge, requests)) = fakes.forges.get(repo.id.as_str()).filter(|(forge, _)| repo.forge.as_ref() == Some(forge)) {
            forges.insert(repo.id.clone(), Box::new(requests.clone()) as Box<dyn Forge>);
            forge_refs.insert(repo.id.clone(), forge.clone());
        }
    }
    let git = Arc::new(crate::model::git_runner::GitRunner::new(fakes.runner.clone(), config, fakes.git_logs.clone()));
    Backend {
        runner: git.clone(),
        git,
        #[cfg(test)]
        demo_runner: Some(fakes.runner.clone()),
        config_path: fakes.config_path.clone(),
        audit: Audit::new(fakes.root.join("audit.jsonl")),
        trackers,
        statuses: Default::default(),
        forges,
        forge_refs,
        forge_problems: BTreeMap::new(),
        http: fakes.http.clone(),
        slack,
        slack_problems: BTreeMap::new(),
        automation_state: fakes.root.join("automation.json"),
        state_dir: fakes.root.clone(),
        use_wt: false,
        reconnect: Arc::new(move |config: &Config| backend(config, fakes.clone())),
    }
}

fn mail_tree_name() -> String {
    hj_desk_core::workitem::slug(MAIL, 80)
}

fn seed_command(inbox_fixture: bool, batch_fixture: bool) -> Cmd {
    Cmd::new("sh")
        .args(["-ec", SEED])
        .env("INBOX_FIXTURE", if inbox_fixture { "1" } else { "0" })
        .env("MAIL_BRANCH", MAIL)
        .env("MAIL_TREE", mail_tree_name())
        .env("PAGING_BRANCH", PAGING)
        .env("CARD_BRAND_BRANCH", demo_keys::CARD_BRAND_BRANCH)
        .env("PRODUCT_IMAGES", demo_keys::PRODUCT_IMAGES)
        .env("PRODUCT_PAGING", demo_keys::PRODUCT_PAGING)
        .env("RESET_MAIL", demo_keys::RESET_MAIL)
        .env("BATCH_PR_BRANCHES", if batch_fixture { BATCH_PRS.map(|(_, _, slug)| batch_pr_branch(slug)).join(" ") } else { String::new() })
}

const SEED: &str = r#"
init_repo() {
    git init -q -b main "$1"
    cd "$1"
    git config user.email demo@example.test
    git config user.name Demo
    printf '# %s\n' "$1" > README.md
    mkdir src
    printf 'export const rounding = 2;\n' > src/prices.ts
    git add .
    git commit -qm 'Initial commit' --author='Riley <riley@example.test>'
}
root=$PWD
git init -q --bare -b main origin.git
init_repo shop
git remote add origin "$root/origin.git"
git tag v1.0.0
git push -q -u origin main --tags
git symbolic-ref refs/remotes/origin/HEAD refs/remotes/origin/main
git switch -qc dev
printf 'export const cacheImages = true;\n' > src/images.ts
git add src/images.ts
git commit -qm "$PRODUCT_IMAGES Cache product images"
git push -q -u origin dev
git push -q origin dev:refs/heads/feature/remote-only

git switch -qc "$MAIL_BRANCH"
git commit -qm 'Lay out the reset flow' --allow-empty
printf 'export const resetPath = "/reset";\n' > src/reset.ts
git add src/reset.ts
git commit -qm "$RESET_MAIL Add the reset link"
git push -q -u origin HEAD
printf '\nexport const absoluteLinks = true;\n' >> src/reset.ts
git commit -qam "$RESET_MAIL Use absolute reset links"

git switch -qc "$PAGING_BRANCH" dev
printf 'export const pageSize = 20;\n' > src/paging.ts
git add src/paging.ts
git commit -qm "$PRODUCT_PAGING Fix product list paging"
git push -q -u origin HEAD

# Extra PRs live only in the local bare origin until a review fetches their refs.
for branch in $BATCH_PR_BRANCHES; do
    git switch -q --detach dev
    printf '\nReview notes: %s\n' "${branch#feature/}" >> README.md
    git commit -qam "${branch#feature/}"
    git push -q "$root/origin.git" "HEAD:refs/heads/$branch"
done

git switch -q main
printf 'export const rounding = 3;\n' > src/prices.ts
git stash push -qm 'WIP price rounding'
mail_tree="../shop.worktrees/$MAIL_TREE"
git worktree add -q "$mail_tree" "$MAIL_BRANCH"
if [ "$INBOX_FIXTURE" = 1 ]; then git worktree add -q ../shop.worktrees/paging "$PAGING_BRANCH"; fi
printf 'export const subject = "Reset your password";\n' > "$mail_tree/src/mail.ts"
git -C "$mail_tree" add src/mail.ts
printf '\nThis is the shop worktree.\n' >> "$mail_tree/README.md"
# Work no ticket names: a spike in a worktree of its own.
git worktree add -q -b spike/search-ranking ../shop.worktrees/spike-search-ranking dev

cd "$root"
init_repo pay
git branch "$CARD_BRAND_BRANCH"
# An experiment at no branch, as a detached worktree.
git worktree add -q --detach ../pay.worktrees/try-refund
git -C ../pay.worktrees/try-refund commit -q --allow-empty -m 'Try a refund flow'
"#;

#[cfg(test)]
mod tests {
    use super::*;
    use hj_desk_core::ticket::TicketKey;

    fn check_keys(tickets: &BTreeSet<TicketKey>, repo: &Repo, text: &str) -> Result<Vec<TicketKey>> {
        let keys = TicketKey::find_all(text);
        for key in &keys {
            if !tickets.contains(key) || !repo.projects.iter().any(|project| project == key.project()) {
                bail!("{}: {text:?} names {key}, which is not a Ticket of this Repository", repo.id);
            }
        }
        Ok(keys)
    }

    fn validate_demo(config: &Config, backend: &Backend) -> Result<()> {
        let mut board = BTreeSet::new();
        for repo in &config.repos {
            let mut tickets = BTreeSet::new();
            for desk in config.desks.iter().filter(|desk| repo.in_desk(desk)) {
                for view in &desk.views {
                    tickets.extend(backend.trackers.search(&desk.name, &view.tracker, &view.query)?.into_iter().map(|ticket| ticket.key));
                }
            }
            for args in [&["for-each-ref", "--format=%(refname:short)", "refs/heads", "refs/remotes"][..], &["log", "--all", "--format=%s"]] {
                let rows = backend.runner.run(&hj_desk_core::git::git(&repo.path).args(args.iter().copied()))?.ok()?;
                for row in rows.lines() {
                    check_keys(&tickets, repo, row)?;
                }
            }
            for pr in backend.forges[&repo.id].pull_requests()? {
                let title = check_keys(&tickets, repo, &pr.title)?;
                let source = check_keys(&tickets, repo, &pr.source)?;
                if title.is_empty() || title != source {
                    bail!("{}: PR #{} must name the same Tickets in its title and source", repo.id, pr.id);
                }
            }
            board.extend(tickets);
        }
        let mut projects = BTreeSet::new();
        for desk in &config.desks {
            for project in &desk.projects {
                if !config.repos.iter().any(|repo| repo.in_desk(desk) && repo.projects.contains(&project.key)) {
                    bail!("{}: Project {} has no demo Repository", desk.name, project.key);
                }
                projects.insert(project.key.as_str());
            }
        }
        for ticket in board {
            if !projects.contains(ticket.project()) {
                bail!("{ticket} belongs to an unconfigured demo Project");
            }
        }
        Ok(())
    }

    #[test]
    fn an_old_seed_stamp_reseeds_without_removing_the_old_sandbox() {
        let base = std::env::temp_dir().canonicalize().unwrap();
        let holder = tempfile::tempdir_in(&base).unwrap();
        let old = holder.path().join(format!("{SEED_DIR_PREFIX}old"));
        std::fs::create_dir(&old).unwrap();
        std::fs::write(old.join("config.json"), "old settings").unwrap();
        // Version 2 has different fixture project keys and must not be reused by the current fake services.
        std::fs::write(holder.path().join(SEEDED), format!("2\n{SEED_DIR_PREFIX}old\n")).unwrap();
        let state = PersistentState::in_temp_dir(holder.path(), &base).unwrap();
        assert!(state.current().is_none(), "a stale sandbox cannot supply the cached Snapshot at startup");
        let (config, backend) = build_in(Some(&state), false, true).unwrap();
        assert_ne!(backend.state_dir, old);
        assert_eq!(state.current().as_ref(), Some(&backend.state_dir));
        validate_demo(&config, &backend).unwrap();
        assert_eq!(std::fs::read_to_string(old.join("config.json")).unwrap(), "old settings");
        let note = backend.state_dir.join("kept.txt");
        std::fs::write(&note, "current demo work").unwrap();
        let (_, reopened) = build_in(Some(&state), false, true).unwrap();
        assert_eq!(reopened.state_dir, backend.state_dir);
        assert_eq!(std::fs::read_to_string(note).unwrap(), "current demo work");
    }

    #[test]
    fn demo_child_links_to_the_existing_rich_story() {
        let board = ticket_board(0);
        let (child, _) = board.ticket_with_comments(&TicketKey::parse(demo_keys::RESET_MAIL).unwrap()).unwrap();
        let parent = child.parent.expect("the reset mail ticket links to its parent Story");
        assert_eq!(parent.key.as_str(), demo_keys::DOCUMENT_KEY);
        let (story, comments) = board.ticket_with_comments(&parent.key).unwrap();
        assert_eq!(parent.kind, "Story");
        assert_eq!((parent.title, parent.kind, parent.url, parent.status), (story.title, story.kind, story.url, Some(story.status)));
        assert!(story.description.blocks.len() > 1 && !comments.is_empty());
    }

    #[test]
    fn demo_git_forges_and_ticket_boards_agree() {
        let (config, backend) = build().unwrap();
        validate_demo(&config, &backend).unwrap();
        let shop = config.repo("shop").unwrap();
        let drift = format!("feature/{}-99999-key-drift", demo_keys::SHOP_PROJECT);
        backend.runner.run(&hj_desk_core::git::git(&shop.path).args(["branch", &drift])).unwrap().ok().unwrap();
        assert!(validate_demo(&config, &backend).unwrap_err().to_string().contains(&drift));
    }
}
