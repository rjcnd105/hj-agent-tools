//! `hj-desk <command>`: how agents and scripts change the desk. Every command
//! edits the settings file, and the running app reloads it, so "add a view of
//! my open bugs" asked of an agent becomes a new tab.

use crate::config::{Config, Desk, Project, Repo, ServerSpec, Tracker, View, id_from_name, unique_view_id};
use crate::ticket::GroupBy;
use anyhow::{Context, Result, anyhow, bail};
use std::path::{Path, PathBuf};

/// The commands, as the parity map names them.
pub const COMMANDS: &[&str] = &[
    "desk list",
    "desk add",
    "desk remove",
    "project remove",
    "view list",
    "view test",
    "view add",
    "view remove",
    "view move",
    "repo list",
    "repo add",
    "repo remove",
    "config path",
];

pub const HELP: &str = "\
hj-desk                       open the desk
hj-desk desk list            desks, one tab each
hj-desk desk add <name> [--tracker <id>] [--project <KEY>]...
                 [--jira-host <site.atlassian.net> --jira-email <email> | --linear-workspace <key>]
                              add a desk tab, configure a tracker, or list more of its projects
hj-desk desk remove <name>
hj-desk project remove <KEY> [--tracker <id>]
                              take a project out of its desk
hj-desk view list [--desk <name>]
                              a desk's ticket views, one tab each inside its tab
hj-desk view test --query <JQL or JSON IssueFilter> [--desk <name>] [--tracker <id>]
                              read the matching ticket count and five examples
hj-desk view add [--new] --name <name> --query <JQL or JSON IssueFilter> [--desk <name>] [--id <id>] [--tracker <id>]
                 [--group-by status|sprint|project|assignee|none]
                              add a view, or replace the one with the same id (use --new to only add)
hj-desk view remove <id> [--desk <name>]
hj-desk view move <id> up|down|<position> [--desk <name>]
                              --desk may be left out while there is one desk
hj-desk repo add <path> [--desk <name>] [--id <id>] [--project <KEY>]... [--base <branch>] [--no-worktree]
                 [--server-url <url with {port}> [--server-port <first port>] -- <server command>...]
                              add a repository and show it in a desk's tab; a new one needs
                              --desk while there are two desks or more
hj-desk repo remove <id>      take a repository out of the settings and every tab
hj-desk config path

Settings live in one JSON file (HJ_DESK_CONFIG, default ~/.config/hj-desk/config.json).
The open desk picks up every change within a second.";

