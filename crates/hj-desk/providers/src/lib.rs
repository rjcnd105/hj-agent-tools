//! The part of hj-desk that talks to the network: Jira Cloud, Bitbucket Cloud,
//! GitHub through `gh`, Slack, and the secrets they need.

pub mod bitbucket;
pub mod connect;
pub mod github;
pub mod http;
pub mod jira;
pub mod linear;
pub mod secret;
pub mod slack;
mod ticket_body;
pub mod time;

use anyhow::Result;
use hj_desk_core::config::{Config, Desk, Repo, Tracker};
use hj_desk_core::forge::{Forge, ForgeRef, ReadOnlyForge};
use hj_desk_core::run::Runner;
use hj_desk_core::ticket::{ReadOnlyTicketProvider, TicketProvider, Trackers};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, OnceLock, Weak};

pub use secret::secret;

pub const JIRA_API_TOKEN: &str = "JIRA_API_TOKEN";
pub const LINEAR_API_KEY: &str = "LINEAR_API_KEY";
pub const BITBUCKET_API_TOKEN: &str = "BITBUCKET_API_TOKEN";
pub const SLACK_TOKEN: &str = "SLACK_TOKEN";
pub const ATLASSIAN_EMAIL: &str = "ATLASSIAN_EMAIL";

/// The secret a Jira site's token is kept under when it has one of its own:
/// `JIRA_API_TOKEN@acme.atlassian.net`. Two sites then need not share a token.
pub fn jira_token_name(tracker: &Tracker) -> String {
    format!("{JIRA_API_TOKEN}@{}", tracker.site())
}

pub fn linear_token_name(workspace: &str) -> String {
    scoped(LINEAR_API_KEY, workspace)
}

/// The name a secret is kept under for one desk only: `SLACK_TOKEN@work`.
pub fn scoped(name: &str, desk: &str) -> String {
    format!("{name}@{desk}")
}

/// The secret a desk reads: its own, else the one every desk shares. The
/// error for a missing one names the desk's own, the one Connect keeps.
pub fn desk_secret(runner: &dyn Runner, name: &str, desk: &str) -> Result<String> {
    let own = scoped(name, desk);
    secret(runner, &own).or_else(|| secret(runner, name)).ok_or_else(|| secret::missing_as(&own, name))
}

/// A secret a connection needs: its name and whether it is set, never its value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Token {
    pub name: String,
    pub found: bool,
}

impl Token {
    fn read(runner: &dyn Runner, name: &str) -> Self {
        Self { name: name.to_owned(), found: secret(runner, name).is_some() }
    }

    /// The more specific token when it is set, else the shared one when that is; a missing token goes by the specific name.
    fn first(runner: &dyn Runner, own: &str, shared: &str) -> Self {
        let own = Token::read(runner, own);
        if own.found { own } else { Some(Token::read(runner, shared)).filter(|shared| shared.found).unwrap_or(own) }
    }

    /// The command that stores it. It asks for the value, so no secret is typed into the app.
    pub fn add_command(&self) -> String {
        format!("security add-generic-password -s {} -a {} -w", secret::SERVICE, self.name)
    }
}

/// The token a tracker reads with. A missing one is named after the site, so two sites can each have their own.
pub fn tracker_token(tracker: &Tracker, runner: &dyn Runner) -> Token {
    match tracker {
        Tracker::Jira { .. } => Token::first(runner, &jira_token_name(tracker), JIRA_API_TOKEN),
        Tracker::Linear { workspace } => Token::read(runner, &linear_token_name(workspace)),
    }
}

/// The token a desk's pull request host reads with. GitHub goes through `gh` and has none here.
pub fn forge_token(forge: &ForgeRef, desk: &str, runner: &dyn Runner) -> Option<Token> {
    matches!(forge, ForgeRef::Bitbucket { .. }).then(|| Token::first(runner, &scoped(BITBUCKET_API_TOKEN, desk), BITBUCKET_API_TOKEN))
}

pub fn slack_token(desk: &str, runner: &dyn Runner) -> Token {
    Token::first(runner, &scoped(SLACK_TOKEN, desk), SLACK_TOKEN)
}

