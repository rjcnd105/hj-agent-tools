use super::super::HjDesk;
use crate::model::{Selection, SelectionKind, Snapshot};
use hj_desk_core::{
    action::RepoEnv,
    diff::{BranchTip, Rev, Scope},
    forge::{PrState, PullRequest},
    git::RefKind,
    review::{CompareHead, ScopeKey, Subject},
};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::desk) struct ViewScope {
    pub repo: String,
    pub root: PathBuf,
    pub source: Scope,
    pub label: String,
    pub other: Option<(Scope, String)>,
    pub fetch: Option<Fetch>,
    pub pr_id: Option<u64>,
    /// A Worktree with no observed status can try Draft first without a separate status read.
    pub fall_back_if_clean: bool,
    /// Resolve the ancestor order once, before the first list read.
    pub order_ancestors: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::desk) struct Fetch {
    pub remote: String,
    pub source: String,
    pub target: String,
}

pub(super) enum BranchUpdate {
    Current,
    Moved { old: BranchTip, new: BranchTip },
    Unavailable,
}

impl super::ChangesPane {
    pub(in crate::desk) fn sync_branch_tips(&mut self, snapshot: &Snapshot) {
        self.branch_update = BranchUpdate::Current;
        let Some(ViewScope { repo, source: Scope::BranchTips { old, new }, .. }) = self.scope.as_ref() else { return };
        let data = snapshot.repos.iter().find(|data| data.id == *repo);
        let resolve = |tip: &BranchTip| match &tip.branch {
            Some((name, kind)) => data?.branches.iter().find(|b| b.name == *name && b.kind == *kind).map(|b| &b.sha),
            None => snapshot.repo_env(repo)?.configured_worktree().filter(|tree| tree.branch.is_none()).map(|tree| &tree.sha),
        };
        self.branch_update = match (resolve(old), resolve(new)) {
            (Some(a), Some(b)) if a == &old.sha && b == &new.sha => BranchUpdate::Current,
            (Some(a), Some(b)) => BranchUpdate::Moved {
                old: BranchTip { branch: old.branch.clone(), sha: a.clone() },
                new: BranchTip { branch: new.branch.clone(), sha: b.clone() },
            },
            _ => BranchUpdate::Unavailable,
        };
    }
}

impl ViewScope {
    fn new(repo: &RepoEnv, source: Scope, label: String) -> Self {
        Self {
            repo: repo.id.clone(),
            root: repo.path.clone(),
            source,
            label,
            other: None,
            fetch: None,
            pr_id: None,
            fall_back_if_clean: false,
            order_ancestors: false,
        }
    }

    pub fn swapped(&self) -> Option<Self> {
        let (source, label) = self.other.clone()?;
        let mut next = self.clone();
        next.other = Some((next.source, next.label));
        next.source = source;
        next.label = label;
        next.fall_back_if_clean = false;
        Some(next)
    }

    pub fn review_subject(&self) -> Option<Subject> {
        let scope = match &self.source {
            Scope::Draft { dir } => ScopeKey::Draft(dir.clone()),
            Scope::Staging { .. } => return None,
            Scope::Commit { sha } => ScopeKey::Commit(sha.clone()),
            Scope::Branch { tip, base } => ScopeKey::Branch { tip_ref: tip.clone(), base_ref: base.clone() },
            Scope::Pr { .. } => ScopeKey::Pr(self.pr_id?),
            Scope::BranchTips { old, new } => ScopeKey::Compare { old_sha: old.sha.clone(), new: CompareHead::Commit(new.sha.clone()) },
            Scope::Compare { old: Rev::Sha(old_sha), new } => {
                let new = match new {
                    Rev::Sha(sha) => CompareHead::Commit(sha.clone()),
                    Rev::Worktree(dir) => CompareHead::Worktree(dir.clone()),
                    Rev::Index(_) | Rev::EmptyTree => return None,
                };
                ScopeKey::Compare { old_sha: old_sha.clone(), new }
            }
            Scope::Compare { .. } => return None,
        };
        Some(Subject { repo: self.repo.clone(), scope })
    }