/// Runs one command against the settings file and returns what to print.
pub fn run(args: &[String], config_path: &Path) -> Result<String> {
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    let mut config = Config::load(config_path)?;
    let out = match words.as_slice() {
        [] | ["help" | "--help" | "-h"] => return Ok(HELP.to_owned()),
        ["config", "path"] => return Ok(config_path.display().to_string()),
        ["desk", "list"] => {
            let line = |desk: &Desk| {
                let tracker = match desk.trackers.as_slice() {
                    [] => "no tracker".to_owned(),
                    [only] => only.tracker.site().to_owned(),
                    entries => entries.iter().map(|entry| format!("{} ({})", entry.id, entry.tracker.site())).collect::<Vec<_>>().join(", "),
                };
                format!("{}\t{tracker}\t{}\t{} views", desk.name, ids(desk.projects.iter().map(|p| &p.key)), desk.views.len())
            };
            return Ok(config.desks.iter().map(line).collect::<Vec<_>>().join("\n"));
        }
        ["desk", "add", name, rest @ ..] => {
            let mut flags = Flags::new(rest);
            let tracker_id = flags.take("--tracker")?;
            let tracker = match (flags.take("--jira-host")?, flags.take("--jira-email")?, flags.take("--linear-workspace")?) {
                (Some(host), Some(email), None) => Some(("jira", Tracker::jira(&host, &email))),
                (None, None, Some(workspace)) => Some(("linear", Tracker::Linear { workspace })),
                (None, None, None) => None,
                (_, _, Some(_)) => bail!("configure one tracker at a time"),
                _ => bail!("--jira-host and --jira-email go together"),
            };
            let mut projects = Vec::new();
            while let Some(project) = flags.take("--project")? {
                projects.push(project);
            }
            flags.done()?;
            let replaced = config.desk(name).is_some();
            if !replaced {
                config.desks.push(Desk { name: (*name).to_owned(), ..Default::default() });
            }
            let desk = config.desk_mut(name).expect("the desk is there");
            let tracker_id = match tracker {
                Some((default_id, tracker)) => {
                    let id = tracker_id.unwrap_or_else(|| default_id.to_owned());
                    if desk.tracker(&id).is_some_and(|old| old.name() != tracker.name()) {
                        bail!("tracker {id:?} is already used by another provider");
                    }
                    desk.upsert_tracker(id.clone(), tracker);
                    Some(id)
                }
                None => tracker_id,
            };
            if let Some(id) = &tracker_id {
                choose_tracker(desk, Some(id.clone()))?;
            }
            for key in projects {
                if desk.project(&key).is_none() {
                    let tracker = choose_tracker(desk, tracker_id.clone())?;
                    desk.projects.push(Project { key, tracker, ..Default::default() });
                }
            }
            format!("{} desk {name}", if replaced { "updated" } else { "added" })
        }
        ["desk", "remove", name] => {
            let before = config.desks.len();
            config.desks.retain(|desk| desk.name != *name);
            if config.desks.len() == before {
                bail!("no desk {name:?}; desks are: {}", ids(config.desks.iter().map(|desk| &desk.name)));
            }
            format!("removed desk {name} (its repositories stay)")
        }
        ["project", "remove", key, rest @ ..] => {
            let mut flags = Flags::new(rest);
            let tracker = flags.take("--tracker")?;
            flags.done()?;
            let Some(desk) = config.desks.iter_mut().find(|desk| desk.project(key).is_some()) else {
                bail!("no project {key:?}; projects are: {}", ids(config.projects().map(|p| &p.key)));
            };
            if let Some(id) = tracker
                && desk.project(key).is_some_and(|project| project.tracker != id)
            {
                bail!("project {key} does not use tracker {id:?}");
            }
            desk.projects.retain(|project| project.key != *key);
            format!("removed project {key} from desk {}", desk.name)
        }
        ["view", "list", rest @ ..] => {
            let mut flags = Flags::new(rest);
            let desk = desk(&mut config, &mut flags)?;
            flags.done()?;
            return Ok(desk.views.iter().map(|v| format!("{}\t{}\t{}\t{}", v.id, v.name, group_name(v.group_by), v.query)).collect::<Vec<_>>().join("\n"));
        }
        ["view", "add", rest @ ..] => {
            let new = rest.first() == Some(&"--new");
            let mut flags = Flags::new(if new { &rest[1..] } else { rest });
            let desk = desk(&mut config, &mut flags)?;
            let name = flags.take("--name")?.ok_or_else(|| anyhow!("view add needs --name"))?;
            let query = flags.take("--query")?.or(flags.take("--jql")?).ok_or_else(|| anyhow!("view add needs --query"))?;
            let given_id = flags.take("--id")?;
            let id = if new {
                anyhow::ensure!(!name.trim().is_empty(), "view add --new needs a nonempty --name");
                anyhow::ensure!(!query.trim().is_empty(), "view add --new needs a nonempty --query");
                given_id.unwrap_or_else(|| unique_view_id(&name, &desk.views))
            } else {
                given_id.unwrap_or_else(|| id_from_name(&name))
            };
            let previous = desk.views.iter().find(|v| v.id == id);
            anyhow::ensure!(!new || previous.is_none(), "view {id:?} already exists");
            let group_by = match flags.take("--group-by")? {
                Some(text) => parse_group(&text)?,
                None => previous.map_or(GroupBy::Status, |v| v.group_by),
            };
            let tracker = choose_tracker(desk, flags.take("--tracker")?.or_else(|| previous.map(|v| v.tracker.clone()).filter(|id| !id.is_empty())))?;
            flags.done()?;
            let replaced = previous.is_some();
            desk.upsert_view(View { id: id.clone(), name, tracker, query, group_by });
            format!("{} view {id}", if replaced { "updated" } else { "added" })
        }
        ["view", "remove", id, rest @ ..] => {
            let mut flags = Flags::new(rest);
            let desk = desk(&mut config, &mut flags)?;
            flags.done()?;
            let before = desk.views.len();
            desk.views.retain(|v| v.id != *id);
            if desk.views.len() == before {
                bail!("no view {id:?}; views are: {}", ids(desk.views.iter().map(|v| &v.id)));
            }
            format!("removed view {id}")
        }
        ["view", "move", id, to, rest @ ..] => {
            let mut flags = Flags::new(rest);
            let views = &mut desk(&mut config, &mut flags)?.views;
            flags.done()?;
            let from = views.iter().position(|v| v.id == *id).ok_or_else(|| anyhow!("no view {id:?}; views are: {}", ids(views.iter().map(|v| &v.id))))?;
            let last = views.len() - 1;
            let to = match *to {
                "up" => from.saturating_sub(1),
                "down" => (from + 1).min(last),
                position => position
                    .parse::<usize>()
                    .ok()
                    .filter(|p| *p >= 1)
                    .map(|p| (p - 1).min(last))
                    .ok_or_else(|| anyhow!("move to up, down or a position from 1"))?,
            };
            let view = views.remove(from);
            views.insert(to, view);
            format!("view {id} is now tab {}", to + 1)
        }
        ["repo", "list"] => {
            return Ok(config.repos.iter().map(|r| format!("{}\t{}\t{}", r.id, r.path.display(), r.projects.join(","))).collect::<Vec<_>>().join("\n"));
        }
        ["repo", "add", path, rest @ ..] => {
            let (rest, server_argv) = match rest.iter().position(|w| *w == "--") {
                Some(at) => (&rest[..at], rest[at + 1..].iter().map(|w| (*w).to_owned()).collect::<Vec<_>>()),
                None => (rest, Vec::new()),
            };
            let mut flags = Flags::new(rest);
            let path = PathBuf::from(path).canonicalize().with_context(|| format!("{path} is not a folder"))?;
            if !path.join(".git").exists() {
                bail!("{} is not a git repository's own checkout", path.display());
            }
            let id = flags.take("--id")?.unwrap_or_else(|| id_from_name(&path.file_name().unwrap_or_default().to_string_lossy()));
            let desk = flags.take("--desk")?;
            let mut projects = Vec::new();
            while let Some(project) = flags.take("--project")? {
                projects.push(project);
            }
            let base = flags.take("--base")?;
            let worktree = !flags.switch("--no-worktree");
            let server = match flags.take("--server-url")? {
                Some(url) => {
                    if server_argv.is_empty() {
                        bail!("--server-url needs the server command after --");
                    }
                    let port = flags.take("--server-port")?.map(|p| p.parse::<u16>().context("--server-port is a number")).transpose()?.unwrap_or(3000);
                    Some(ServerSpec { argv: server_argv, url, port })
                }
                None => None,
            };
            flags.done()?;
            let existing = config.repos.iter().position(|r| r.id == id);
            // An update keeps the tabs that show the repository; a new one goes in the only desk or the one named.
            let desk = match desk {
                Some(name) => Some(
                    config
                        .desk(&name)
                        .map(|desk| desk.name.clone())
                        .ok_or_else(|| anyhow!("no desk {name:?}; desks are: {}", ids(config.desks.iter().map(|desk| &desk.name))))?,
                ),
                None if existing.is_some() => None,
                None => match config.desks.as_slice() {
                    [] => None,
                    [only] => Some(only.name.clone()),
                    desks => bail!("name the desk that shows it with --desk; desks are: {}", ids(desks.iter().map(|desk| &desk.name))),
                },
            };
            // A metadata update cannot clear the existing Forge write guard.
            let read_only = existing.is_some_and(|at| config.repos[at].read_only);
            let repo = Repo { id: id.clone(), path, projects, forge: None, read_only, base, start_server: false, server, worktree };
            if let Some(at) = existing {
                config.repos[at] = repo
            } else {
                config.repos.push(repo)
            }
            let shown = match desk.and_then(|name| config.desk_mut(&name)) {
                Some(desk) => {
                    if !desk.repos.contains(&id) {
                        desk.repos.push(id.clone());
                    }
                    format!(" in desk {}", desk.name)
                }
                None => String::new(),
            };
            format!("{} repository {id}{shown}", if existing.is_some() { "updated" } else { "added" })
        }
        ["repo", "remove", id] => {
            if !config.remove_repo(id) {
                bail!("no repository {id:?}; repositories are: {}", ids(config.repos.iter().map(|r| &r.id)));
            }
            format!("removed repository {id} (its folder is untouched)")
        }
        _ => bail!("unknown command: {}\n\n{HELP}", words.join(" ")),
    };
    config.save(config_path)?;
    Ok(out)
}

