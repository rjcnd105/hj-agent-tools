use crate::desk::graph::{GraphPane, GraphScope, graph_roots};
use crate::model::{BranchGroups, RepoData, Snapshot, active_work_item};
use hj_desk_core::{
    action::RepoEnv,
    config::Desk,
    git::{GraphRoots, RefKind},
};
use std::{
    collections::{BTreeSet, HashMap},
    sync::{Arc, Weak},
};

/// Work's direct branch indices into one Snapshot. A history revision changes
/// only the projected group, never the full catalog or the precomputed roots.
#[derive(Default)]
pub(super) struct WorkBranches {
    source: Weak<Snapshot>,
    repos: HashMap<String, RepoBranches>,
    pending_items: HashMap<String, Vec<usize>>,
    #[cfg(test)]
    pub(super) root_passes: usize,
}

struct RepoBranches {
    all: BranchGroups,
    by_ref: HashMap<String, usize>,
    checked_out: Vec<usize>,
    active_items: Vec<usize>,
    inactive_local_items: HashMap<String, usize>,
    fallback: Option<Fallback>,
    loaded: Option<(Weak<BTreeSet<String>>, BranchGroups)>,
}

struct Fallback {
    scope: GraphScope,
    roots: GraphRoots,
    groups: Option<BranchGroups>, // None: All roots
}

impl RepoBranches {
    fn new(repo: &RepoData, env: Option<&RepoEnv>, snapshot: &Snapshot, items: Vec<usize>) -> Self {
        let checked_out: BTreeSet<_> =
            env.into_iter().flat_map(|env| &env.worktrees).filter(|tree| !tree.prunable).filter_map(|tree| tree.branch.as_deref()).collect();
        let mut pinned = Vec::new();
        let by_ref = repo
            .branches
            .iter()
            .enumerate()
            .map(|(ix, branch)| {
                let prefix = match branch.kind {
                    RefKind::Local => {
                        if branch.is_head || branch.worktree.is_some() || checked_out.contains(branch.name.as_str()) {
                            pinned.push(ix);
                        }
                        "refs/heads/"
                    }
                    RefKind::Remote { .. } => "refs/remotes/",
                };
                (format!("{prefix}{}", branch.name), ix)
            })
            .collect();
        let mut active_items = Vec::new();
        let mut inactive_local_items = HashMap::new();
        for &ix in &items {
            let item = &snapshot.items[ix];
            if active_work_item(item) {
                active_items.push(ix);
            } else if let Some(branch) = &item.local {
                inactive_local_items.insert(branch.name.clone(), ix);
            }
        }
        Self {
            all: BranchGroups::new(repo, 0..repo.branches.len(), items),
            by_ref,
            checked_out: pinned,
            active_items,
            inactive_local_items,
            fallback: None,
            loaded: None,
        }
    }

    fn project<'a>(&self, repo: &RepoData, refs: impl IntoIterator<Item = &'a String>) -> BranchGroups {
        let mut indices: Vec<_> = refs.into_iter().filter_map(|name| self.by_ref.get(name).copied()).chain(self.checked_out.iter().copied()).collect();
        indices.sort_unstable();
        indices.dedup();
        let mut items = self.active_items.clone();
        items.extend(indices.iter().filter_map(|&ix| {
            let branch = &repo.branches[ix];
            (branch.kind == RefKind::Local).then_some(branch).and_then(|branch| self.inactive_local_items.get(&branch.name).copied())
        }));
        items.sort_unstable();
        BranchGroups::new(repo, indices, items)
    }

    fn sync(&mut self, repo: &RepoData, env: &RepoEnv, graph: &GraphPane, desk: &str) -> bool {
        let scope = graph.scope();
        let refs = graph.work_refs(desk, env);
        let scope_changed = self.fallback.as_ref().is_none_or(|fallback| fallback.scope != scope);
        let history_changed = match (refs, &self.loaded) {
            (Some(refs), Some((old, _))) => !std::ptr::eq(Arc::as_ptr(refs), old.as_ptr()),
            (None, None) => false,
            _ => true,
        };
        if !scope_changed && !history_changed {
            return false;
        }
        let next_loaded = history_changed.then(|| refs.map(|refs| (Arc::downgrade(refs), self.project(repo, refs.iter()))));
        let next_fallback = scope_changed.then(|| {
            let roots = graph.work_roots(desk, env).cloned().unwrap_or_else(|| graph_roots(Some(repo), env, scope));
            let groups = (!roots.all_refs).then(|| self.project(repo, &roots.revisions));
            Fallback { scope, roots, groups }
        });
        let previous = self.groups(true);
        let next = next_loaded
            .as_ref()
            .unwrap_or(&self.loaded)
            .as_ref()
            .map(|(_, groups)| groups)
            .or_else(|| next_fallback.as_ref().or(self.fallback.as_ref()).and_then(|fallback| fallback.groups.as_ref()))
            .unwrap_or(&self.all);
        let changed = previous != next;
        if let Some(loaded) = next_loaded {
            self.loaded = loaded;
        }
        if let Some(fallback) = next_fallback {
            self.fallback = Some(fallback);
        }
        changed
    }

    fn groups(&self, visible_only: bool) -> &BranchGroups {
        if visible_only {
            self.loaded.as_ref().map(|(_, groups)| groups).or_else(|| self.fallback.as_ref().and_then(|fallback| fallback.groups.as_ref())).unwrap_or(&self.all)
        } else {
            &self.all
        }
    }
}

impl WorkBranches {
    /// Returns (new Snapshot, visible set changed); neither mount nor text
    /// filtering resorts or enumerates the full catalog at a stable revision.
    pub(super) fn sync(&mut self, snapshot: &Arc<Snapshot>, desk: &Desk, graph: &GraphPane) -> (bool, bool) {
        let new_snapshot = !std::ptr::eq(self.source.as_ptr(), Arc::as_ptr(snapshot));
        if new_snapshot {
            self.source = Arc::downgrade(snapshot);
            self.repos.clear();
            self.pending_items.clear();
            for (ix, item) in snapshot.items.iter().enumerate().filter(|(_, item)| item.local.is_some() || active_work_item(item)) {
                if let Some(indices) = self.pending_items.get_mut(&item.repo) {
                    indices.push(ix);
                } else {
                    self.pending_items.insert(item.repo.clone(), vec![ix]);
                }
            }
        }
        let mut changed = false;
        for repo in snapshot.repos.iter().filter(|repo| desk.repos.contains(&repo.id)) {
            let env = snapshot.repo_env(&repo.id);
            let entry = self
                .repos
                .entry(repo.id.clone())
                .or_insert_with(|| RepoBranches::new(repo, env, snapshot, self.pending_items.remove(&repo.id).unwrap_or_default()));
            if let Some(env) = env {
                #[cfg(test)]
                if entry.fallback.as_ref().is_none_or(|fallback| fallback.scope != graph.scope()) {
                    self.root_passes += 1;
                }
                changed |= entry.sync(repo, env, graph, &desk.name);
            }
        }
        (new_snapshot, changed)
    }

    pub(super) fn groups(&self, repo: &str, visible_only: bool) -> &BranchGroups {
        self.repos[repo].groups(visible_only)
    }

    pub(super) fn roots(&self, repo: &str, scope: GraphScope) -> Option<&GraphRoots> {
        self.repos.get(repo)?.fallback.as_ref().filter(|fallback| fallback.scope == scope).map(|fallback| &fallback.roots)
    }
}