    pub(super) fn swap_problem(&self) -> Option<&'static str> {
        match &self.source {
            Scope::Compare { new: Rev::Worktree(_), .. } | Scope::Compare { old: Rev::Worktree(_), .. } => Some("The working directory must stay on the right"),
            Scope::Compare { .. } if self.order_ancestors => Some("Waiting for the commit order"),
            _ => None,
        }
    }

    pub fn empty_message(&self) -> String {
        match &self.source {
            Scope::Draft { .. } => "No uncommitted changes".into(),
            Scope::Staging { side, .. } => format!("No {} changes", side.label().to_lowercase()),
            Scope::Commit { .. } => "No file changes in this commit".into(),
            Scope::Compare { old, new } => format!("No changes between {} and {}", describe_rev(old), describe_rev(new)),
            Scope::BranchTips { old, new } => format!("No file changes between {} and {}", old.name(), new.name()),
            Scope::Branch { base, .. } => format!("No changes vs {base}"),
            Scope::Pr { target, .. } => format!("No changes vs {target}"),
        }
    }
}

pub(super) fn short(sha: &str) -> &str {
    sha.get(..7).unwrap_or(sha)
}

pub(super) fn describe_rev(rev: &Rev) -> &str {
    match rev {
        Rev::Sha(sha) if sha.len() >= 40 && sha.bytes().all(|byte| byte.is_ascii_hexdigit()) => short(sha),
        Rev::Sha(name) => name,
        Rev::Worktree(_) => "Draft",
        Rev::Index(_) => "Index",
        Rev::EmptyTree => "empty tree",
    }
}

impl HjDesk {
    pub(super) fn diff_scope(&self, repo: &str, source: Scope) -> Option<ViewScope> {
        match source {
            Scope::Draft { dir } => self.changes_draft_scope(repo, &dir),
            Scope::Staging { ref dir, side } => {
                let repo = self.snapshot.repo_env(repo)?;
                let tree = repo.worktrees.iter().find(|tree| &tree.path == dir)?;
                let title = tree.branch.as_deref().unwrap_or_else(|| short(&tree.sha));
                Some(ViewScope::new(repo, source, format!("{} · {title}", side.label())))
            }
            Scope::Commit { sha } => self.changes_commit_scope(repo, &sha, None),
            Scope::BranchTips { ref old, ref new } => {
                let label = format!("{} → {}", old.name(), new.name());
                Some(ViewScope::new(self.snapshot.repo_env(repo)?, source, label))
            }
            Scope::Compare { ref old, ref new } => {
                let repo = self.snapshot.repo_env(repo)?;
                let label = format!("{} → {}", describe_rev(old), describe_rev(new));
                let order = matches!((old, new), (Rev::Sha(_), Rev::Sha(_)));
                let mut view = ViewScope::new(repo, source, label);
                view.order_ancestors = order;
                Some(view)
            }
            _ => None,
        }
    }

    fn changes_ref(&self, repo: &str, remote: &str, branch: &str) -> String {
        let remote_branch = format!("{remote}/{branch}");
        let exists =
            self.snapshot.repos.iter().find(|data| data.id == repo).is_some_and(|data| {
                data.branches.iter().any(|b| b.name == remote_branch && matches!(&b.kind, RefKind::Remote { remote: name } if name == remote))
            });
        if exists { remote_branch } else { branch.to_owned() }
    }

    fn changes_branch(&self, repo: &RepoEnv, branch: &str) -> (Scope, String) {
        let base = self
            .snapshot
            .item(&repo.id, branch)
            .and_then(|item| item.prs.iter().find(|pr| pr.state == PrState::Open))
            .map_or(repo.base.as_str(), |pr| pr.target.as_str());
        let base = self.changes_ref(&repo.id, "origin", base);
        (Scope::Branch { tip: branch.to_owned(), base: base.clone() }, format!("{branch} vs {base}"))
    }

    pub(super) fn changes_draft_scope(&self, repo: &str, dir: &Path) -> Option<ViewScope> {
        let repo = self.snapshot.repo_env(repo)?;
        let tree = repo.worktrees.iter().find(|tree| tree.path == dir)?;
        let title = tree.branch.as_deref().unwrap_or_else(|| short(&tree.sha));
        let mut scope = ViewScope::new(repo, Scope::Draft { dir: dir.to_owned() }, format!("Draft · {title}"));
        scope.other = tree.branch.as_deref().map(|branch| self.changes_branch(repo, branch));
        Some(scope)
    }

    pub(super) fn changes_commit_scope(&self, repo: &str, sha: &str, subject: Option<&str>) -> Option<ViewScope> {
        let repo = self.snapshot.repo_env(repo)?;
        let label =
            subject.filter(|subject| !subject.is_empty()).map_or_else(|| format!("Commit · {}", short(sha)), |subject| format!("{} {subject}", short(sha)));
        Some(ViewScope::new(repo, Scope::Commit { sha: sha.to_owned() }, label))
    }

