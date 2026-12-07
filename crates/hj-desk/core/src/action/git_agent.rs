//! Git with Agent: one agent in Herdr, given a Context Packet of the Graph around one branch,
//! so it starts the requested git work without surveying the repository first.
//!
//! The packet stays small on purpose. Facts the Snapshot already holds are taken
//! at plan time; the Graph, the ahead/behind counts and the working tree are
//! read with a few local git commands when the step runs, so they are current.

use super::*;
use crate::git;
use crate::run::Runner;
use anyhow::Context as _;
use std::fmt::Write as _;

/// Commits drawn in the packet's Graph; connector lines are cut at `GRAPH_LINES`.
const GRAPH_COMMITS: usize = 24;
const GRAPH_LINES: usize = 36;
const STATUS_LINES: usize = 16;
const LINE_BYTES: usize = 120;

/// What `git.agent` starts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitAgent {
    pub repo: PathBuf,
    /// Labels the agent's terminal; its Worktree is resolved when the step runs.
    pub item: WorkItem,
    pub agent: AgentSpec,
    pub(crate) packet: GitPacket,
    pub(crate) request: String,
}

/// The facts known at plan time.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct GitPacket {
    repo: String,
    /// The ref as the Graph names it, such as `feature/x` or `origin/feature/x`.
    rev: String,
    kind: &'static str,
    upstream: Option<String>,
    base: String,
    pull_request: Option<String>,
    tools: String,
    read_only: bool,
}

/// The facts read when the step runs.
#[derive(Debug, Default)]
struct Live {
    folder: PathBuf,
    /// The target is checked out in `folder`.
    here: bool,
    graph: String,
    base: Option<(u32, u32)>,
    upstream: Option<(u32, u32)>,
    merge_base: Option<String>,
    status: String,
}

fn find_agent<'a>(env: &'a Env, agent: &str) -> Result<&'a AgentSpec> {
    env.config.agents.iter().find(|spec| spec.name == agent && spec.name != "none").ok_or_else(|| anyhow!("no agent {agent:?}"))
}

fn build_packet(env: &Env, repo: &RepoEnv, item: &WorkItem, rev: String, kind: &'static str, upstream: Option<String>, base: String) -> GitPacket {
    let settings = env.config.repo(&repo.id);
    let read_only = settings.is_some_and(|settings| settings.read_only || env.config.desks.iter().any(|desk| desk.read_only && settings.in_desk(desk)));
    let pull_request = item.prs.iter().find(|pr| matches!(pr.state, PrState::Open | PrState::Draft)).map(|pr| {
        let draft = if pr.state == PrState::Draft { "draft " } else { "" };
        format!("#{} {draft}→ {} ({})", pr.id, pr.target, pr.url)
    });
    let tools = crate::packet::tools_line(&RepoContext::new(env.config, repo.forge.clone(), &item.tickets));
    GitPacket { repo: repo.id.clone(), rev, kind, upstream, base, pull_request, tools, read_only }
}

pub(super) fn plan(target: &Target, env: &Env, agent: &str, request: &str) -> Result<Vec<Step>> {
    let agent = find_agent(env, agent)?;
    let (repo, rev, kind, upstream, item) = match target {
        Target::Branch { repo, name, kind, upstream, .. } => {
            let repo = env.repo(repo)?;
            let branch = bare_branch(name, kind);
            let item = work_item_of(target, env).cloned().unwrap_or_else(|| planned_work_item(repo, branch, TicketKey::find_all(branch), None));
            let kind = if *kind == RefKind::Local { "local branch" } else { "remote branch" };
            (repo, name.clone(), kind, upstream.clone(), item)
        }
        Target::Worktree { repo, tree } => {
            let repo = env.repo(repo)?;
            let rev = tree.branch.clone().unwrap_or_else(|| tree.sha.clone());
            let item = work_item_of(target, env).cloned().unwrap_or_else(|| planned_work_item(repo, &rev, TicketKey::find_all(&rev), Some(tree.clone())));
            let upstream = item.local.as_ref().and_then(|branch| branch.upstream.clone());
            (repo, rev, if tree.branch.is_some() { "local branch" } else { "detached HEAD" }, upstream, item)
        }
        _ => bail!("a branch or worktree is needed"),
    };
    ensure!(!request.contains('\0'), "The git task cannot contain a NUL character");
    ensure!(request.len() <= 2048, "Keep the git task under 2 KB; the agent can ask for more in Herdr");
    let packet = build_packet(env, repo, &item, rev, kind, upstream, repo.base.clone());
    Ok(vec![Step::GitAgent(Box::new(GitAgent { repo: repo.path.clone(), item, agent: agent.clone(), packet, request: request.trim().to_owned() }))])
}