/// Connects every desk's tracker, keeping the reason for each one that cannot be.
pub fn trackers(config: &Config, runner: &dyn Runner) -> Trackers {
    let mut trackers = Trackers::default();
    for desk in &config.desks {
        trackers.add_desk(&desk.name);
        for entry in &desk.trackers {
            let connection = ticket_provider(&entry.tracker, runner)
                .map(|provider| -> Arc<dyn TicketProvider> {
                    let provider = Arc::from(provider);
                    if desk.read_only || entry.read_only {
                        Arc::new(ReadOnlyTicketProvider::new(provider, format!("{}/{} ({})", desk.name, entry.id, entry.tracker.site())))
                    } else {
                        provider
                    }
                })
                .map_err(|err| format!("{err:#}"));
            trackers.connect_tracker(&desk.name, &entry.id, connection);
        }
        for project in &desk.projects {
            trackers.route_project(&project.key, &desk.name, &project.tracker);
        }
    }
    trackers
}

pub fn ticket_provider(tracker: &Tracker, runner: &dyn Runner) -> Result<Box<dyn TicketProvider>> {
    match tracker {
        Tracker::Jira { host, email } => {
            let email = match email.trim() {
                "" => secret(runner, ATLASSIAN_EMAIL).ok_or_else(|| secret::missing(ATLASSIAN_EMAIL))?,
                email => email.to_owned(),
            };
            let site = jira_token_name(tracker);
            let token = secret(runner, &site).or_else(|| secret(runner, JIRA_API_TOKEN)).ok_or_else(|| secret::missing_as(&site, JIRA_API_TOKEN))?;
            Ok(Box::new(jira::Jira::new(Arc::new(http::Ureq::new()), host, &email, &token, None)))
        }
        Tracker::Linear { workspace } => {
            let name = linear_token_name(workspace);
            let token = secret(runner, &name).ok_or_else(|| secret::missing(&name))?;
            Ok(Box::new(linear::Linear::new(Arc::new(http::Ureq::new()), &token)))
        }
    }
}

/// The Atlassian email a desk's Bitbucket goes by: the one kept when Bitbucket
/// was connected, else that of the desk's Jira, else the one every desk shares.
fn bitbucket_email(desk: Option<&Desk>, runner: &dyn Runner) -> Result<String> {
    let own = desk.and_then(|desk| secret(runner, &scoped(ATLASSIAN_EMAIL, &desk.name)));
    let jira = || {
        desk?.trackers.iter().find_map(|entry| match &entry.tracker {
            Tracker::Jira { email, .. } if !email.trim().is_empty() => Some(email.trim().to_owned()),
            _ => None,
        })
    };
    own.or_else(jira).or_else(|| secret(runner, ATLASSIAN_EMAIL)).ok_or_else(|| secret::missing(ATLASSIAN_EMAIL))
}

pub(crate) type ForgeAccount = Arc<ForgeAccountCache>;

/// Cache a resolved identity and share each attempt across concurrent callers
/// signed in as the same account.
#[derive(Default)]
pub(crate) struct ForgeAccountCache {
    identity: OnceLock<String>,
    // Keep no completed failure alive after the last caller leaves its attempt.
    pending: Mutex<Weak<OnceLock<()>>>,
}

impl ForgeAccountCache {
    fn join_attempt(&self) -> Arc<OnceLock<()>> {
        let mut pending = self.pending.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(attempt) = pending.upgrade() {
            return attempt;
        }
        let attempt = Arc::new(OnceLock::new());
        *pending = Arc::downgrade(&attempt);
        attempt
    }

    pub(crate) fn cached(&self) -> Option<&str> {
        self.identity.get().map(String::as_str)
    }

    pub(crate) fn resolve(&self, fetch: impl FnOnce() -> Option<String>) -> Option<&str> {
        if let Some(identity) = self.cached() {
            return Some(identity);
        }

        let attempt = self.join_attempt();
        // The attempt itself completes even on failure. A later attempt can
        // still fill identity, which is never set to a failure.
        attempt.get_or_init(|| {
            if self.identity.get().is_none()
                && let Some(identity) = fetch()
            {
                self.identity.get_or_init(|| identity);
            }
        });
        self.cached()
    }
}