fn choose_tracker(desk: &Desk, id: Option<String>) -> Result<String> {
    match (id, desk.trackers.as_slice()) {
        (Some(id), _) if desk.tracker(&id).is_some() => Ok(id),
        (Some(id), _) => bail!("desk {} has no tracker {id:?}", desk.name),
        (None, []) => Ok(String::new()),
        (None, [only]) => Ok(only.id.clone()),
        (None, entries) => bail!("name the tracker with --tracker; trackers are: {}", ids(entries.iter().map(|entry| &entry.id))),
    }
}

/// The desk a view command is about: the one `--desk` names, or the only
/// one there is.
fn desk<'a>(config: &'a mut Config, flags: &mut Flags) -> Result<&'a mut Desk> {
    let index = desk_index(config, flags.take("--desk")?)?;
    Ok(&mut config.desks[index])
}

fn desk_index(config: &Config, name: Option<String>) -> Result<usize> {
    let listed = ids(config.desks.iter().map(|desk| &desk.name));
    match name {
        Some(name) => config.desks.iter().position(|desk| desk.name == name).ok_or_else(|| anyhow!("no desk {name:?}; desks are: {listed}")),
        None if config.desks.len() == 1 => Ok(0),
        None if config.desks.is_empty() => {
            bail!("there is no desk yet: add one with `hj-desk desk add <name>`")
        }
        None => bail!("name the desk with --desk; desks are: {listed}"),
    }
}

