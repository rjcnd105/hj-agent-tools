//! A work item is one branch seen whole: the tickets in its name, its worktree,
//! its pull requests, and the agents and servers running in it. It is derived
//! from git, the forge and herdr-core; the desk may cache the resulting read model.

use crate::forge::PullRequest;
use crate::git::{Branch, RefKind, Worktree};
use crate::herdr::{BRANCH_LABEL, TICKETS_LABEL, Terminal};
use crate::ticket::TicketKey;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkItem {
    /// Id of the repository in settings.
    pub repo: String,
    /// Branch name without a remote. For a worktree with no branch checked out, its
    /// commit, the name the Worktrees section shows it by.
    pub branch: String,
    pub tickets: Vec<TicketKey>,
    pub local: Option<Branch>,
    pub remote: Option<Branch>,
    pub worktree: Option<Worktree>,
    pub prs: Vec<PullRequest>,
    pub agents: Vec<Terminal>,
    pub servers: Vec<Terminal>,
}

impl WorkItem {
    pub fn worktree_path(&self) -> Option<&PathBuf> {
        self.worktree.as_ref().map(|w| &w.path)
    }

    pub(crate) fn launch_labels(&self, terminal: &Terminal) -> (bool, bool) {
        let branch = terminal.labels.get(BRANCH_LABEL) == Some(&self.branch);
        let tickets = terminal.labels.get(TICKETS_LABEL).is_some_and(|keys| keys.split(',').eq(self.tickets.iter().map(TicketKey::as_str)));
        (branch, tickets)
    }

    /// The newest commit time on either side, for ordering.
    pub fn touched_at(&self) -> i64 {
        self.local.iter().chain(&self.remote).map(|b| b.committed_at).max().unwrap_or(0)
    }

    /// A worktree with no branch checked out, standing on its own.
    pub fn is_detached(&self) -> bool {
        self.local.is_none() && self.remote.is_none() && self.worktree.as_ref().is_some_and(|tree| tree.branch.is_none())
    }

    /// The branch, or for a detached worktree its folder and short commit.
    pub fn title(&self) -> String {
        match self.worktree.as_ref().filter(|_| self.is_detached()) {
            Some(tree) => {
                let folder = tree.path.file_name().map_or_else(|| tree.path.to_string_lossy(), |name| name.to_string_lossy());
                format!("{folder} · detached {}", &tree.sha[..tree.sha.len().min(7)])
            }
            None => self.branch.clone(),
        }
    }
}

/// Joins what git, the forge and herdr-core each know into one item per branch.
/// A terminal belongs to the deepest worktree that contains its folder, so an
/// agent in a worktree nested under the main checkout is not counted twice.
pub fn build(repo: &str, branches: &[Branch], worktrees: &[Worktree], prs: &[PullRequest], terminals: &[Terminal]) -> Vec<WorkItem> {
    let mut items = Vec::new();
    let mut by_name = HashMap::with_capacity(branches.len());

    for branch in branches.iter().filter(|b| b.kind == RefKind::Local) {
        let index = item_for(&mut items, &mut by_name, repo, &branch.name);
        items[index].local = Some(branch.clone());
    }
    for branch in branches.iter().filter(|b| b.kind != RefKind::Local) {
        let index = item_for(&mut items, &mut by_name, repo, branch.bare_name());
        // `origin` wins when several remotes carry the branch.
        if items[index].remote.is_none() || matches!(&branch.kind, RefKind::Remote { remote } if remote == "origin") {
            items[index].remote = Some(branch.clone());
        }
    }
    for pr in prs {
        let index = item_for(&mut items, &mut by_name, repo, &pr.source);
        items[index].prs.push(pr.clone());
    }
    // The item each worktree belongs to. A worktree with no branch checked out, as jj
    // leaves every colocated checkout, joins the one branch at its commit that no
    // worktree has; else it is an item of its own, named by its commit.
    for tree in worktrees.iter().filter(|tree| tree.branch.is_some()).chain(worktrees.iter().filter(|tree| tree.branch.is_none())) {
        let index = match &tree.branch {
            Some(branch) => item_for(&mut items, &mut by_name, repo, branch),
            None => {
                let mut free = branches.iter().filter(|b| b.kind == RefKind::Local && b.sha == tree.sha && b.worktree.is_none());
                let sole = match (free.next(), free.next()) {
                    (Some(branch), None) => by_name.get(branch.name.as_str()).copied().filter(|&index| items[index].worktree.is_none()),
                    _ => None,
                };
                sole.unwrap_or_else(|| item_for(&mut items, &mut by_name, repo, &tree.sha))
            }
        };
        items[index].worktree = Some(tree.clone());
    }
    items.sort_by(|a, b| b.touched_at().cmp(&a.touched_at()).then_with(|| a.branch.cmp(&b.branch)));
    link_terminals(&mut items, terminals);
    items
}

