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
    pub base: String,
    pub head: Option<String>,
    pub available_presets: Vec<String>,
    pub manual: Option<ExecutionChoice>,
    /// One editable ticket context per launch. Work mode and safety rules are not editable here.
    pub edited_prompts: Vec<Option<String>>,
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
            ensure!((2..=MAX_PARALLEL_STARTS).contains(&tickets.len()), "Select 2–{MAX_PARALLEL_STARTS} tickets for parallel branches");
            let mut keys = HashSet::new();
            ensure!(tickets.iter().all(|ticket| keys.insert(&ticket.key)), "Parallel branches require distinct Ticket keys");
            tickets.iter().map(std::slice::from_ref).collect()
        }
    };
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
            let prompt = auto_work::compose_prompt(&ticket_context, group, input.mode, &branch, read_only);
            ensure!(!prompt.contains('\0'), "The prompt cannot contain a NUL character");
            let create = if current_tree.is_some() {
                None
            } else {
                ensure!(!input.base.trim().is_empty(), "Choose a base branch");
                let dir = worktree_dir(repo, &branch);
                // An explicit -b never reuses/resets a branch or switches the main Worktree.
                let cmd = git(&repo.path);
                // Read-only Desks must not hand local checkout over to configured hooks.
                let cmd = if read_only { cmd.args(["-c", "core.hooksPath=/dev/null"]) } else { cmd };
                let cmd = cmd.args(["worktree", "add", "--no-track", "--no-guess-remote", "-b", &branch, "--"]).arg(dir.to_string_lossy()).arg(&input.base);
                Some(cmd)
            };
            let rationale = if input.manual.is_some() { "Manual override".into() } else { rationale };
            Ok(AutoWorkLaunch { item: planned_work_item(repo, &branch, keys, current_tree), agent, rationale, ticket_context, prompt, create })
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
    use super::lockable_ref;

    #[test]
    fn new_branch_reserves_lock_suffix_bytes_only_on_the_leaf() {
        assert!(lockable_ref(&format!("{}/{}", "x".repeat(255), "é".repeat(125))));
        assert!(!lockable_ref(&format!("{}/{}", "x".repeat(256), "é".repeat(125))));
        assert!(!lockable_ref(&format!("feature/{}x", "é".repeat(125))));
    }
}