/// Validated input for the read-only app command; core owns the CLI routing rules.
pub struct ViewTest {
    pub desk: String,
    pub tracker: String,
    pub query: String,
}

pub fn view_test(config: &Config, args: &[String]) -> Result<ViewTest> {
    let words: Vec<_> = args.iter().map(String::as_str).collect();
    let mut flags = Flags::new(&words);
    let desk = &config.desks[desk_index(config, flags.take("--desk")?)?];
    let tracker = choose_tracker(desk, flags.take("--tracker")?)?;
    anyhow::ensure!(!tracker.is_empty(), "desk {} has no tracker", desk.name);
    let query = flags.take("--query")?.filter(|query| !query.trim().is_empty()).ok_or_else(|| anyhow!("view test needs a nonempty --query"))?;
    flags.done()?;
    Ok(ViewTest { desk: desk.name.clone(), tracker, query })
}

fn ids<'a>(ids: impl Iterator<Item = &'a String>) -> String {
    let all: Vec<&str> = ids.map(String::as_str).collect();
    if all.is_empty() { "none yet".into() } else { all.join(", ") }
}

pub fn group_name(group: GroupBy) -> &'static str {
    match group {
        GroupBy::Status => "status",
        GroupBy::Sprint => "sprint",
        GroupBy::Project => "project",
        GroupBy::Assignee => "assignee",
        GroupBy::None => "none",
    }
}

pub fn parse_group(text: &str) -> Result<GroupBy> {
    [GroupBy::Status, GroupBy::Sprint, GroupBy::Project, GroupBy::Assignee, GroupBy::None]
        .into_iter()
        .find(|group| group_name(*group) == text)
        .ok_or_else(|| anyhow!("--group-by is one of status, sprint, project, assignee, none"))
}

/// `--flag value` pairs, taken out one by one so leftovers can be reported.
struct Flags {
    words: Vec<String>,
}

impl Flags {
    fn new(words: &[&str]) -> Self {
        Self { words: words.iter().map(|w| (*w).to_owned()).collect() }
    }

    fn take(&mut self, flag: &str) -> Result<Option<String>> {
        let Some(at) = self.words.iter().position(|w| w == flag) else {
            return Ok(None);
        };
        if at + 1 >= self.words.len() {
            bail!("{flag} needs a value");
        }
        self.words.remove(at);
        Ok(Some(self.words.remove(at)))
    }

    fn switch(&mut self, flag: &str) -> bool {
        match self.words.iter().position(|w| w == flag) {
            Some(at) => {
                self.words.remove(at);
                true
            }
            None => false,
        }
    }

