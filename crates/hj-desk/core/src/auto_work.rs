//! Pure sizing and Context Packet rules for Start with Agent.

use crate::run::Cmd;
use crate::ticket::{Ticket, TicketKey};
use crate::workitem::slug;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt::Write as _;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum WorkMode {
    #[default]
    Combined,
    CurrentBranch,
    Parallel,
    /// An existing branch picked in the Graph, Worktrees or Work, in its own worktree.
    Branch,
}

impl WorkMode {
    pub fn creates_worktree(self, combined_choice: bool) -> bool {
        match self {
            Self::Combined => combined_choice,
            Self::CurrentBranch | Self::Branch => false,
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
        WorkMode::Branch => ("Existing branch", format!("Work on the existing branch `{branch}` in its own worktree. Do not create or switch branches.")),
    };
    let mut rules = format!("# Work mode: {heading}\n{instruction}\n");
    if mode == WorkMode::CurrentBranch && tickets.len() > 1 {
        // The launcher does not create branches/worktrees. Workers isolate their own changes if needed.
        let _ = writeln!(
            rules,
            "Work all tickets in parallel, not one by one. Dispatch parallel subagents with disjoint file ownership, or use isolated temporary worktrees for workers that need them. Do not let workers stage or commit concurrently in the current checkout. Then land each ticket on `{branch}` as a separate, atomic commit, one after another. Stage only that ticket’s exact files or hunks; never use `git add -A`. Serialize only overlapping-file merges when two tickets touch the same file."
        );
    }
    if mode != WorkMode::Combined && !tickets.is_empty() {
        let examples = tickets.iter().map(|ticket| format!("`[{}] …`", ticket.key)).collect::<Vec<_>>().join(", ");
        let _ = writeln!(rules, "Format commits as `[KEY] <summary>` using the key of the ticket the commit addresses: {examples}.");
    }
    rules
}

const READ_ONLY: &str = "Jira, Bitbucket and other remote services are read-only. Work locally only: do not change ticket status, add comments, push, or create or modify pull requests.";

/// How much of each description a started agent gets in its first prompt.
const EXCERPT_CHARS: usize = 360;

/// Empty without Tickets: a branch started without them takes its task from the prompt alone.
pub fn ticket_context(tickets: &[Ticket]) -> String {
    if tickets.is_empty() {
        return String::new();
    }
    let mut prompt = String::from("## Tickets\n");
    for ticket in tickets {
        let title = ticket.title.split_whitespace().collect::<Vec<_>>().join(" ");
        let description = ticket.description.plain_text();
        let excerpt = description.split_whitespace().collect::<Vec<_>>().join(" ");
        let cut = excerpt.char_indices().nth(EXCERPT_CHARS).map(|(index, _)| index);
        let excerpt = match cut {
            _ if excerpt.is_empty() => "Not in the snapshot; consult the linked ticket if needed.".to_owned(),
            Some(end) => format!("{}… (cut; the full description is in the ticket)", &excerpt[..end]),
            None => excerpt,
        };
        let kind = if ticket.kind.is_empty() { "Unknown type" } else { &ticket.kind };
        let link = if ticket.url.is_empty() { "No link" } else { &ticket.url };
        let _ = writeln!(prompt, "- **{}**: {title}\n  {kind} · {} · {link}\n  {excerpt}", ticket.key, ticket.status.name);
    }
    prompt.push_str("\n## Verification\nRun the focused checks for the change and report results or blockers. Preserve unrelated work.\n");
    prompt
}

/// Branch name summaries the Branch Naming generator wrote from the Tickets' titles and
/// descriptions: one for a branch that carries every Ticket, and one per Ticket for Parallel.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct BranchSummaries {
    pub all: Option<String>,
    pub each: BTreeMap<TicketKey, String>,
}

impl BranchSummaries {
    /// What names the branch for `group` in `mode`; `None` falls back to the title.
    pub fn for_group(&self, mode: WorkMode, group: &[Ticket]) -> Option<&str> {
        match (mode, group) {
            (WorkMode::Parallel, [ticket]) => self.each.get(&ticket.key).map(String::as_str),
            _ => self.all.as_deref(),
        }
    }

    /// Reads `ALL: <summary>` and `<KEY>: <summary>` lines. A lone unlabelled line is `ALL`.
    /// Each summary becomes a slug without the Ticket keys an Agent may have repeated.
    pub fn parse(output: &str, tickets: &[Ticket], max: usize) -> Self {
        let keys = tickets.iter().map(|ticket| ticket.key.as_str().to_ascii_lowercase()).collect::<Vec<_>>();
        let clean = |text: &str| {
            let mut words = slug(text, usize::MAX);
            while let Some(rest) = keys.iter().find_map(|key| words.strip_prefix(key.as_str()).filter(|rest| rest.is_empty() || rest.starts_with('-'))) {
                words = rest.trim_start_matches('-').to_owned();
            }
            Some(slug(&words, max)).filter(|words| !words.is_empty())
        };
        let lines = output.lines().map(|line| line.trim().trim_start_matches(['-', '*', '`']).trim().trim_end_matches('`')).filter(|line| !line.is_empty());
        let mut summaries = Self::default();
        let mut unlabelled = Vec::new();
        for line in lines {
            let Some((label, text)) = line.split_once(':') else {
                unlabelled.push(line);
                continue;
            };
            let label = label.trim().trim_matches(['*', '`']);
            if label.eq_ignore_ascii_case("all") {
                summaries.all = clean(text);
            } else if let Some(ticket) = tickets.iter().find(|ticket| ticket.key.as_str().eq_ignore_ascii_case(label)) {
                if let Some(text) = clean(text) {
                    summaries.each.insert(ticket.key.clone(), text);
                }
            } else {
                unlabelled.push(line);
            }
        }
        if summaries.all.is_none() && summaries.each.is_empty() && unlabelled.len() == 1 {
            summaries.all = clean(unlabelled[0]);
        }
        summaries
    }
}

