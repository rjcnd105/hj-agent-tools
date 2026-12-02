use super::{AgentSpec, ViewAgentLimit, run_agent_cmd};
use crate::config::DeskTracker;
use crate::run::{Cmd, Runner};
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use std::path::Path;

pub const VIEW_LABEL: &str = "hj-desk.view";

pub struct ViewTask<'a> {
    pub exe: &'a Path,
    pub config: &'a Path,
    pub desk: &'a str,
    pub tracker: &'a DeskTracker,
    pub request: &'a str,
}

fn quoted(word: &str) -> String {
    format!("\"{}\"", word.replace(['\n', '\r'], " ").replace('\\', "\\\\").replace('"', "\\\"").replace('$', "\\$").replace('`', "\\`"))
}

fn commands(task: &ViewTask<'_>, limit: ViewAgentLimit) -> Result<[String; 2]> {
    let exe = task.exe.to_str().context("The hj-desk path is not valid text")?;
    let config = task.config.to_str().context("The settings path is not valid text")?;
    for path in [exe, config] {
        ensure!(!path.contains(['\n', '\r']), "The hj-desk and settings paths must fit on one line");
        if limit != ViewAgentLimit::TaskOnly {
            ensure!(
                !path.contains(['\'', '"', '(', ')', '*', '?']),
                "A tool-limited agent cannot start with quotes, parentheses or wildcards in the hj-desk or settings path"
            );
        }
    }
    let prefix = format!("{} --config {} view", quoted(exe), quoted(config));
    Ok([format!("{prefix} test"), format!("{prefix} add --new")])
}

pub fn view_agent_cmd(spec: &AgentSpec, cwd: &Path, task: &ViewTask<'_>) -> Result<Cmd> {
    ensure!(spec.argv.first().is_some_and(|program| !program.trim().is_empty()), "No agent command in Settings");
    let [test, add] = commands(task, spec.view_limit)?;
    let lang = match task.tracker.tracker {
        crate::config::Tracker::Jira { .. } => "JQL",
        crate::config::Tracker::Linear { .. } => "Linear IssueFilter as JSON",
    };
    let desk = quoted(task.desk);
    let tracker = &task.tracker.id;
    let instructions = format!(
        "Write one hj-desk view for the desk {desk}.\n\nThe owner wants:\n{}\n\nTracker: {tracker} ({}). Query language: {lang}.\n\n\
         Rules:\n\
         - Read only. Never create, edit, move, assign or comment on a ticket, and never write to any tracker, forge or chat.\n\
         - Use no tracker tool or connector of your own.\n\
         - Test a query only with:\n  {test} --desk {desk} --tracker {tracker} --query '<query>'\n\
         - Save the view only with:\n  {add} --desk {desk} --tracker {tracker} --name \"<short tab name>\" --query '<query>'\n\
         - Do not edit the settings file by hand. Do not change or remove any other view.\n\
         - Stop when the command prints \"added view <id>\". Print that line as your last message.",
        task.request,
        task.tracker.tracker.name(),
    );
    let mut guarded = spec.clone();
    match spec.view_limit {
        ViewAgentLimit::TaskOnly => {}
        ViewAgentLimit::BashOnly => guarded.argv.extend(["--no-mcp".into(), "--tools".into(), "bash".into()]),
        ViewAgentLimit::Claude => {
            guarded.argv.extend([
                "--tools".into(),
                "Bash".into(),
                "--strict-mcp-config".into(),
                "--permission-mode".into(),
                "dontAsk".into(),
                "--allowedTools".into(),
                format!("Bash({test} *)"),
                format!("Bash({add} *)"),
                "--".into(),
            ]);
        }
    }
    Ok(run_agent_cmd(&guarded, cwd, &instructions, &[(VIEW_LABEL, task.desk)]).display_as("start a View agent in Herdr"))
}

pub fn start_view_agent(runner: &dyn Runner, spec: &AgentSpec, cwd: &Path, task: &ViewTask<'_>) -> Result<String> {
    #[derive(Deserialize)]
    struct Started {
        address: String,
    }
    let cmd = view_agent_cmd(spec, cwd, task)?;
    std::fs::create_dir_all(cwd)?;
    let output = runner.run(&cmd)?.ok()?;
    let Started { address } = serde_json::from_str(&output).context("Herdr did not return the View agent address")?;
    ensure!(!address.is_empty(), "Herdr returned an empty View agent address");
    Ok(address)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{Config, Tracker};

    #[test]
    fn claude_view_rules_are_prefixes_of_the_tasks_commands() {
        let config = Config::load(Path::new("/nonexistent/hj-desk-config-test.json")).unwrap();
        let spec = config.agents.iter().find(|agent| agent.name == "claude").unwrap();
        let tracker = DeskTracker::new("jira", Tracker::jira("example.atlassian.net", "me@example.test"));
        let task = ViewTask {
            exe: Path::new("/tmp/Demo Desk/hj-desk"),
            config: Path::new("/tmp/Demo Desk/config.json"),
            desk: "Shop Desk",
            tracker: &tracker,
            request: "Bugs assigned to me",
        };
        let cmd = view_agent_cmd(spec, Path::new("/tmp/Demo Desk/views"), &task).unwrap();
        let [tools, permission, mcp, mode, dont_ask, allowed, test, add, separator, task_text] = &cmd.args[cmd.args.len() - 10..] else {
            panic!("expected the Claude tool guard")
        };
        assert_eq!(
            [tools, permission, mcp, mode, dont_ask, allowed, separator],
            ["--tools", "Bash", "--strict-mcp-config", "--permission-mode", "dontAsk", "--allowedTools", "--"]
        );
        for rule in [test, add] {
            let prefix = rule.strip_prefix("Bash(").unwrap().strip_suffix(" *)").unwrap();
            assert!(task_text.lines().any(|line| line.trim_start().starts_with(prefix)), "missing task line for {rule}");
        }
        assert!(add.contains("view add --new *"));
        assert!(task_text.contains("Use no tracker tool or connector of your own"));
        assert!(view_agent_cmd(spec, Path::new("/tmp"), &ViewTask { config: Path::new("/tmp/a(b)/config.json"), ..task }).is_err());
    }
}