    fn done(self) -> Result<()> {
        if self.words.is_empty() { Ok(()) } else { bail!("did not understand: {}", self.words.join(" ")) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run_in(path: &Path, line: &[&str]) -> Result<String> {
        run(&line.iter().map(|w| (*w).to_owned()).collect::<Vec<_>>(), path)
    }

    #[test]
    fn desk_add_diagnostic_matches_name_whitespace_rules() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.json");
        let problem = run_in(&path, &["desk", "add", "Bad!"]).unwrap_err();
        assert!(problem.to_string().contains("letters, digits, spaces, dashes"), "{problem}");
        assert!(!path.exists());
        assert_eq!(run_in(&path, &["desk", "add", "Shop Ops"]).unwrap(), "added desk Shop Ops");
    }

    #[test]
    fn a_second_create_only_view_with_the_same_name_keeps_the_first() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.json");
        run_in(&path, &["desk", "add", "Lab", "--jira-host", "example.atlassian.net", "--jira-email", "me@example.test"]).unwrap();
        let add = |query| run_in(&path, &["view", "add", "--new", "--name", "My Bugs", "--query", query]);
        assert_eq!(add("ABC-1").unwrap(), "added view my-bugs");
        let saved = Config::load(&path).unwrap().desks.remove(0).views.into_iter().find(|view| view.id == "my-bugs").unwrap();

        assert_eq!(add("ABC-2").unwrap(), "added view my-bugs-2");
        assert!(run_in(&path, &["view", "add", "--new", "--name", "Other", "--query", "ABC-3", "--id", "my-bugs"]).is_err());
        assert!(add(" ").is_err());
        let views = Config::load(&path).unwrap().desks.remove(0).views;
        assert_eq!(views[views.len() - 2], saved);
        assert_eq!((views.last().unwrap().id.as_str(), views.last().unwrap().query.as_str()), ("my-bugs-2", "ABC-2"));
    }