fn item_for<'a>(items: &mut Vec<WorkItem>, by_name: &mut HashMap<&'a str, usize>, repo: &str, name: &'a str) -> usize {
    *by_name.entry(name).or_insert_with(|| {
        let index = items.len();
        items.push(WorkItem {
            repo: repo.to_owned(),
            branch: name.to_owned(),
            tickets: TicketKey::find_all(name),
            local: None,
            remote: None,
            worktree: None,
            prs: Vec::new(),
            agents: Vec::new(),
            servers: Vec::new(),
        });
        index
    })
}

/// Rejoin Herdr facts without rebuilding Git and forge data. The deepest home
/// wins, including when worktrees of different repositories overlap.
pub fn link_terminals(items: &mut [WorkItem], terminals: &[Terminal]) {
    for item in &mut *items {
        item.agents.clear();
        item.servers.clear();
    }
    for terminal in terminals {
        let agent = terminal.is_agent();
        if !agent && terminal.urls().is_empty() && !terminal.labels.contains_key("hj-desk.server") {
            continue;
        }
        if let Some(index) = terminal_home(items, terminal) {
            let item = &mut items[index];
            if agent {
                item.agents.push(terminal.clone());
            } else {
                item.servers.push(terminal.clone());
            }
        }
    }
}

/// Update the existing link after a status/turn change. The caller verifies that the
/// address, worktree-matching facts and Agent/Server classification are unchanged.
pub fn update_linked_terminal(items: &mut [WorkItem], terminal: &Terminal) -> Option<usize> {
    for (index, item) in items.iter_mut().enumerate() {
        let linked = if terminal.is_agent() { &mut item.agents } else { &mut item.servers };
        if let Some(current) = linked.iter_mut().find(|current| current.address == terminal.address) {
            current.clone_from(terminal);
            return Some(index);
        }
    }
    None
}

/// Folder depth wins over labels, even when a terminal moved or was never labelled.
pub(crate) fn terminal_home(items: &[WorkItem], terminal: &Terminal) -> Option<usize> {
    items
        .iter()
        .enumerate()
        .filter_map(|(index, item)| {
            let path = item.worktree_path().filter(|path| terminal.is_in(path))?;
            Some((index, (path.components().count(), item.launch_labels(terminal))))
        })
        .max_by_key(|(_, priority)| *priority)
        .map(|(index, _)| index)
}

/// The items that carry this ticket, across every repository given.
pub fn for_ticket<'a>(items: &'a [WorkItem], key: &TicketKey) -> Vec<&'a WorkItem> {
    items.iter().filter(|item| item.tickets.contains(key)).collect()
}

/// How a branch for one or more tickets is named.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct BranchNaming {
    pub prefix: String,
    /// Between ticket keys. Git allows `,`; set `_` or `+` if a tool of yours does not.
    pub separator: String,
    pub slug_max: usize,
    /// A command that answers one prompt and exits, such as an Agent's `oneshot`. Start with
    /// Agent gives it the Tickets' titles and descriptions on stdin and the prompt as its last
    /// argument, and slugs its summary in place of the title. Empty names branches by title.
    pub generator: Vec<String>,
}

