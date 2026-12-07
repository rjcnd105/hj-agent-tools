//! Pure sizing and Context Packet rules for Start with Agent.

use crate::ticket::Ticket;
use serde::{Deserialize, Serialize};
use std::fmt::Write as _;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum WorkMode {
    #[default]
    Combined,
    CurrentBranch,
    Parallel,
}

impl WorkMode {
    pub fn creates_worktree(self, combined_choice: bool) -> bool {
        match self {
            Self::Combined => combined_choice,
            Self::CurrentBranch => false,
            Self::Parallel => true,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ExecutionChoice {
    SingleAgent(String),
    TeamPreset(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkRecommendation {
    pub choice: ExecutionChoice,
    pub rationale: String,
    pub prompt: String,
}

#[derive(Clone, Copy)]
enum Scope {
    Small,
    Bug,
    Architecture,
    Delivery(&'static str),
}

impl Scope {
    fn of(tickets: &[Ticket], repo_count: usize) -> Self {
        if tickets.len() > 1 {
            return Self::Delivery("Multiple tickets share one branch");
        }
        if repo_count > 1 {
            return Self::Delivery("The project maps to multiple repositories");
        }
        let Some(ticket) = tickets.first() else { return Self::Small };
        let description = ticket.description.plain_text();
        let text = format!("{} {description}", ticket.title).to_lowercase();
        let words = text.split(|ch: char| !ch.is_alphanumeric()).collect::<Vec<_>>();
        let has = |signals: &[&str]| signals.iter().any(|signal| words.contains(signal));
        let kind = ticket.kind.trim().to_ascii_lowercase();
        if has(&["architecture", "migration", "refactor", "redesign"]) || text.contains("design review") {
            return Self::Architecture;
        }
        if kind == "bug" || has(&["crash", "crashes", "error", "regression", "bug"]) {
            return Self::Bug;
        }
        if kind == "epic" || text.contains("cross-team") || text.contains("cross-service") || text.contains("multiple components") {
            return Self::Delivery("Work spans multiple areas");
        }
        if kind != "sub-task" && kind != "subtask" && (description.chars().count() >= 240 || ticket.description.blocks.len() >= 4) {
            return Self::Delivery("The ticket has a detailed specification");
        }
        Self::Small
    }
}

pub fn recommend_execution(
    tickets: &[Ticket],
    mode: WorkMode,
    repo_count: usize,
    available_presets: &[String],
    default_agent: &str,
    read_only_tracker: bool,
) -> WorkRecommendation {
    let (choice, rationale) = recommend_staffing(tickets, mode, repo_count, available_presets, default_agent);
    let branch = if mode == WorkMode::CurrentBranch { "{current_branch}" } else { "{branch}" };
    let prompt = compose_prompt(&ticket_context(tickets), tickets, mode, branch, mode.creates_worktree(true), read_only_tracker);
    WorkRecommendation { choice, rationale, prompt }
}

pub(crate) fn recommend_staffing(
    tickets: &[Ticket],
    mode: WorkMode,
    repo_count: usize,
    available_presets: &[String],
    default_agent: &str,
) -> (ExecutionChoice, String) {
    // Parallel is planned per ticket; this recommendation is for one launch.
    const DELIVERY: &[&str] = &["jira-ticket-delivery", "web-feature-squad"];
    let (presets, reason): (&[&str], _) = match Scope::of(tickets, repo_count) {
        Scope::Delivery(_) if mode == WorkMode::CurrentBranch && tickets.len() > 1 => {
            let small_or_bug = tickets.iter().all(|ticket| matches!(Scope::of(std::slice::from_ref(ticket), 1), Scope::Small | Scope::Bug));
            let options = if small_or_bug { &["sentry-batch-fix", "jira-ticket-delivery", "web-feature-squad"][..] } else { DELIVERY };
            (options, "Multiple tickets need parallel workers")
        }
        Scope::Small => (&[], "Small single-ticket scope"),
        Scope::Bug => (&["bugfix-triage"], "Bug investigation & regression check"),
        Scope::Architecture => (&["arch-plan-review"], "Structural / architecture scope"),
        Scope::Delivery(reason) => (DELIVERY, reason),
    };
    match presets.iter().find(|preset| available_presets.iter().any(|installed| installed == **preset)) {
        Some(preset) => (ExecutionChoice::TeamPreset((*preset).to_owned()), format!("{reason} — {preset} team")),
        None => {
            let note = if presets.is_empty() {
                "starting a single agent directly (no team overhead)"
            } else if mode == WorkMode::CurrentBranch && tickets.len() > 1 {
                "no parallel team is installed; one agent coordinates parallel workers"
            } else {
                "matching team is not installed; starting a single agent"
            };
            (ExecutionChoice::SingleAgent(default_agent.to_owned()), format!("{reason} — {note}"))
        }
    }
}

fn work_rules(tickets: &[Ticket], mode: WorkMode, branch: &str, create_worktree: bool) -> String {
    let (heading, instruction) = match mode {
        WorkMode::Combined => {
            let checkout = if create_worktree { "Use the new worktree for this branch." } else { "Use the existing checkout, now switched to this branch." };
            ("One branch", format!("Work together on shared branch `{branch}` covering all listed tickets. {checkout}"))
        }
        WorkMode::CurrentBranch => {
            let boundary = if tickets.len() > 1 {
                "Keep this checkout on the current branch; do not create separate delivery branches."
            } else {
                "Do not switch or create a branch or worktree."
            };
            ("Current branch", format!("Work directly on the current branch `{branch}` in this repository. {boundary}"))
        }
        WorkMode::Parallel => {
            ("Parallel branches", format!("Work only on this ticket in its dedicated branch `{branch}` and worktree. Do not modify sibling worktrees."))
        }
    };
    let mut rules = format!("# Work mode: {heading}\n{instruction}\n");
    if mode == WorkMode::CurrentBranch && tickets.len() > 1 {
        // The launcher does not create branches/worktrees. Workers isolate their own changes if needed.
        let _ = writeln!(
            rules,
            "Work all tickets in parallel, not one by one. Dispatch parallel subagents with disjoint file ownership, or use isolated temporary worktrees for workers that need them. Do not let workers stage or commit concurrently in the current checkout. Then land each ticket on `{branch}` as a separate, atomic commit, one after another. Stage only that ticket’s exact files or hunks; never use `git add -A`. Serialize only overlapping-file merges when two tickets touch the same file."
        );
    }
    if mode != WorkMode::Combined {
        let examples = tickets.iter().map(|ticket| format!("`[{}] …`", ticket.key)).collect::<Vec<_>>().join(", ");
        let _ = writeln!(rules, "Format commits as `[KEY] <summary>` using the key of the ticket the commit addresses: {examples}.");
    }
    rules
}

const READ_ONLY: &str = "Jira, Bitbucket and other remote services are read-only. Work locally only: do not change ticket status, add comments, push, or create or modify pull requests.";

pub fn ticket_context(tickets: &[Ticket]) -> String {
    let mut prompt = String::from("## Tickets\n");
    for ticket in tickets {
        let title = ticket.title.split_whitespace().collect::<Vec<_>>().join(" ");
        let description = ticket.description.plain_text();
        let excerpt = description.split_whitespace().collect::<Vec<_>>().join(" ");
        let end = excerpt.char_indices().nth(360).map_or(excerpt.len(), |(index, _)| index);
        let excerpt = if excerpt.is_empty() { "Not in the snapshot; consult the linked ticket if needed." } else { &excerpt[..end] };
        let kind = if ticket.kind.is_empty() { "Unknown type" } else { &ticket.kind };
        let link = if ticket.url.is_empty() { "No link" } else { &ticket.url };
        let _ = writeln!(prompt, "- **{}**: {title}\n  {kind} · {} · {link}\n  {excerpt}", ticket.key, ticket.status.name);
    }
    prompt.push_str("\n## Verification\nRun the focused checks for the change and report results or blockers. Preserve unrelated work.\n");
    prompt
}

/// Handoff to an existing checkout: never imply that this dialog will create a branch.
pub fn existing_agent_prompt(context: &str, tickets: &[Ticket]) -> String {
    let mut rules =
        String::from("## Work in the existing checkout\nVerify that this checkout matches the Tickets before editing. Do not create a branch or Worktree.\n");
    let keys = tickets.iter().map(|ticket| format!("`[{}] …`", ticket.key)).collect::<Vec<_>>().join(", ");
    let _ = writeln!(rules, "Format commits as `[KEY] <summary>` using the matching Ticket key: {keys}.");
    let _ = writeln!(rules, "{READ_ONLY}\n\n{context}");
    rules
}

pub(crate) fn compose_prompt(context: &str, tickets: &[Ticket], mode: WorkMode, branch: &str, create_worktree: bool, read_only: bool) -> String {
    // Generate the authoritative execution rules once from the final Work Mode and checkout.
    let mut prompt = work_rules(tickets, mode, branch, create_worktree);
    if read_only {
        let _ = writeln!(prompt, "{READ_ONLY}");
    }
    prompt.push('\n');
    prompt.push_str(context);
    prompt
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixture::ticket;

    const TEAM_IDS: &[&str] = &["bugfix-triage", "arch-plan-review", "jira-ticket-delivery", "web-feature-squad"];

    #[test]
    fn sizes_ticket_scope_with_only_installed_presets() {
        let presets = TEAM_IDS.iter().map(ToString::to_string).collect::<Vec<_>>();
        let mut first = ticket("ABC-241", "Tweak copy", "To do", None);
        let second = ticket("ABC-448", "Update a label", "Open", None);
        let expect = |tickets: &[Ticket], installed: &[String], choice| {
            let result = recommend_execution(tickets, WorkMode::Combined, 1, installed, "pi", false);
            assert_eq!(result.choice, choice);
            assert!(!result.rationale.contains('\n'));
        };
        expect(std::slice::from_ref(&first), &presets, ExecutionChoice::SingleAgent("pi".into()));
        first.kind = "Bug".into();
        expect(std::slice::from_ref(&first), &presets, ExecutionChoice::TeamPreset("bugfix-triage".into()));
        expect(std::slice::from_ref(&first), &presets[1..], ExecutionChoice::SingleAgent("pi".into()));
        first.title = "Plan schema migration".into();
        expect(std::slice::from_ref(&first), &presets, ExecutionChoice::TeamPreset("arch-plan-review".into()));
        expect(&[first.clone(), second.clone()], &presets, ExecutionChoice::TeamPreset("jira-ticket-delivery".into()));
        expect(&[first, second], &presets[3..], ExecutionChoice::TeamPreset("web-feature-squad".into()));
    }

    #[test]
    fn current_branch_prefers_parallel_team_and_keeps_landing_protocol_for_a_single_coordinator() {
        let tickets = [ticket("ABC-241", "Tweak copy", "To do", None), ticket("ABC-448", "Update a label", "Open", None)];
        let installed = ["jira-ticket-delivery".into(), "sentry-batch-fix".into()];
        for (presets, choice) in [
            (&installed[..], ExecutionChoice::TeamPreset("sentry-batch-fix".into())),
            (&installed[..1], ExecutionChoice::TeamPreset("jira-ticket-delivery".into())),
            (&[][..], ExecutionChoice::SingleAgent("pi".into())),
        ] {
            let rec = recommend_execution(&tickets, WorkMode::CurrentBranch, 1, presets, "pi", false);
            assert_eq!(rec.choice, choice);
            for protocol in [
                "all tickets in parallel",
                "disjoint file ownership",
                "isolated temporary worktrees",
                "atomic commit, one after another",
                "exact files or hunks",
                "never use `git add -A`",
                "overlapping-file merges",
                "`[KEY] <summary>`",
                "[ABC-241]",
                "[ABC-448]",
            ] {
                assert!(rec.prompt.contains(protocol), "missing {protocol}: {}", rec.prompt);
            }
        }
    }

    #[test]
    fn current_branch_prompt_names_every_commit_prefix_and_keeps_read_only_after_edits() {
        let tickets = [ticket("ABC-241", "Tweak copy", "To do", None), ticket("ABC-448", "Update a label", "Open", None)];
        let generated = compose_prompt(&ticket_context(&tickets), &tickets, WorkMode::CurrentBranch, "main", false, true);
        let edited = compose_prompt("Run the local tests.", &tickets, WorkMode::CurrentBranch, "main", false, true);
        for prompt in [generated, edited] {
            for text in ["current branch `main`", "`[KEY] <summary>`", "`[ABC-241]", "`[ABC-448]", READ_ONLY] {
                assert!(prompt.contains(text), "missing {text}: {prompt}");
            }
        }
    }
}