    #[test]
    fn an_agent_adds_reorders_and_removes_views() {
        let dir = std::env::temp_dir().join(format!("hj-desk-cli-{}", std::process::id()));
        let path = dir.join("config.json");
        assert!(run_in(&path, &["view", "list"]).unwrap_err().to_string().contains("hj-desk desk add"));
        assert_eq!(run_in(&path, &["desk", "add", "work", "--project", "ABC"]).unwrap(), "added desk work");
        assert_eq!(
            run_in(&path, &["view", "add", "--name", "My Bugs", "--query", "type = Bug AND assignee = currentUser()", "--group-by", "sprint"]).unwrap(),
            "added view my-bugs"
        );
        run_in(&path, &["view", "add", "--name", "Sprint", "--jql", "sprint in openSprints()"]).unwrap();
        // The same id again replaces the view and keeps its grouping.
        assert_eq!(run_in(&path, &["view", "add", "--id", "my-bugs", "--name", "Bugs", "--query", "type = Bug"]).unwrap(), "updated view my-bugs");
        assert_eq!(run_in(&path, &["view", "list"]).unwrap(), "my-bugs\tBugs\tsprint\ttype = Bug\nsprint\tSprint\tstatus\tsprint in openSprints()");
        assert_eq!(run_in(&path, &["view", "move", "sprint", "up"]).unwrap(), "view sprint is now tab 1");
        assert_eq!(Config::load(&path).unwrap().desks[0].views[0].id, "sprint");
        // The same name again connects the desk and lists more projects, keeping the ones it has.
        assert_eq!(
            run_in(
                &path,
                &["desk", "add", "work", "--jira-host", "https://acme.atlassian.net", "--jira-email", "me@acme.test", "--project", "XYZ", "--project", "ABC"]
            )
            .unwrap(),
            "updated desk work"
        );
        assert!(run_in(&path, &["desk", "add", "lab", "--jira-host", "https://acme.atlassian.net"]).unwrap_err().to_string().contains("go together"));
        // A second desk: its views are its own, and the commands ask which one.
        assert_eq!(run_in(&path, &["desk", "add", "lab"]).unwrap(), "added desk lab");
        assert!(run_in(&path, &["view", "list"]).unwrap_err().to_string().contains("desks are: work, lab"));
        run_in(&path, &["view", "add", "--desk", "lab", "--name", "Sprint", "--query", "project = LAB"]).unwrap();
        assert_eq!(run_in(&path, &["view", "move", "sprint", "1", "--desk", "lab"]).unwrap(), "view sprint is now tab 1");
        assert_eq!(run_in(&path, &["desk", "list"]).unwrap(), "work\tacme.atlassian.net\tABC, XYZ\t2 views\nlab\tno tracker\tnone yet\t1 views");
        assert_eq!(run_in(&path, &["project", "remove", "XYZ"]).unwrap(), "removed project XYZ from desk work");
        assert!(run_in(&path, &["project", "remove", "XYZ"]).unwrap_err().to_string().contains("projects are: ABC"));
        assert_eq!(run_in(&path, &["desk", "remove", "lab"]).unwrap(), "removed desk lab (its repositories stay)");
        run_in(&path, &["view", "remove", "sprint"]).unwrap();
        let err = run_in(&path, &["view", "remove", "sprint"]).unwrap_err().to_string();
        assert!(err.contains("views are: my-bugs"), "{err}");
        assert!(run_in(&path, &["view", "add", "--name", "x"]).unwrap_err().to_string().contains("--query"));
        assert!(run_in(&path, &["view", "add", "--name", "x", "--query", "q", "--colour", "red"]).unwrap_err().to_string().contains("--colour red"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn configures_two_trackers_and_targets_the_right_one() {
        let dir = std::env::temp_dir().join(format!("hj-desk-cli-trackers-{}", std::process::id()));
        let path = dir.join("config.json");
        run_in(&path, &["desk", "add", "acme", "--jira-host", "acme.atlassian.net", "--jira-email", "me@example.test", "--project", "ABC"]).unwrap();
        run_in(&path, &["desk", "add", "acme", "--tracker", "engineering", "--linear-workspace", "acme", "--project", "XYZ"]).unwrap();
        assert!(run_in(&path, &["view", "add", "--name", "New", "--query", "{}"]).unwrap_err().to_string().contains("--tracker"));
        run_in(&path, &["view", "add", "--name", "Linear issues", "--query", "{}", "--tracker", "engineering"]).unwrap();
        run_in(&path, &["view", "add", "--name", "Linear issues", "--query", r#"{"assignee":{"isMe":{"eq":true}}}"#]).unwrap();
        let config = Config::load(&path).unwrap();
        let desk = &config.desks[0];
        assert_eq!(desk.project("ABC").unwrap().tracker, "jira");
        assert_eq!(desk.project("XYZ").unwrap().tracker, "engineering");
        assert_eq!(desk.views.iter().find(|view| view.id == "linear-issues").unwrap().tracker, "engineering");
        assert!(run_in(&path, &["project", "remove", "XYZ", "--tracker", "jira"]).is_err());
        run_in(&path, &["project", "remove", "XYZ", "--tracker", "engineering"]).unwrap();
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn adds_a_repository_with_its_server() {
        let dir = std::env::temp_dir().join(format!("hj-desk-cli-repo-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("shop/.git")).unwrap();
        let path = dir.join("config.json");
        let shop = dir.join("shop");
        let line = [
            "repo",
            "add",
            shop.to_str().unwrap(),
            "--project",
            "ABC",
            "--project",
            "OPS",
            "--base",
            "dev",
            "--server-url",
            "https://shop-local.test:{port}/",
            "--server-port",
            "3394",
            "--",
            "pnpm",
            "dev",
            "--port",
            "{port}",
        ];
        run_in(&path, &["desk", "add", "work"]).unwrap();
        assert_eq!(run_in(&path, &line).unwrap(), "added repository shop in desk work");
        let mut config = Config::load(&path).unwrap();
        let repo = &config.repos[0];
        assert!(!repo.read_only, "new Repositories default to writable");
        assert_eq!((repo.projects.as_slice(), repo.base.as_deref(), repo.worktree), (["ABC".to_owned(), "OPS".to_owned()].as_slice(), Some("dev"), true));
        assert_eq!(repo.server.as_ref().unwrap().argv, ["pnpm", "dev", "--port", "{port}"]);
        assert!(run_in(&path, &["repo", "add", dir.to_str().unwrap()]).unwrap_err().to_string().contains("not a git repository"));
        // The guard is set in the config file, not by repo add.
        config.repos[0].read_only = true;
        config.save(&path).unwrap();
        // A second desk starts empty; adding the repository again shows it there too.
        run_in(&path, &["desk", "add", "lab"]).unwrap();
        assert_eq!(Config::load(&path).unwrap().desk("lab").unwrap().repos, [""; 0]);
        assert_eq!(run_in(&path, &["repo", "add", shop.to_str().unwrap()]).unwrap(), "updated repository shop");
        assert!(Config::load(&path).unwrap().repo("shop").unwrap().read_only, "metadata updates must preserve the write guard");
        std::fs::create_dir_all(dir.join("pay/.git")).unwrap();
        assert!(run_in(&path, &["repo", "add", dir.join("pay").to_str().unwrap()]).unwrap_err().to_string().contains("desks are: work, lab"));
        assert_eq!(run_in(&path, &["repo", "add", shop.to_str().unwrap(), "--desk", "lab"]).unwrap(), "updated repository shop in desk lab");
        assert!(Config::load(&path).unwrap().repo("shop").unwrap().read_only, "adding a Desk membership must preserve the write guard");
        assert_eq!(run_in(&path, &["repo", "remove", "shop"]).unwrap(), "removed repository shop (its folder is untouched)");
        assert!(Config::load(&path).unwrap().desks.iter().all(|desk| desk.repos.is_empty()));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