impl Default for BranchNaming {
    fn default() -> Self {
        let generator = crate::config::CLAUDE_ONESHOT.iter().map(|word| (*word).to_owned()).collect();
        Self { prefix: "feature/".into(), separator: ",".into(), slug_max: 40, generator }
    }
}

impl BranchNaming {
    /// `feature/ABC-134,ABC-135-short-title`. The slug is dropped when the
    /// title has nothing a branch name can carry (a title in Korean, say).
    /// `title` may also be a summary the generator wrote.
    pub fn name(&self, keys: &[TicketKey], title: &str) -> String {
        let keys = keys.iter().map(TicketKey::as_str).collect::<Vec<_>>().join(&self.separator);
        let slug = slug(title, self.slug_max);
        if slug.is_empty() { format!("{}{keys}", self.prefix) } else { format!("{}{keys}-{slug}", self.prefix) }
    }
}

/// Lowercase ASCII words joined by dashes, cut at a word boundary.
pub fn slug(text: &str, max: usize) -> String {
    let mut out = String::new();
    for word in text.split(|c: char| !c.is_ascii_alphanumeric()).filter(|w| !w.is_empty()) {
        if !out.is_empty() && out.len() + 1 + word.len() > max {
            break;
        }
        if !out.is_empty() {
            out.push('-');
        }
        out.push_str(&word.to_ascii_lowercase());
    }
    out.truncate(max);
    out
}