/// Build repository clients that share a cached identity per sign-in. Drop
/// the factory after connecting: only the lookup caches live with the clients.
#[derive(Default)]
pub struct Forges {
    github: ForgeAccount,
    bitbucket: BTreeMap<(String, String), ForgeAccount>,
}

impl Forges {
    /// The Forge of a Repository, signed in as the Desk it belongs to.
    pub fn connect(&mut self, forge: &ForgeRef, config: &Config, repo: &Repo, runner: Arc<dyn Runner>) -> Result<Box<dyn Forge>> {
        let desk = config.desk_of_repo(repo);
        let provider: Box<dyn Forge> = match forge {
            ForgeRef::Bitbucket { workspace, slug } => {
                let email = bitbucket_email(desk, runner.as_ref())?;
                let token = match desk {
                    Some(desk) => desk_secret(runner.as_ref(), BITBUCKET_API_TOKEN, &desk.name)?,
                    None => secret(runner.as_ref(), BITBUCKET_API_TOKEN).ok_or_else(|| secret::missing(BITBUCKET_API_TOKEN))?,
                };
                let provider = bitbucket::Bitbucket::new(Arc::new(http::Ureq::new()), workspace, slug, &email, &token);
                let account = self.bitbucket.entry((email, token)).or_default().clone();
                Box::new(provider.with_account(account))
            }
            ForgeRef::Github { owner, repo } => Box::new(github::Github::new(runner, owner, repo).with_account(self.github.clone())),
        };
        // Repositories share a client across Desks. A read-only Desk cannot
        // lose protection because another Desk displaying it signs in first.
        let read_only = repo.read_only || desk.is_some_and(|desk| desk.read_only) || config.desks.iter().any(|desk| desk.read_only && repo.in_desk(desk));
        Ok(if read_only { Box::new(ReadOnlyForge::new(provider, &repo.id)) } else { provider })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::secret::testing::FakeRunner;

    #[test]
    fn concurrent_account_failures_share_one_lookup_then_allow_a_retry() {
        use std::sync::{
            Barrier,
            atomic::{AtomicUsize, Ordering},
        };

        let cache = ForgeAccountCache::default();
        let lookups = AtomicUsize::new(0);
        let start = Barrier::new(8);
        // Simulate an enrolled caller staying in this attempt until its peers
        // have read the result, independently of thread scheduling.
        let enrolled = cache.join_attempt();
        std::thread::scope(|threads| {
            for _ in 0..8 {
                threads.spawn(|| {
                    start.wait();
                    assert_eq!(
                        cache.resolve(|| {
                            lookups.fetch_add(1, Ordering::Relaxed);
                            None
                        }),
                        None
                    );
                });
            }
        });
        assert_eq!(lookups.load(Ordering::Relaxed), 1);
        drop(enrolled);

        assert_eq!(
            cache.resolve(|| {
                lookups.fetch_add(1, Ordering::Relaxed);
                Some("recovered".into())
            }),
            Some("recovered")
        );
        assert_eq!(cache.resolve(|| panic!("cached reads must not fetch")), Some("recovered"));
        assert_eq!(lookups.load(Ordering::Relaxed), 2);
    }

    fn desk(name: &str, tracker: Option<Tracker>, projects: &[&str]) -> Desk {
        let mut desk = Desk {
            name: name.into(),
            projects: projects.iter().map(|key| hj_desk_core::config::Project { key: (*key).into(), ..Default::default() }).collect(),
            ..Default::default()
        };
        if let Some(tracker) = tracker {
            desk.upsert_tracker("jira".into(), tracker);
        }
        desk
    }

    fn jira(email: &str) -> Option<Tracker> {
        Some(Tracker::Jira { host: "https://acme.atlassian.net/".into(), email: email.into() })
    }

    fn repo(projects: &[&str]) -> Repo {
        Repo {
            id: "r".into(),
            path: "/r".into(),
            projects: projects.iter().map(|p| (*p).to_owned()).collect(),
            forge: None,
            read_only: false,
            base: None,
            server: None,
            worktree: true,
            start_server: false,
        }
    }

    /// The keychain accounts asked for, in order.
    fn asked(runner: &FakeRunner) -> Vec<String> {
        runner.argvs().into_iter().map(|argv| argv[5].clone()).collect()
    }

    // These tests assume the variables are not exported in the test environment;
    // the fake keychain answers "not found" (exit 44) where a test says so.
    #[test]
    fn missing_token_error_names_it_and_the_fix() {
        if std::env::var_os(JIRA_API_TOKEN).is_some() {
            return;
        }
        let runner = FakeRunner::new([(44, ""), (44, "")]);
        let err = ticket_provider(&jira("me@acme.com").unwrap(), &runner).err().unwrap().to_string();
        // The fix names the site's own account, the one Connect keeps, so two sites never share a token by accident.
        assert!(err.contains("security add-generic-password -s hj-desk -a JIRA_API_TOKEN@acme.atlassian.net -w"), "{err}");
        assert!(err.ends_with("or export JIRA_API_TOKEN"), "{err}");
        // The site's own token is asked for first, the shared one second.
        assert_eq!(asked(&runner), ["JIRA_API_TOKEN@acme.atlassian.net", "JIRA_API_TOKEN"]);
    }

    #[test]
    fn a_desk_connects_its_own_tracker_for_all_its_projects() {
        let config = Config { desks: vec![desk("work", jira("me@acme.com"), &["ABC", "XYZ"]), desk("lab", None, &["LAB"])], ..Default::default() };
        let trackers = trackers(&config, &FakeRunner::new([(0, "site-token\n")]));
        assert!(trackers.in_desk("work").is_ok() && trackers.of("XYZ").is_ok());
        assert!(trackers.in_desk("lab").err().unwrap().to_string().contains("has no tracker"));
        assert!(trackers.of("LAB").is_err());
    }

    #[test]
    fn configured_desk_or_connection_marks_both_tracker_types_read_only() {
        use hj_desk_core::ticket::TicketKey;

        for tracker in [Tracker::jira("tracker.invalid", "tester@example.test"), Tracker::Linear { workspace: "hj-desk-offline-fixture".into() }] {
            for (desk_read_only, connection_read_only) in [(false, false), (true, false), (false, true), (true, true)] {
                let mut desk = desk("lab", Some(tracker.clone()), &["ABC"]);
                desk.read_only = desk_read_only;
                desk.trackers[0].read_only = connection_read_only;
                desk.trackers[0].id = "bugs".into();
                desk.projects[0].tracker = "bugs".into();
                let config = Config { desks: vec![desk], ..Config::default() };
                let runner = FakeRunner::new([(0, "fixture-token\n")]);
                let trackers = trackers(&config, &runner);
                let provider = trackers.of("ABC").unwrap();
                let guarded = desk_read_only || connection_read_only;
                assert_eq!(provider.is_read_only(), guarded);
                if guarded {
                    let before = runner.argvs();
                    let error = provider.transition_to(&TicketKey::parse("ABC-12").unwrap(), "Done").unwrap_err().to_string();
                    assert!(error.contains("Tracker lab/bugs") && error.contains("is read-only"));
                    assert_eq!(runner.argvs(), before);
                }
            }
        }
    }

    #[test]
    fn forge_connections_enforce_repository_and_desk_guards_without_commands() {
        let github = ForgeRef::Github { owner: "fixture".into(), repo: "r".into() };
        let bitbucket = ForgeRef::Bitbucket { workspace: "fixture".into(), slug: "r".into() };
        for forge in [github, bitbucket] {
            for (desk_read_only, repo_read_only) in [(false, false), (true, false), (false, true), (true, true)] {
                let primary = Desk { name: "primary".into(), repos: vec!["r".into()], ..Default::default() };
                // The backend reuses the Repository's client in every Desk displaying it.
                let secondary = Desk { name: "lab".into(), repos: vec!["r".into()], read_only: desk_read_only, ..Default::default() };
                let config = Config { desks: vec![primary, secondary], ..Config::default() };
                let repo = Repo { read_only: repo_read_only, ..repo(&[]) };
                let runner = Arc::new(FakeRunner::new([(0, "fixture@example.test\n"), (0, "fixture-token\n")]));
                let provider = Forges::default().connect(&forge, &config, &repo, runner.clone()).unwrap();
                let guarded = desk_read_only || repo_read_only;
                assert_eq!(provider.is_read_only(), guarded);
                if guarded {
                    let before = runner.argvs();
                    let error = provider.approve(1).unwrap_err().to_string();
                    assert_eq!(error, "Forge for Repository r is read-only: cannot approve a pull request");
                    assert_eq!(runner.argvs(), before);
                }
            }
        }
    }

    #[test]
    fn bitbucket_signs_in_as_the_repositorys_desk() {
        if [ATLASSIAN_EMAIL, BITBUCKET_API_TOKEN].iter().any(|name| std::env::var_os(name).is_some()) {
            return;
        }
        let lab = Some(Tracker::Jira { host: "https://lab.atlassian.net".into(), email: "me@lab.test".into() });
        let mut config = Config { desks: vec![desk("work", jira("me@acme.com"), &["ABC"]), desk("lab", lab, &["LAB"])], ..Default::default() };
        config.desks[1].repos = vec!["r".into()];
        let bitbucket = ForgeRef::Bitbucket { workspace: "ws".into(), slug: "r".into() };
        let mut forges = Forges::default();

        // The desk kept neither an email nor a token of its own: its Jira email and the shared token answer.
        let runner = Arc::new(FakeRunner::new([(44, ""), (44, ""), (0, "tok\n")]));
        assert_eq!(forges.connect(&bitbucket, &config, &repo(&["LAB"]), runner.clone()).unwrap().id(), "bitbucket");
        assert_eq!(asked(&runner), ["ATLASSIAN_EMAIL@lab", "BITBUCKET_API_TOKEN@lab", "BITBUCKET_API_TOKEN"]);

        // A repository no desk shows reads in the first desk, and a desk's own email and token win.
        config.desks[1].repos.clear();
        let runner = Arc::new(FakeRunner::new([(0, "bb@acme.com\n"), (0, "own\n")]));
        forges.connect(&bitbucket, &config, &repo(&["LAB"]), runner.clone()).unwrap();
        assert_eq!(asked(&runner), ["ATLASSIAN_EMAIL@work", "BITBUCKET_API_TOKEN@work"]);

        // No token anywhere: the fix names the desk's own.
        let runner = Arc::new(FakeRunner::new([(44, ""), (44, ""), (44, "")]));
        let err = forges.connect(&bitbucket, &config, &repo(&["ABC"]), runner).err().unwrap().to_string();
        assert!(err.starts_with("BITBUCKET_API_TOKEN@work is not set"), "{err}");

        let gh =
            forges.connect(&ForgeRef::Github { owner: "o".into(), repo: "r".into() }, &Config::default(), &repo(&[]), Arc::new(FakeRunner::default())).unwrap();
        assert_eq!(gh.id(), "github");
    }

    #[test]
    fn a_token_row_names_the_desks_own_token_until_only_the_shared_one_is_set() {
        if [SLACK_TOKEN, BITBUCKET_API_TOKEN].iter().any(|name| std::env::var_os(name).is_some()) {
            return;
        }
        assert_eq!(slack_token("work", &FakeRunner::new([(0, "x\n")])), Token { name: "SLACK_TOKEN@work".into(), found: true });
        assert_eq!(slack_token("work", &FakeRunner::new([(44, ""), (0, "x\n")])), Token { name: "SLACK_TOKEN".into(), found: true });
        assert_eq!(slack_token("work", &FakeRunner::new([(44, ""), (44, "")])), Token { name: "SLACK_TOKEN@work".into(), found: false });
        assert_eq!(forge_token(&ForgeRef::Github { owner: "o".into(), repo: "r".into() }, "work", &FakeRunner::default()), None);
    }
}