pub(super) fn plan_drop_pr(
    env: &Env,
    repo: &RepoEnv,
    (from, from_kind): (&str, &RefKind),
    (onto, onto_kind): (&str, &RefKind),
    answers: &Answers,
    agent: &str,
) -> Result<Vec<Step>> {
    let forge_tool = match &repo.forge {
        Some(ForgeRef::Bitbucket { .. }) => "simple-pr (Bitbucket)",
        Some(ForgeRef::Github { .. }) => "gh (GitHub)",
        None => bail!("no Bitbucket or GitHub remote"),
    };
    let agent = find_agent(env, agent)?;
    let target = required(answers, "target", "a target branch")?;
    let extra = answer(answers, "request").trim();
    ensure!(!extra.contains('\0'), "The instructions cannot contain a NUL character");

    let source = bare(from, from_kind);
    let item = env
        .items
        .iter()
        .find(|item| item.repo == repo.id && item.branch == source)
        .cloned()
        .unwrap_or_else(|| planned_work_item(repo, source, TicketKey::find_all(source), None));
    let kind = if *from_kind == RefKind::Local { "local branch" } else { "remote branch" };
    let upstream = item.local.as_ref().and_then(|branch| branch.upstream.clone());
    let base_rev = if target == bare(onto, onto_kind) { onto.to_owned() } else { target.to_owned() };

    let pr_kind = if checked(answers, "draft") { "draft pull request" } else { "pull request" };
    let push_prefix = if *from_kind == RefKind::Local { format!("Push `{source}` to `origin` if needed, then use") } else { "Use".into() };
    let mut request = format!(
        "{push_prefix} {forge_tool} to check for an existing PR and open a {pr_kind} from `{source}` into `{target}` with a clear title and Markdown description based on the commits and diff between `{base_rev}` and `{from}`."
    );
    if !extra.is_empty() {
        let _ = write!(request, "\n\nAdditional instructions:\n{extra}");
    }
    ensure!(request.len() <= 2048, "Keep the PR instructions under 2 KB; the agent can ask for more in Herdr");

    let packet = build_packet(env, repo, &item, from.to_owned(), kind, upstream, base_rev);
    Ok(vec![Step::GitAgent(Box::new(GitAgent { repo: repo.path.clone(), item, agent: agent.clone(), packet, request }))])
}

impl GitAgent {
    pub(crate) fn launch(&self, runner: &dyn Runner) -> Result<String> {
        let trees = git::worktrees(runner, &self.repo)?;
        let main = trees.iter().find(|tree| tree.is_main).context("no main Worktree for the Repository")?.path.clone();
        let planned = self.item.worktree.as_ref().map(|tree| tree.path.as_path());
        // Work where the branch is checked out; otherwise in the repository's own checkout.
        let own = trees.iter().find(|tree| Some(tree.path.as_path()) == planned || tree.branch.as_deref() == Some(self.item.branch.as_str()));
        let tree = own.or_else(|| trees.iter().find(|tree| tree.is_main)).context("no Worktree for the agent")?;
        let live = Live::read(runner, &self.repo, tree, own.is_some(), &self.packet);
        let mut item = self.item.clone();
        item.worktree = Some(tree.clone());
        let prompt = self.packet.prompt(&live, &self.request);
        herdr::start(runner, &self.agent, herdr::RepositoryWorktrees { main: &main, trees: &trees }, &item, &mut herdr::SpaceChoice::default(), || prompt)
    }
}

