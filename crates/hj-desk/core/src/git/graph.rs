//! Lay out a topological log one row at a time. A lane is a column reserved
//! for the next commit on an edge; retaining the layout across pages keeps
//! an edge at the bottom of one page aligned with its continuation.

use std::sync::Arc;

#[derive(Clone, Debug, Default)]
pub struct Layout {
    lanes: Vec<Option<Edge>>,
}

#[derive(Clone, Debug)]
struct Edge {
    sha: String,
    branch: Option<Arc<str>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub lane: usize,
    pub branch: Option<Arc<str>>,
    /// This commit already had a child edge entering the row from above.
    pub incoming: bool,
    /// Other edges that stay in the same lanes from top to bottom.
    pub through: Vec<usize>,
    /// Parent destinations; in Git's parent order before projection.
    pub parents: Vec<usize>,
    /// The rightmost lane is shared by multiple logical lanes.
    pub overflow: bool,
}

impl Row {
    pub fn width(&self) -> usize {
        self.through.iter().chain(&self.parents).copied().fold(self.lane, usize::max) + 1
    }

    /// Project for painting, leaving Layout's logical lane frontier intact.
    pub fn fold_to(&mut self, max_lanes: usize) {
        assert!(max_lanes > 0);
        if self.width() <= max_lanes {
            return;
        }
        self.overflow = true;
        let last = max_lanes - 1;
        self.lane = self.lane.min(last);
        for lanes in [&mut self.through, &mut self.parents] {
            for lane in &mut *lanes {
                *lane = (*lane).min(last);
            }
            lanes.sort_unstable();
            lanes.dedup();
        }
    }
}

impl Layout {
    fn lane(&self, sha: &str) -> Option<usize> {
        self.lanes.iter().position(|next| next.as_ref().is_some_and(|edge| edge.sha == sha))
    }

    fn vacant(&mut self) -> usize {
        self.lanes.iter().position(Option::is_none).unwrap_or_else(|| {
            self.lanes.push(None);
            self.lanes.len() - 1
        })
    }

    /// Supply commits in children-before-parents order (e.g. `git log --date-order`).
    pub fn push(&mut self, sha: &str, parents: &[String], refs: &[String]) -> Row {
        let existing = self.lane(sha);
        let lane = existing.unwrap_or_else(|| self.vacant());
        let through = self.lanes.iter().enumerate().filter_map(|(ix, next)| (ix != lane && next.is_some()).then_some(ix)).collect();
        let branch = self.lanes[lane].take().and_then(|edge| edge.branch).or_else(|| branch_at(refs).map(Arc::from));
        let parents = parents
            .iter()
            .enumerate()
            .map(|(ix, parent)| {
                if let Some(lane) = self.lane(parent) {
                    return lane;
                }
                let next = if ix == 0 { lane } else { self.vacant() };
                // A fork's other parents start separate lanes and acquire
                // their own names when their branch refs are encountered.
                self.lanes[next] = Some(Edge { sha: parent.clone(), branch: if ix == 0 { branch.clone() } else { None } });
                next
            })
            .collect();
        self.lanes.truncate(self.lanes.iter().rposition(Option::is_some).map_or(0, |ix| ix + 1));
        Row { lane, branch, incoming: existing.is_some(), through, parents, overflow: false }
    }
}

