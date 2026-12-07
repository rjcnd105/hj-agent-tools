//! Menu groups that several Targets offer. Each group is defined once here, so
//! every menu that shows it reads and behaves the same way.

use super::*;

/// Opens the Start with Agent dialog on a branch.
pub const START_WITH_AGENT: &str = "work.start-agent";
/// Starts an agent with a Context Packet of the Graph around a branch, for one git task.
pub const GIT_AGENT: &str = "git.agent";
/// Starts an agent in Herdr to push (if needed) and open a pull request between two dropped branches.
pub const DROP_PR_AGENT: &str = "drop.pr-agent";

const OPEN_WITH: &str = "Open with";
const GO_TO_AGENT: &str = "Go to agent";
const ASK_AGENT: &str = "Ask agent";
pub(super) const ASK_AGENT_BLOCKED: &str = "blocked: reply in Herdr";
const GIT_WITH_AGENT: &str = "Git with Agent";
const START_PR_WITH_AGENT: &str = "Start pull request with Agent";
const NO_AGENT: &str = "no agent command in settings";

/// What an "Open with" submenu opens.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Opened {
    Folder,
    File,
}

/// Editors first, then the system's own ways to open the path, all under "Open with".
/// `binding` points a Ticket's item at one Work Item; it is empty for the Target's own path.
pub(super) fn open_with_items(menu: &mut Menu, env: &Env, binding: &str, opened: Opened) {
    for editor in &env.config.editors {
        menu.add(format!("open.editor:{}{binding}", editor.name), format!("Open in {}", editor.name)).under(OPEN_WITH);
    }
    match opened {
        Opened::Folder => menu.add(format!("open.herdr{binding}"), "Open terminal in Herdr").under(OPEN_WITH),
        Opened::File => menu.add("open.default", "Default program").under(OPEN_WITH),
    };
    menu.add(format!("open.finder{binding}"), "Reveal in Finder").under(OPEN_WITH);
}

/// Go to and Ask for the agents at work on a Target. One agent gets one item of each;
/// several get one "Go to agent" and one "Ask agent" submenu that name each agent.
pub(super) fn running_agent_items(menu: &mut Menu, agents: &[&Terminal]) {
    let one = agents.len() == 1;
    for agent in agents {
        let (name, status) = (agent.agent.as_deref().unwrap_or("agent"), agent.status.as_deref().unwrap_or("live"));
        let item = menu.add(
            format!("agent.focus:{}", agent.address),
            if one { format!("{GO_TO_AGENT} ({name}, {status})") } else { format!("{name} ({}, {status})", agent.address) },
        );
        if !one {
            item.under(GO_TO_AGENT);
        }
    }
    for agent in agents {
        let name = agent.agent.as_deref().unwrap_or("agent");
        let item = menu
            .add(format!("agent.ask:{}", agent.address), if one { format!("{ASK_AGENT}…") } else { format!("{name} ({})…", agent.address) })
            .ask(vec![Field { kind: FieldKind::Multiline, ..text("text", "Message", "") }])
            .disabled_if((agent.status.as_deref() == Some("blocked")).then_some(ASK_AGENT_BLOCKED));
        if !one {
            item.under(ASK_AGENT);
        }
    }
}

/// The two ways to put an agent on a branch: start work on it, or hand it one git task.
/// `branch` is `None` on a detached HEAD, which Start with Agent cannot work on.
pub(super) fn agent_launch_items(menu: &mut Menu, env: &Env, branch: Option<&str>) {
    let agents: Vec<&AgentSpec> = env.config.agents.iter().filter(|agent| agent.name != "none").collect();
    let why = if agents.is_empty() { Some(NO_AGENT) } else { branch.is_none().then_some("a detached HEAD has no branch to work on") };
    menu.add(START_WITH_AGENT, "Start with Agent…").disabled_if(why);
    let request = || vec![Field { kind: FieldKind::Multiline, ..text("request", "Git task (empty: type it in Herdr once the agent is ready)", "") }];
    match agents.as_slice() {
        [] => {
            menu.add(GIT_AGENT, format!("{GIT_WITH_AGENT}…")).disabled_if(Some(NO_AGENT));
        }
        [agent] => {
            menu.add(format!("{GIT_AGENT}:{}", agent.name), format!("{GIT_WITH_AGENT}…")).ask(request());
        }
        agents => {
            for agent in agents {
                menu.add(format!("{GIT_AGENT}:{}", agent.name), format!("{}…", agent.name)).under(GIT_WITH_AGENT).ask(request());
            }
        }
    }
}

/// Agent-backed pull request creation when dragging one branch onto another.
pub(super) fn drop_pr_agent_items(menu: &mut Menu, env: &Env, repo: &RepoEnv, from: &str, to: &str, to_kind: &RefKind) {
    let agents: Vec<&AgentSpec> = env.config.agents.iter().filter(|agent| agent.name != "none").collect();
    let label = format!("Start a pull request from {from} to {to} with Agent");
    if repo.forge.is_none() {
        menu.add(DROP_PR_AGENT, format!("{label}…")).disabled_if(Some("no Bitbucket or GitHub remote"));
        return;
    }
    let form = || {
        vec![
            branch_field("target", "Target branch", &repo.id, BranchScope::All, bare(to, to_kind)),
            check("draft", "Open as draft", false),
            Field { kind: FieldKind::Multiline, ..text("request", "Instructions (optional)", "") },
        ]
    };
    match agents.as_slice() {
        [] => {
            menu.add(DROP_PR_AGENT, format!("{label}…")).disabled_if(Some(NO_AGENT));
        }
        [agent] => {
            menu.add(format!("{DROP_PR_AGENT}:{}", agent.name), format!("{label}…")).ask(form());
        }
        agents => {
            for agent in agents {
                menu.add(format!("{DROP_PR_AGENT}:{}", agent.name), format!("{}…", agent.name)).under(START_PR_WITH_AGENT).ask(form());
            }
        }
    }
}