impl Live {
    fn read(runner: &dyn Runner, repo: &Path, tree: &Worktree, here: bool, packet: &GitPacket) -> Self {
        let read = |cmd: Cmd| runner.run(&cmd).ok().and_then(|out| out.ok().ok());
        let counts = |left: &str| {
            let range = format!("{left}...{}", packet.rev);
            let out = read(git(repo).args(["rev-list", "--left-right", "--count", &range, "--"]))?;
            let (behind, ahead) = out.trim().split_once('\t')?;
            Some((ahead.parse().ok()?, behind.parse().ok()?))
        };
        let mut graph = git(repo).args(["log", "--graph", "--oneline", "--decorate=short", "--ignore-missing"]).arg(format!("-n{GRAPH_COMMITS}"));
        graph = graph.arg(&packet.rev).args(packet.upstream.iter()).arg(&packet.base).arg("--");
        Self {
            folder: tree.path.clone(),
            here,
            graph: clip_lines(&read(graph).unwrap_or_default(), GRAPH_LINES),
            base: counts(&packet.base),
            upstream: packet.upstream.as_deref().and_then(counts),
            merge_base: read(git(repo).args(["merge-base", &packet.base, &packet.rev])).map(|sha| short(sha.trim()).to_owned()),
            status: clip_lines(&read(git(&tree.path).args(["status", "--short", "--branch"])).unwrap_or_default(), STATUS_LINES),
        }
    }
}

impl GitPacket {
    fn prompt(&self, live: &Live, request: &str) -> String {
        let Self { repo, rev, kind, upstream, base, pull_request, tools, read_only } = self;
        let folder = live.folder.display();
        let mut text = format!(
            "# Git with Agent\nRun git in {folder}. Everything below was read from the repository just now: rely on it instead of surveying the repository again.\n\nRepository: {repo}\nTarget: {rev} ({kind})\n"
        );
        if let Some(upstream) = upstream {
            let _ = writeln!(text, "Upstream: {upstream}{}", counts(live.upstream));
        }
        let merge_base = live.merge_base.as_deref().map_or_else(String::new, |sha| format!("; merge-base {sha}"));
        let _ = writeln!(text, "Base: {base}{}{merge_base}", counts(live.base));
        let checkout = if live.here { format!("{rev} is checked out here") } else { format!("{rev} is not checked out here; see the working tree below") };
        let _ = writeln!(text, "Checkout: {checkout}");
        if let Some(pr) = pull_request {
            let _ = writeln!(text, "Pull request: {pr}");
        }
        let _ = writeln!(text, "Tools: {tools}");
        let _ = writeln!(
            text,
            "\n## Graph (git log --graph --oneline --decorate: {rev}, {base}{})",
            upstream.as_deref().map_or(String::new(), |up| format!(", {up}"))
        );
        let _ = writeln!(text, "```text\n{}```", or_none(&live.graph));
        let _ = writeln!(text, "\n## Working tree (git status --short --branch)\n```text\n{}```", or_none(&live.status));
        text.push_str("\n## Rules\n- Run only what the task needs. Do not re-read what is listed above.\n");
        text.push_str("- Before you rewrite pushed history, force-push, delete a branch or discard uncommitted work, show the exact command and ask.\n");
        if *read_only {
            text.push_str("- Remote services are read-only here: do not push, and do not change pull requests.\n");
        }
        let _ = writeln!(text, "- Finish with one line: what changed and where {rev} points now.");
        text.push_str("\n## Task\n");
        text.push_str(if request.is_empty() { "None yet. Reply only \"Ready.\" and wait for the git task." } else { request });
        text.push('\n');
        text
    }
}