/// How far into each description the generator reads.
const SUMMARY_DESCRIPTION_CHARS: usize = 2000;

/// Asks `generator` to summarize the Tickets for a branch name: the Tickets on stdin,
/// the prompt as the last argument. `None` without a generator or Tickets.
pub fn branch_summary_cmd(generator: &[String], tickets: &[Ticket], max: usize) -> Option<Cmd> {
    let (program, args) = generator.split_first()?;
    if tickets.is_empty() {
        return None;
    }
    let mut prompt = format!(
        "Name a git branch for the work in the Tickets on stdin. Read each Ticket's title and description, then summarize the change in English as lowercase words joined by dashes, at most {max} characters, without Ticket keys or a prefix. Print `ALL: <summary>` for all Tickets together"
    );
    if tickets.len() > 1 {
        prompt.push_str(", then `<KEY>: <summary>` on its own line for each Ticket");
    }
    prompt.push_str(". Print nothing else.");
    let mut input = String::new();
    for ticket in tickets {
        let description = ticket.description.plain_text();
        let end = description.char_indices().nth(SUMMARY_DESCRIPTION_CHARS).map_or(description.len(), |(index, _)| index);
        let kind = if ticket.kind.is_empty() { "Unknown type" } else { &ticket.kind };
        let _ = writeln!(input, "## {}\nTitle: {}\nType: {kind}\n\n{}\n", ticket.key, ticket.title.trim(), description[..end].trim());
    }
    Some(Cmd::new(program).args(args).arg(prompt).stdin(input))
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
    use crate::ticket::{BodyBlock, BodySpan, TicketBody};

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
    fn branch_summaries_read_labelled_lines_and_drop_repeated_keys() {
        let tickets = [ticket("GMN-3402", "FE 작업", "할 일", None), ticket("GMN-3403", "BE 작업", "할 일", None)];
        let output = "Here you go:\n- **ALL**: `Coupon list filter UI and API`\ngmn-3402: gmn-3402-feature/coupon-filter-ui\nGMN-34021: ignored\n";
        let summaries = BranchSummaries::parse(output, &tickets, 40);
        assert_eq!(summaries.all.as_deref(), Some("coupon-list-filter-ui-and-api"));
        assert_eq!(summaries.each.get(&tickets[0].key).map(String::as_str), Some("feature-coupon-filter-ui"));
        assert_eq!(summaries.each.len(), 1, "a key that only starts like one is not a Ticket");
        assert_eq!(summaries.for_group(WorkMode::Combined, &tickets), summaries.all.as_deref());
        assert_eq!(summaries.for_group(WorkMode::Parallel, &tickets[1..]), None, "Parallel never reuses the summary for all Tickets");

        let lone = BranchSummaries::parse("\n  Add coupon filter to the admin list  \n", &tickets[..1], 20);
        assert_eq!(lone.all.as_deref(), Some("add-coupon-filter-to"));
        for nothing in ["", "GMN-3402", "ALL: 쿠폰 필터", "one\ntwo"] {
            assert_eq!(BranchSummaries::parse(nothing, &tickets[..1], 40), BranchSummaries::default(), "{nothing:?}");
        }
    }

    #[test]
    fn branch_summary_cmd_sends_descriptions_on_stdin_and_the_prompt_last() {
        let mut first = ticket("GMN-3402", "FE 작업", "할 일", None);
        first.description = TicketBody { blocks: vec![BodyBlock::Paragraph { spans: vec![BodySpan::Text { text: "쿠폰 목록에 필터 추가".into() }] }] };
        let tickets = [first, ticket("GMN-3403", "BE 작업", "할 일", None)];
        let generator = ["claude", "-p", "--tools", ""].map(str::to_owned);
        assert_eq!(branch_summary_cmd(&[], &tickets, 40), None);
        assert_eq!(branch_summary_cmd(&generator, &[], 40), None);
        let one = branch_summary_cmd(&generator, &tickets[..1], 40).unwrap();
        assert!(!one.args.last().unwrap().contains("<KEY>"), "one Ticket needs only ALL");
        let cmd = branch_summary_cmd(&generator, &tickets, 40).unwrap();
        assert_eq!(cmd.argv()[..4], ["claude", "-p", "--tools", ""]);
        let prompt = cmd.args.last().unwrap();
        for text in ["at most 40 characters", "`ALL: <summary>`", "`<KEY>: <summary>`"] {
            assert!(prompt.contains(text), "missing {text}: {prompt}");
        }
        let stdin = cmd.stdin.as_deref().unwrap();
        for text in ["## GMN-3402\nTitle: FE 작업\nType: Task", "쿠폰 목록에 필터 추가", "## GMN-3403"] {
            assert!(stdin.contains(text), "missing {text}: {stdin}");
        }
    }

    #[test]
    fn a_cut_description_says_so() {
        let described = |text: String| {
            let mut one = ticket("ABC-241", "Tweak copy", "To do", None);
            one.description = TicketBody { blocks: vec![BodyBlock::Paragraph { spans: vec![BodySpan::Text { text }] }] };
            ticket_context(&[one])
        };
        assert!(described("가".repeat(EXCERPT_CHARS + 1)).contains(&format!("{}… (cut;", "가".repeat(EXCERPT_CHARS))));
        assert!(!described("가".repeat(EXCERPT_CHARS)).contains("(cut;"));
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