    pub(super) fn changes_pr_scope(&self, repo: &RepoEnv, pr: &PullRequest) -> ViewScope {
        let remote = self
            .snapshot
            .repos
            .iter()
            .find(|data| data.id == repo.id)
            .and_then(|data| data.remotes.iter().find(|remote| remote.name == "origin").or_else(|| data.remotes.first()).map(|remote| remote.name.clone()));
        let (source, target) = remote.as_deref().map_or_else(
            || (pr.source.clone(), pr.target.clone()),
            |name| (self.changes_ref(&repo.id, name, &pr.source), self.changes_ref(&repo.id, name, &pr.target)),
        );
        let mut scope = ViewScope::new(repo, Scope::Pr { source, target }, format!("#{} {} → {}", pr.id, pr.source, pr.target));
        scope.fetch = remote.map(|remote| Fetch { remote, source: pr.source.clone(), target: pr.target.clone() });
        scope.pr_id = Some(pr.id);
        scope
    }

    pub(in crate::desk) fn changes_scope_for_review(&self, subject: &Subject) -> Option<ViewScope> {
        let repo = self.snapshot.repo_env(&subject.repo)?;
        match &subject.scope {
            ScopeKey::Draft(dir) => self.changes_draft_scope(&subject.repo, dir),
            ScopeKey::Commit(sha) => self.changes_commit_scope(&subject.repo, sha, None),
            ScopeKey::Pr(id) => self.snapshot.pull_request(&subject.repo, *id).map(|pr| self.changes_pr_scope(repo, pr)),
            ScopeKey::Branch { tip_ref, base_ref } => {
                let base = self.changes_ref(&subject.repo, "origin", base_ref);
                let label = format!("{tip_ref} vs {base}");
                Some(ViewScope::new(repo, Scope::Branch { tip: tip_ref.clone(), base }, label))
            }
            ScopeKey::Compare { old_sha, new } => {
                let old = Rev::Sha(old_sha.clone());
                let new = match new {
                    CompareHead::Commit(sha) => Rev::Sha(sha.clone()),
                    CompareHead::Worktree(dir) => Rev::Worktree(dir.clone()),
                };
                let label = format!("{} → {}", describe_rev(&old), describe_rev(&new));
                Some(ViewScope::new(repo, Scope::Compare { old, new }, label))
            }
        }
    }

    pub(in crate::desk) fn changes_selection(&self) -> Option<ViewScope> {
        let Selection::InRepo { repo, kind, name } = self.ui.selected.as_ref()? else { return None };
        let env = self.snapshot.repo_env(repo)?;
        match kind {
            SelectionKind::Commit => {
                let subject = self
                    .graph_selected_commits()
                    .and_then(|commits| commits.into_iter().find(|commit| &commit.sha == name))
                    .map(|commit| commit.subject.as_str());
                self.changes_commit_scope(repo, name, subject)
            }
            SelectionKind::PullRequest | SelectionKind::ItemPr => {
                let id = name.parse::<u64>().ok()?;
                let pr = self.snapshot.repos.iter().find(|data| &data.id == repo)?.prs.iter().find(|pr| pr.id == id)?;
                Some(self.changes_pr_scope(env, pr))
            }
            SelectionKind::Item | SelectionKind::Worktree | SelectionKind::Repo => {
                let worktree = match kind {
                    SelectionKind::Item => self.snapshot.item(repo, name).and_then(|item| item.worktree.as_ref()),
                    SelectionKind::Worktree => env.worktrees.iter().find(|tree| tree.path == Path::new(name)),
                    SelectionKind::Repo => env.configured_worktree(),
                    _ => None,
                };
                if let Some(tree) = worktree {
                    let mut scope = self.changes_draft_scope(repo, &tree.path)?;
                    if self.detail.draft_has_files(&tree.path) == Some(false)
                        && let Some(mut branch) = scope.swapped()
                    {
                        branch.other = None;
                        return Some(branch);
                    }
                    scope.fall_back_if_clean = true;
                    return Some(scope);
                }
                (kind == &SelectionKind::Item).then(|| {
                    let (scope, label) = self.changes_branch(env, name);
                    ViewScope::new(env, scope, label)
                })
            }
            SelectionKind::Local | SelectionKind::RemoteBranch | SelectionKind::Tag => {
                let (scope, label) = self.changes_branch(env, name);
                Some(ViewScope::new(env, scope, label))
            }
            _ => None,
        }
    }
}
