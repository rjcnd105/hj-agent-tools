use super::*;
use model::git_logs::{GitLogs, GitStatus};

pub(super) struct Failure {
    pub message: String,
    pub recovery: Option<Recovery>,
}

#[derive(Clone)]
pub(super) struct Recovery {
    desk: String,
    repo: String,
    root: PathBuf,
    next: Next,
}

#[derive(Clone)]
enum Next {
    Fetch,
    Changes(PathBuf),
    Upstream(String),
    Reveal(String),
}

// Use the same redacted, terminal-cleaned output as Git Logs. Never fall back to raw
// stderr (including when the user clears the run before the worker returns).
fn details(logs: &GitLogs, desk: &str, seq: u64) -> Option<(String, String)> {
    let run = logs.list(desk, false).visible.into_iter().rev().find(|run| run.action == Some(seq))?;
    let output = logs.output(desk, false, run.id)?;
    let mut lines = Vec::new();
    if output.truncated {
        lines.push("[truncated]".to_owned());
    }
    lines.extend(output.lines.into_iter().map(|line| line.text));
    match run.status {
        GitStatus::Exit(code) if code != 0 => lines.push(format!("(exit {code})")),
        GitStatus::Failed(message) => lines.push(message),
        _ => return None,
    }
    Some((run.command, lines.join("\n")))
}

pub(super) fn command(cmd: &hj_desk_core::run::Cmd) -> Option<(&str, &str)> {
    let [flag, dir, verb, ..] = cmd.args.as_slice() else { return None };
    (cmd.program == "git" && flag == "-C" && matches!(verb.as_str(), "push" | "pull" | "fetch")).then_some((dir, verb))
}

pub(super) enum Operation {
    Push,
    Pull(Option<String>),
    Commit,
    Fetch,
}

impl Operation {
    pub(super) fn capture(id: &str, target: &Target, snapshot: &model::Snapshot) -> Option<Self> {
        Some(match id.split_once(':').map_or(id, |(name, _)| name) {
            "repo.push" | "branch.push" | "drop.push" | "branch.push-force" => Self::Push,
            "repo.pull" | "branch.pull" => Self::Pull(match target {
                Target::Branch { name, .. } => Some(name.clone()),
                Target::Repo { repo } => snapshot.repo_env(repo).and_then(|env| env.head()).map(str::to_owned),
                _ => None,
            }),
            "changes.commit" => Self::Commit,
            "repo.fetch" => Self::Fetch,
            _ => return None,
        })
    }

    pub(super) fn failure(&self, report: &mut Report, steps: &[Step], session: &Session, desk: Option<&str>, seq: u64, repo: Option<&str>) -> Option<Failure> {
        let failed = report.failed.as_mut()?;
        // exec stops on the first failed step. A commit hook failure isn't a failed push.
        let Step::Run(cmd) = steps.get(report.done.len())? else { return None };
        let (dir, verb) = command(cmd)?;
        let recorded = desk.and_then(|desk| details(&session.backend.git.logs, desk, seq));
        // A conflicted merge can report its cause on stdout only. If the log was
        // cleared, use stderr only to pick a static explanation, never as display text.
        let (advice, next) = self.advice(recorded.as_ref().map_or(&failed.1, |(_, output)| output), dir);
        *failed = recorded.unwrap_or_else(|| (format!("git {verb}"), "Git output is no longer available".into()));
        let outcome = match self {
            Self::Commit if verb == "push" && !report.done.is_empty() => {
                // The completed step contains the full commit message, not just the subject.
                report.done[0] = "Committed locally".into();
                "Committed locally; push failed"
            }
            Self::Push => "Push failed",
            Self::Pull(_) => "Pull failed",
            Self::Fetch | Self::Commit => return None,
        };
        let repo = repo?;
        let recovery = next.and_then(|next| Some(Recovery { desk: desk?.into(), repo: repo.into(), root: session.config.repo(repo)?.path.clone(), next }));
        Some(Failure { message: format!("{outcome} · {repo}: {advice}"), recovery })
    }
}

pub(super) fn tracking_hint(reason: &str) -> Option<&'static str> {
    match reason {
        "no remote" => Some("No remote configured. Add a remote first."),
        "HEAD is detached" => Some("HEAD is detached. Check out a branch first."),
        _ if reason == "no upstream" || reason.ends_with(" has no upstream") => Some("No upstream. Choose Set upstream on the local branch."),
        _ => None,
    }
}