fn counts(counts: Option<(u32, u32)>) -> String {
    counts.map_or_else(String::new, |(ahead, behind)| format!(" (target is {ahead} ahead, {behind} behind)"))
}

fn or_none(block: &str) -> &str {
    if block.is_empty() { "(nothing read)\n" } else { block }
}

/// At most `max` lines of at most `LINE_BYTES` each, so one huge subject cannot crowd out the rest.
fn clip_lines(text: &str, max: usize) -> String {
    let mut out = String::new();
    let lines: Vec<&str> = text.lines().collect();
    for line in lines.iter().take(max) {
        out.push_str(&line[..line.floor_char_boundary(LINE_BYTES.min(line.len()))]);
        out.push('\n');
    }
    if lines.len() > max {
        let _ = writeln!(out, "… {} more lines", lines.len() - max);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn packet(read_only: bool) -> GitPacket {
        GitPacket {
            repo: "shop".into(),
            rev: "feature/ABC-1-login".into(),
            kind: "local branch",
            upstream: Some("origin/feature/ABC-1-login".into()),
            base: "dev".into(),
            pull_request: Some("#7 → dev (https://example.test/pr/7)".into()),
            tools: "tracker — none configured; forge — gh (GitHub)".into(),
            read_only,
        }
    }

    fn live() -> Live {
        Live {
            folder: "/work/shop.worktrees/feature-ABC-1-login".into(),
            here: true,
            graph: "* abc1234 (HEAD -> feature/ABC-1-login) Fix login\n* def5678 (dev) Release\n".into(),
            base: Some((1, 3)),
            upstream: Some((1, 0)),
            merge_base: Some("def5678".into()),
            status: "## feature/ABC-1-login...origin/feature/ABC-1-login [ahead 1]\n M src/a.ts\n".into(),
        }
    }

    #[test]
    fn the_packet_carries_the_graph_and_counts_and_starts_the_task_at_once() {
        let prompt = packet(false).prompt(&live(), "Rebase onto dev and push with lease");
        for text in [
            "Run git in /work/shop.worktrees/feature-ABC-1-login.",
            "Target: feature/ABC-1-login (local branch)",
            "Upstream: origin/feature/ABC-1-login (target is 1 ahead, 0 behind)",
            "Base: dev (target is 1 ahead, 3 behind); merge-base def5678",
            "Checkout: feature/ABC-1-login is checked out here",
            "Pull request: #7 → dev",
            "* abc1234 (HEAD -> feature/ABC-1-login) Fix login",
            " M src/a.ts",
            "show the exact command and ask",
            "## Task\nRebase onto dev and push with lease\n",
        ] {
            assert!(prompt.contains(text), "missing {text:?}:\n{prompt}");
        }
        assert!(!prompt.contains("read-only"));
        assert!(prompt.len() < 2048, "the packet stays small: {} bytes", prompt.len());
    }

    #[test]
    fn an_empty_task_waits_and_a_read_only_repository_forbids_pushes() {
        let prompt = packet(true).prompt(&Live { here: false, graph: String::new(), ..live() }, "");
        assert!(prompt.contains("feature/ABC-1-login is not checked out here"));
        assert!(prompt.contains("```text\n(nothing read)\n```"));
        assert!(prompt.contains("do not push"));
        assert!(prompt.ends_with("## Task\nNone yet. Reply only \"Ready.\" and wait for the git task.\n"));
    }

    #[test]
    fn long_reads_are_clipped_by_line_count_and_width() {
        let wide = format!("{}é\n", "x".repeat(LINE_BYTES - 1));
        let clipped = clip_lines(&wide.repeat(GRAPH_LINES + 4), GRAPH_LINES);
        assert_eq!(clipped.lines().count(), GRAPH_LINES + 1);
        assert!(clipped.lines().all(|line| line.len() <= LINE_BYTES));
        assert!(clipped.ends_with("… 4 more lines\n"));
    }
}