/// Why git would refuse this branch name, if it would.
pub fn branch_name_problem(name: &str) -> Option<&'static str> {
    if name.is_empty() || name == "@" {
        return Some("a branch needs a name");
    }
    if name.starts_with('-') || name.starts_with('/') || name.ends_with('/') || name.ends_with('.') || name.ends_with(".lock") {
        return Some("a branch name cannot start with - or /, or end with /, . or .lock");
    }
    if name.contains("..") || name.contains("//") || name.contains("@{") || name.contains("/.") || name.starts_with('.') {
        return Some("a branch name cannot contain .., //, @{ or a part that starts with a dot");
    }
    if name.chars().any(|c| c.is_ascii_control() || " ~^:?*[\\".contains(c)) {
        return Some("a branch name cannot contain spaces or any of ~ ^ : ? * [ \\");
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::forge::PrState;
    use std::path::Path;

    fn branch(name: &str, kind: RefKind, worktree: Option<&str>, at: i64) -> Branch {
        Branch {
            name: name.into(),
            kind,
            sha: "a".into(),
            upstream: None,
            ahead: 0,
            behind: 0,
            gone: false,
            worktree: worktree.map(PathBuf::from),
            is_head: false,
            committed_at: at,
            subject: String::new(),
        }
    }

    fn tree(path: &str, branch: &str, is_main: bool) -> Worktree {
        Worktree { path: path.into(), sha: "a".into(), branch: Some(branch.into()), is_main, locked: false, prunable: false }
    }

    fn terminal(address: &str, agent: Option<&str>, cwd: &str) -> Terminal {
        Terminal {
            address: address.into(),
            parent: None,
            agent: agent.map(str::to_owned),
            cwd: Some(cwd.into()),
            state: "live".into(),
            status: agent.map(|_| "idle".to_owned()),
            turn: None,
            place: None,
            name: None,
            labels: Default::default(),
        }
    }

    #[test]
    fn names_a_branch_for_several_tickets() {
        let keys: Vec<_> = ["ABC-134", "ABC-135", "ABC-136"].iter().map(|k| TicketKey::parse(k).unwrap()).collect();
        let naming = BranchNaming::default();
        let name = naming.name(&keys, "Fix: login & signup flow!");
        assert_eq!(name, "feature/ABC-134,ABC-135,ABC-136-fix-login-signup-flow");
        assert_eq!(branch_name_problem(&name), None);
        assert_eq!(TicketKey::find_all(&name), keys);
        assert_eq!(naming.name(&keys[..1], "로그인 수정"), "feature/ABC-134");
        let underscore = BranchNaming { separator: "_".into(), ..naming };
        assert_eq!(TicketKey::find_all(&underscore.name(&keys, "x")), keys);
    }

    #[test]
    fn rejects_names_git_refuses() {
        for bad in ["", "a b", "a..b", "-a", "a/", "a.lock", "a~1", "a:b", ".a", "a/.b"] {
            assert!(branch_name_problem(bad).is_some(), "{bad}");
        }
    }

    #[test]
    fn joins_branch_worktree_pr_and_agents() {
        let branches = [
            branch("main", RefKind::Local, Some("/r"), 10),
            branch("feature/ABC-1,ABC-2-x", RefKind::Local, Some("/r/.worktrees/x"), 30),
            branch("origin/feature/ABC-1,ABC-2-x", RefKind::Remote { remote: "origin".into() }, None, 20),
            branch("origin/feature/ABC-9-remote-only", RefKind::Remote { remote: "origin".into() }, None, 5),
        ];
        let trees = [tree("/r", "main", true), tree("/r/.worktrees/x", "feature/ABC-1,ABC-2-x", false)];
        let prs = [PullRequest {
            id: 7,
            title: "t".into(),
            source: "feature/ABC-1,ABC-2-x".into(),
            target: "dev".into(),
            state: PrState::Open,
            url: String::new(),
            author: String::new(),
            author_id: None,
            description: String::new(),
            reviewers: Vec::new(),
            approvals: 0,
            comments: 0,
            build: None,
            merged_at: None,
            updated_at: None,
        }];
        let mut server = terminal("t3", None, "/r/.worktrees/x");
        server.labels.insert("hj.url".into(), "https://x.test:3394/".into());
        let terminals =
            [terminal("t1", Some("claude-code"), "/r/.worktrees/x/src"), terminal("t2", Some("codex"), "/r"), server, terminal("t4", None, "/elsewhere")];

        let items = build("app", &branches, &trees, &prs, &terminals);
        assert_eq!(items.iter().map(|i| i.branch.as_str()).collect::<Vec<_>>(), ["feature/ABC-1,ABC-2-x", "main", "feature/ABC-9-remote-only"]);
        let item = &items[0];
        assert_eq!(item.tickets.len(), 2);
        assert!(item.local.is_some() && item.remote.is_some());
        assert_eq!(item.worktree_path().map(PathBuf::as_path), Some(Path::new("/r/.worktrees/x")));
        assert_eq!((item.prs.len(), item.agents.len(), item.servers.len()), (1, 1, 1));
        assert_eq!(item.agents[0].address, "t1");
        assert_eq!(items[1].agents[0].address, "t2");
        assert_eq!(for_ticket(&items, &TicketKey::parse("ABC-2").unwrap()).len(), 1);
    }

    #[test]
    fn five_hundred_branches_merge_by_name_and_keep_age_then_name_order() {
        let mut expected = Vec::new();
        let mut refs = Vec::new();
        for i in 0..500_i64 {
            let name = format!("feature/ABC-{}-item", i + 1);
            let local = branch(&name, RefKind::Local, None, i % 13);
            let upstream = branch(&format!("upstream/{name}"), RefKind::Remote { remote: "upstream".into() }, None, 100);
            let remote = branch(&format!("origin/{name}"), RefKind::Remote { remote: "origin".into() }, None, i % 23);
            expected.push((name, local.clone(), remote.clone()));
            // Check precedence with origin appearing both before and after upstream.
            refs.extend(if i % 2 == 0 { [remote, upstream, local] } else { [upstream, remote, local] });
        }
        refs.reverse();
        expected.sort_unstable_by(|(a, al, ar), (b, bl, br)| {
            bl.committed_at.max(br.committed_at).cmp(&al.committed_at.max(ar.committed_at)).then_with(|| a.cmp(b))
        });
        let items = build("app", &refs, &[], &[], &[]);
        assert_eq!(items.len(), 500);
        for (item, (name, local, remote)) in items.into_iter().zip(expected) {
            assert_eq!(item.branch, name);
            assert_eq!(item.tickets, TicketKey::find_all(&name));
            assert_eq!(item.local, Some(local));
            assert_eq!(item.remote, Some(remote));
        }
    }

    #[test]
    fn matching_tickets_and_branches_do_not_link_agents_across_repositories() {
        let branch = "feature/ABC-1-fix";
        let mut items = build("api", &[], &[tree("/work/api/fix", branch, false)], &[], &[]);
        items.extend(build("app", &[], &[tree("/work/app/fix", branch, false)], &[], &[]));
        let agent = |address, cwd| {
            let mut agent = terminal(address, Some("pi"), cwd);
            agent.labels.insert(BRANCH_LABEL.into(), branch.into());
            agent.labels.insert(TICKETS_LABEL.into(), "ABC-1".into());
            agent
        };
        let agents = [agent("app-agent", "/work/app/fix/src"), agent("unrelated", "/work/other/fix"), agent("api-agent", "/work/api/fix")];
        link_terminals(&mut items, &agents);
        assert_eq!(items[0].agents, [agents[2].clone()]);
        assert_eq!(items[1].agents, [agents[0].clone()]);
    }

    #[test]
    fn keeps_work_no_ticket_names() {
        // A branch with no ticket in its name, in a worktree outside the checkout, with an agent working in it.
        let branches = [branch("main", RefKind::Local, Some("/r"), 10), branch("spike-cache", RefKind::Local, Some("/elsewhere/spike"), 20)];
        let trees = [tree("/r", "main", true), tree("/elsewhere/spike", "spike-cache", false)];
        let items = build("app", &branches, &trees, &[], &[terminal("t1", Some("pi"), "/elsewhere/spike/src")]);
        let item = items.iter().find(|item| item.branch == "spike-cache").unwrap();
        assert!(item.tickets.is_empty());
        assert_eq!(item.agents.iter().map(|a| a.address.as_str()).collect::<Vec<_>>(), ["t1"]);
        assert_eq!(item.title(), "spike-cache");
    }

    #[test]
    fn a_detached_worktree_keeps_its_agents() {
        let detached =
            |path: &str, sha: &str| Worktree { path: path.into(), sha: sha.into(), branch: None, is_main: path == "/r", locked: false, prunable: false };
        let mut feature = branch("feature/ABC-3-x", RefKind::Local, None, 20);
        feature.sha = "f00d".into();
        let branches = [feature, branch("main", RefKind::Local, None, 10)];
        // jj leaves the checkout detached at the commit its bookmark is on; the other worktree is at no branch.
        let trees = [detached("/r", "f00d"), detached("/r/.worktrees/try", "beef1234567")];
        let terminals = [terminal("t1", Some("claude-code"), "/r"), terminal("t2", Some("codex"), "/r/.worktrees/try/src")];
        let items = build("app", &branches, &trees, &[], &terminals);

        let feature = items.iter().find(|item| item.branch == "feature/ABC-3-x").unwrap();
        assert_eq!(feature.worktree_path().map(PathBuf::as_path), Some(Path::new("/r")));
        assert_eq!(feature.agents[0].address, "t1");
        assert!(!feature.is_detached());

        let alone = items.iter().find(|item| item.is_detached()).unwrap();
        assert_eq!(alone.branch, "beef1234567");
        assert_eq!(alone.agents[0].address, "t2");
        assert!(alone.tickets.is_empty());
        assert_eq!(alone.title(), "try · detached beef123");
    }
}