impl Operation {
    fn advice(&self, error: &str, dir: &str) -> (&'static str, Option<Next>) {
        let pull = matches!(self, Self::Pull(_));
        let text = error.to_ascii_lowercase();
        let has = |patterns: &[&str]| patterns.iter().any(|pattern| text.contains(pattern));
        let hint = if pull && has(&["untracked working tree files", "untracked files would be overwritten"]) {
            return ("Pull would overwrite untracked files. Move them to a safe location first.", Some(Next::Changes(dir.into())));
        } else if pull && has(&["unmerged files", "merge conflicts", "conflict (", "automatic merge failed", "resolve all conflicts", "could not apply "]) {
            return ("Conflicts block Pull. Inspect Changes and resolve them first.", Some(Next::Changes(dir.into())));
        } else if pull && has(&["local changes", "unstaged changes", "index contains uncommitted changes", "would be overwritten", "not uptodate"]) {
            return ("Local changes block Pull. Review and commit or stash them first.", Some(Next::Changes(dir.into())));
        } else if has(&[
            "no tracking information",
            "no upstream",
            "but no such ref was fetched",
            "couldn't find remote ref",
            "upstream branch of your current branch",
        ]) {
            let next = match self {
                Self::Pull(Some(branch)) => Some(Next::Upstream(branch.clone())),
                _ => None,
            };
            return ("Upstream missing or mismatched. Choose Set upstream on the local branch.", next);
        } else if has(&["not currently on a branch", "detached head"]) {
            "HEAD is detached. Check out a branch first."
        } else if has(&[
            "authentication failed",
            "could not read username",
            "could not read password",
            "invalid username",
            "permission denied (publickey",
            "returned error: 401",
            "http 401",
            "http basic: access denied",
        ]) {
            "Authentication failed. Check your Git credentials or SSH key."
        } else if has(&["host key verification failed", "remote host identification has changed"]) {
            "SSH host verification failed. Verify the host with your administrator."
        } else if has(&["protected branch", "pre-receive hook declined", "[remote rejected]"]) {
            "The remote rejected this update. Check Activity for branch rules or hook errors."
        } else if has(&["permission denied", "denied to ", "access denied", "returned error: 403", "http 403", "write access", "not allowed to push"]) {
            "Access denied. Check your permissions on the remote."
        } else if has(&[
            "could not resolve",
            "failed to connect",
            "could not connect",
            "connection refused",
            "timed out",
            "network is unreachable",
            "connection reset",
        ]) {
            "Cannot reach the remote. Check your network, VPN and remote URL."
        } else if has(&["certificate problem", "certificate verification failed"]) {
            "Certificate verification failed. Verify the remote URL and certificate."
        } else if has(&[
            "repository not found",
            "does not appear to be a git repository",
            "could not read from remote repository",
            "no configured push destination",
        ]) {
            "Remote unavailable. Check the remote URL and access permissions."
        } else if !pull && has(&["(fetch first)", "non-fast-forward", "remote contains work", "tip of your current branch is behind", "(stale info)"]) {
            return ("The remote has other commits. Fetch and compare before pushing.", Some(Next::Fetch));
        } else if has(&["not possible to fast-forward", "divergent branches", "non-fast-forward"]) {
            let next = match self {
                Self::Pull(Some(branch)) => Some(Next::Reveal(branch.clone())),
                _ => None,
            };
            return ("Branches diverged. Compare commits in Graph before choosing a pull strategy.", next);
        } else {
            "Check the Git error in Activity before continuing."
        };
        (hint, None)
    }
}

impl Recovery {
    pub(super) fn toast(self, toast: Notification, message: SharedString, owner: WeakEntity<HjDesk>) -> Notification {
        toast.content(move |_, _, cx| {
            let (id, label) = match self.next {
                Next::Fetch => ("action-toast-fetch", "Fetch"),
                Next::Changes(_) => ("action-toast-changes", "Changes"),
                Next::Upstream(_) => ("action-toast-upstream", "Set upstream…"),
                Next::Reveal(_) => ("action-toast-branch", "Show branch"),
            };
            let owner = owner.clone();
            let recovery = self.clone();
            let button = Button::new(id).small().ghost().desk_label(label).on_click(cx.listener(move |_, _, window, cx| {
                let _ = owner.update(cx, |desk, cx| recovery.open(desk, window, cx));
            }));
            v_flex().items_start().child(toast_message(message.clone())).child(button).into_any_element()
        })
    }

    fn open(&self, desk: &mut HjDesk, window: &mut Window, cx: &mut Context<HjDesk>) {
        let current = desk.desk().is_some_and(|d| d.name == self.desk && d.repos.contains(&self.repo));
        let configured = desk.session.as_ref().and_then(|s| s.config.repo(&self.repo));
        if current
            && configured.is_some_and(|repo| repo.path == self.root)
            && let Some(repo) = desk.snapshot.repo_env(&self.repo).filter(|repo| repo.path == self.root)
        {
            match &self.next {
                Next::Fetch => return desk.invoke(Target::Repo { repo: self.repo.clone() }, "repo.fetch", window, cx),
                Next::Upstream(name) | Next::Reveal(name) => {
                    if let Some(branch) = desk
                        .snapshot
                        .repos
                        .iter()
                        .find(|data| data.id == self.repo)
                        .and_then(|data| data.branches.iter().find(|b| b.kind == git::RefKind::Local && b.name == *name))
                    {
                        if matches!(self.next, Next::Upstream(_)) {
                            return desk.invoke(model::branch_target(&self.repo, branch), "branch.set-upstream", window, cx);
                        }
                        if desk.reveal_branch(&self.repo, name.clone(), window, cx) {
                            return;
                        }
                    }
                }
                Next::Changes(dir) => {
                    let dir = if dir == &repo.path { repo.checkout_path() } else { dir };
                    if let Some(tree) = desk.snapshot.worktree(&self.repo, dir) {
                        let path = tree.path.clone();
                        desk.choose_active_repository(&self.desk, &self.repo, cx);
                        return desk.open_draft_changes(&self.repo, &path, None, window, cx);
                    }
                }
            }
        }
        desk.action_error("The original Git target is unavailable. Reopen the Repository first.", window, cx);
    }
}