fn branch_at(refs: &[String]) -> Option<&str> {
    refs.iter().find_map(|name| name.strip_prefix("refs/heads/")).or_else(|| {
        refs.iter().find_map(|name| {
            let (_, branch) = name.strip_prefix("refs/remotes/")?.split_once('/')?;
            (branch != "HEAD").then_some(branch)
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn layout(log: &[(&str, &[&str])]) -> Vec<Row> {
        let mut layout = Layout::default();
        log.iter().map(|(sha, parents)| layout.push(sha, &parents.iter().map(|p| (*p).to_owned()).collect::<Vec<_>>(), &[])).collect()
    }

    fn row(lane: usize, incoming: bool, through: &[usize], parents: &[usize]) -> Row {
        Row { lane, branch: None, incoming, through: through.to_vec(), parents: parents.to_vec(), overflow: false }
    }

    #[test]
    fn folding_forty_parallel_lanes_deduplicates_edges_without_changing_the_frontier() {
        let mut layout = Layout::default();
        let tips: Vec<_> = (0..40).map(|ix| format!("tip-{ix}")).collect();
        let mut merge = layout.push("merge", &tips, &[]);
        assert_eq!(merge.width(), 40);
        merge.fold_to(12);
        assert_eq!(merge.parents, (0..12).collect::<Vec<_>>());
        assert!(merge.overflow);
        for (ix, tip) in tips.iter().enumerate().rev() {
            let mut row = layout.push(tip, &["root".into()], &[]);
            assert_eq!(row.lane, ix, "painting must not alter logical lanes");
            row.fold_to(12);
            assert!(row.width() <= 12);
            assert!(row.through.windows(2).all(|pair| pair[0] < pair[1]));
        }
        let root = layout.push("root", &[], &[]);
        assert!(root.incoming && root.through.is_empty());
    }

    #[test]
    fn linear_history_keeps_one_lane() {
        assert_eq!(layout(&[("c", &["b"]), ("b", &["a"]), ("a", &[])]), [row(0, false, &[], &[0]), row(0, true, &[], &[0]), row(0, true, &[], &[])]);
    }

    #[test]
    fn a_feature_merge_splits_and_joins_at_the_common_parent() {
        assert_eq!(
            layout(&[("merge", &["main", "feature"]), ("feature", &["base"]), ("main", &["base"]), ("base", &[])]),
            [row(0, false, &[], &[0, 1]), row(1, true, &[0], &[1]), row(0, true, &[1], &[1]), row(1, true, &[], &[])],
        );
    }

    #[test]
    fn two_merges_cross_an_unrelated_lane_without_moving_it() {
        let rows = layout(&[
            ("m2", &["m1", "side"]),
            ("m1", &["main", "feature"]),
            ("main", &["base"]),
            ("feature", &["base"]),
            ("side", &["root"]),
            ("base", &["root"]),
            ("root", &[]),
        ]);
        assert_eq!(
            rows,
            [
                row(0, false, &[], &[0, 1]),
                row(0, true, &[1], &[0, 2]),
                row(0, true, &[1, 2], &[0]),
                row(2, true, &[0, 1], &[0]),
                row(1, true, &[0], &[1]),
                row(0, true, &[1], &[1]),
                row(1, true, &[], &[]),
            ]
        );
    }

    #[test]
    fn an_octopus_merge_preserves_every_parent() {
        let rows = layout(&[("merge", &["a", "b", "c", "d"]), ("d", &["root"]), ("c", &["root"]), ("b", &["root"]), ("a", &["root"]), ("root", &[])]);
        assert_eq!(
            rows,
            [
                row(0, false, &[], &[0, 1, 2, 3]),
                row(3, true, &[0, 1, 2], &[3]),
                row(2, true, &[0, 1, 3], &[3]),
                row(1, true, &[0, 3], &[3]),
                row(0, true, &[3], &[3]),
                row(3, true, &[], &[]),
            ]
        );
    }

    #[test]
    fn branch_hints_follow_first_parents_and_clear_when_a_lane_is_reused() {
        use crate::run::{Cmd, Output, Runner, System};

        struct Fixture;
        impl Runner for Fixture {
            fn run(&self, cmd: &Cmd) -> anyhow::Result<Output> {
                let mut cmd = cmd.clone();
                cmd.env.extend([("GIT_CONFIG_NOSYSTEM".into(), "1".into()), ("GIT_CONFIG_GLOBAL".into(), "/dev/null".into())]);
                System.run(&cmd)
            }
        }
        let repo = tempfile::tempdir().unwrap();
        let git = |args: &[&str]| {
            Fixture.run(&Cmd::new("git").cwd(repo.path()).args(args.iter().copied())).unwrap().ok().unwrap();
        };
        git(&["-c", "init.templateDir=", "init", "-q", "-b", "main"]);
        git(&["config", "user.name", "Fixture"]);
        git(&["config", "user.email", "riley+qa.team@example.test"]);
        let commit = |subject, author| git(&["commit", "-q", "--allow-empty", "-m", subject, "--author", author]);
        let riley = "Riley <riley+qa.team@example.test>";
        let other = "Other <rileyyqaXteam@example.test>";
        std::fs::write(repo.path().join(".mailmap"), "Canonical <canonical@example.test> <riley+qa.team@example.test>\n").unwrap();
        git(&["add", ".mailmap"]);
        commit("Base", riley);
        git(&["switch", "-q", "-c", "feature/abc-1"]);
        commit("Below feature", other);
        commit("Feature tip", riley);
        git(&["update-ref", "refs/remotes/origin/remote-alias", "HEAD"]);
        git(&["switch", "-q", "main"]);
        commit("Below main", other);
        git(&["merge", "-q", "--no-ff", "feature/abc-1", "-m", "Merge feature"]);

        let log = super::super::graph_log(&Fixture, repo.path(), 0, 16, &[]).unwrap();
        let mut layout = Layout::default();
        let rows: std::collections::BTreeMap<_, _> = log
            .iter()
            .map(|entry| {
                let c = &entry.commit;
                (c.subject.as_str(), layout.push(&c.sha, &c.parents, &c.refs))
            })
            .collect();
        assert_eq!(rows["Below main"].branch.as_deref(), Some("main"));
        assert_eq!(rows["Below feature"].branch.as_deref(), Some("feature/abc-1"));
        assert_eq!(rows["Feature tip"].lane, rows["Below feature"].lane);
        let fresh = layout.push("unrelated", &[], &[]);
        assert_eq!(fresh.lane, rows["Merge feature"].lane);
        assert!(fresh.branch.is_none());

        // The picker lists the raw author from the unfiltered graph. This exact
        // email must still find the same commits when a mailmap rewrites it.
        let base = log.iter().find(|entry| entry.commit.subject == "Base").unwrap();
        assert_eq!(base.commit.author, "Riley");
        assert_eq!(base.email, "riley+qa.team@example.test");
        let authors = vec![base.email.clone()];
        let filtered = super::super::graph_log(&Fixture, repo.path(), 0, 16, &authors).unwrap();
        assert_eq!(super::super::user_email(&Fixture, repo.path()).unwrap(), authors.first().cloned());
        assert_eq!(filtered.iter().map(|entry| entry.commit.subject.as_str()).collect::<Vec<_>>(), ["Merge feature", "Feature tip", "Base"]);
        assert!(filtered.iter().all(|entry| entry.email == authors[0]));
        let next = super::super::graph_log(&Fixture, repo.path(), 1, 1, &authors).unwrap();
        assert_eq!(next[0].commit.subject, "Feature tip");
    }

    #[test]
    fn a_branch_tip_without_children_starts_in_a_free_lane() {
        assert_eq!(
            layout(&[("main", &["base"]), ("tip", &["base"]), ("orphan", &[]), ("base", &[])]),
            [row(0, false, &[], &[0]), row(1, false, &[0], &[0]), row(1, false, &[0], &[]), row(0, true, &[], &[])],
        );
    }
}
