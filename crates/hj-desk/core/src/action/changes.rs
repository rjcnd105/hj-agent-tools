use super::*;
use crate::git::operation::{Finish, IndexEdit, Operation};

pub(super) fn operation<'a>(env: &'a Env, dir: &Path) -> Option<&'a Operation> {
    env.repos.iter().find_map(|repo| repo.operations.get(dir))
}

pub(super) fn menu(m: &mut Menu, dir: &Path, env: &Env) {
    let branch = env.repos.iter().flat_map(|r| &r.worktrees).find(|t| t.path == dir).and_then(|t| t.branch.clone()).unwrap_or_default();
    m.add("diff.open", "Open Draft in Changes");
    let op = operation(env, dir);
    let unresolved = op.filter(|op| !op.conflicts.is_empty()).map(|_| "Resolve conflicted files individually first");
    if let Some(op) = op {
        m.add("changes.continue", format!("Continue {}", op.kind.name())).disabled_if(unresolved);
        m.add("changes.abort", format!("Abort {}…", op.kind.name())).confirm(format!(
            "Abort {} in {}? Git will try to restore the pre-{} checkout. Edits made during conflict resolution may be lost.",
            op.kind.name(),
            dir.display(),
            op.kind.name()
        ));
        m.sep();
    }
    m.add("changes.stage-all", "Stage all changes").disabled_if(unresolved);
    m.add("changes.unstage-all", "Unstage all changes").disabled_if(unresolved);
    if op.is_some() {
        return;
    }
    m.add("changes.stash", "Stash all changes…").ask(vec![text("message", "Stash message", "")]);
    m.add("changes.discard-all", "Discard all changes").confirm("Discard every uncommitted change in this worktree? This cannot be undone.");
    m.sep();
    m.add("changes.generate-message", "Generate commit message")
        .disabled_if(env.config.commit.generator.is_empty().then_some("no generator command in settings"));
    m.add("changes.commit", "Commit…").ask(vec![
        Field { key: "message".into(), label: "Message".into(), kind: FieldKind::Multiline, initial: commit_template(&env.config.commit.template, &branch) },
        check("amend", "Amend previous commit", false),
        check("push", "Push after commit", env.config.commit.push_after),
        check("no_verify", "Skip git hooks", env.config.commit.skip_hooks),
    ]);
}

pub(super) fn plan(dir: &Path, id: &str, target: &Target, answers: &Answers, env: &Env) -> Result<Vec<Step>> {
    let run = |args: &[&str]| Step::Run(git(dir).args(args.iter().copied()));
    match id {
        "diff.open" => open_diff(Scope::Draft { dir: dir.to_owned() }, None),
        "changes.continue" | "changes.abort" => {
            let op = operation(env, dir).ok_or_else(|| anyhow!("No merge or rebase in this checkout"))?;
            let how = if id == "changes.continue" { Finish::Continue } else { Finish::Abort };
            Ok(vec![Step::FinishOperation { dir: dir.to_owned(), operation: Box::new(op.clone()), how }])
        }
        "changes.stage-all" => Ok(vec![Step::Index { dir: dir.to_owned(), edit: IndexEdit::Stage(None) }]),
        "changes.unstage-all" => Ok(vec![Step::Index { dir: dir.to_owned(), edit: IndexEdit::Unstage(None) }]),
        _ if operation(env, dir).is_some() => bail!("Finish or abort the current Git operation first"),
        "changes.discard-all" => Ok(vec![run(&["reset", "--hard"]), run(&["clean", "-fd"])]),
        "changes.stash" => Ok(vec![match answer(answers, "message") {
            "" => run(&["stash", "push", "--include-untracked"]),
            message => run(&["stash", "push", "--include-untracked", "-m", message]),
        }]),
        // The generator reads the staged diff on stdin; its answer comes back as the report's output.
        "changes.generate-message" => {
            let commit = &env.config.commit;
            if commit.generator.is_empty() {
                bail!("no generator command in settings");
            }
            let branch = branch_of(target, env).unwrap_or_default();
            let template = &commit.template;
            let key_prefix = commit_key_prefix(template, &branch);
            let key_prefix =
                key_prefix.filter(|prefix| answers.get("summary").is_none_or(|summary| starts_with_commit_prefix(summary, prefix))).unwrap_or_default();
            let mut prompt = "Write a git commit message for the staged diff on stdin. One summary line of at most 72 characters, then a blank line and a short body only when the change needs one. Print only the message.".to_owned();
            if !key_prefix.is_empty() {
                prompt.push_str(&format!(" Start the summary with: {key_prefix}"));
            }
            if !commit.instructions.is_empty() {
                prompt.push_str(&format!(" {}", commit.instructions));
            }
            let script = r#"git diff --cached --quiet && { echo "nothing is staged" >&2; exit 1; }; git diff --cached | "$@""#;
            let cmd = Cmd::new("sh").args(["-c", script, "sh"]).args(commit.generator.iter().map(String::as_str)).arg(prompt).cwd(dir);
            Ok(vec![Step::GenerateMessage { cmd, key_prefix }])
        }
        "changes.commit" => {
            let message = required(answers, "message", "a commit message")?;
            let mut args = vec!["commit", "-m", message];
            if checked(answers, "amend") {
                args.push("--amend");
            }
            if checked(answers, "no_verify") {
                args.push("--no-verify");
            }
            let mut steps = vec![run(&args)];
            if checked(answers, "push") {
                steps.push(run(&["push", "--set-upstream", "origin", "HEAD"]));
            }
            Ok(steps)
        }
        _ => unknown(id),
    }
}
