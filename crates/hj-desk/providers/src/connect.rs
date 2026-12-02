//! Connecting a desk to the services it works with. What a person types is
//! tried against the service first, and a token is kept only once the service
//! accepts it, so a wrong one never replaces a working one.

use crate::http::Http;
use crate::{ATLASSIAN_EMAIL, BITBUCKET_API_TOKEN, SLACK_TOKEN, bitbucket, jira, jira_token_name, linear, linear_token_name, scoped, secret, slack};
use anyhow::{Context, Result, bail};
use hj_desk_core::config::{Config, Desk, Tracker};
use hj_desk_core::forge::ForgeRef;
use hj_desk_core::run::{Cmd, Runner};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Service {
    Jira,
    Linear,
    Bitbucket,
    Github,
    Slack,
}

/// One thing a Connect form asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Field {
    Host,
    Workspace,
    Email,
    Token,
}

impl Service {
    pub const ALL: [Service; 5] = [Service::Jira, Service::Linear, Service::Bitbucket, Service::Github, Service::Slack];

    pub fn tracker_id(self) -> Option<&'static str> {
        match self {
            Self::Jira => Some("jira"),
            Self::Linear => Some("linear"),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Service::Jira => "Jira",
            Service::Linear => "Linear",
            Service::Bitbucket => "Bitbucket",
            Service::Github => "GitHub",
            Service::Slack => "Slack",
        }
    }

    /// What its Connect form asks for, in order. GitHub asks for nothing: `gh` holds its sign-in.
    pub fn asks(self) -> &'static [Field] {
        match self {
            Service::Jira => &[Field::Host, Field::Email, Field::Token],
            Service::Linear => &[Field::Workspace, Field::Token],
            Service::Bitbucket => &[Field::Email, Field::Token],
            Service::Github => &[],
            Service::Slack => &[Field::Token],
        }
    }

    /// The page where a person makes the token.
    pub fn token_page(self) -> Option<&'static str> {
        match self {
            Service::Jira | Service::Bitbucket => Some("https://id.atlassian.com/manage-profile/security/api-tokens"),
            Service::Linear => Some("https://linear.app/settings/account/security"),
            Service::Slack => Some("https://api.slack.com/apps"),
            Service::Github => None,
        }
    }

    /// What the token must be allowed to do, for the line under the form.
    pub fn needs(self) -> &'static str {
        match self {
            Service::Jira => "An Atlassian API token of the account that works on the site.",
            Service::Linear => "A personal Linear API key for the workspace, with access to the teams you want to use.",
            Service::Bitbucket => "An Atlassian API token with scopes for Bitbucket: read account, read repositories, read and write pull requests.",
            Service::Github => "Signs in through gh: run `gh auth login` once in a terminal.",
            Service::Slack => "A user token (xoxp-) that can read the history of the deploy channels.",
        }
    }
}

/// What a person typed into a Connect form; a field the service does not ask
/// for stays empty. Deliberately not `Debug`: it carries a token.
#[derive(Clone, Default)]
pub struct Typed {
    pub host: String,
    pub workspace: String,
    pub email: String,
    pub token: String,
}

/// A connection that was just made.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Connected {
    /// Who the service says signed in.
    pub who: String,
    /// The tracker to save as the desk's own, when the service is one.
    pub tracker: Option<Tracker>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    /// Nothing to sign in with.
    Off,
    /// Signed in with what every desk shares: a token kept without a desk, or `gh`.
    Shared,
    /// Signed in with what Connect kept for this desk.
    Own,
}

/// How a desk stands with one service, without any secret.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Connection {
    pub service: Service,
    pub tracker_id: Option<String>,
    pub state: State,
    /// The site or account it goes by, when that is known without asking the network.
    pub account: Option<String>,
}

fn state(runner: &dyn Runner, own: &str, shared: &str) -> State {
    if secret(runner, own).is_some() {
        State::Own
    } else if secret(runner, shared).is_some() {
        State::Shared
    } else {
        State::Off
    }
}

/// How a desk stands with every service. It reads the keychain and asks `gh`
/// for its saved sign-in; nothing goes to the network.
pub fn status(desk: &Desk, runner: &dyn Runner) -> Vec<Connection> {
    let mut connections: Vec<_> = desk
        .trackers
        .iter()
        .map(|entry| {
            let (service, state, account) = match &entry.tracker {
                tracker @ Tracker::Jira { email, .. } => {
                    (Service::Jira, state(runner, &jira_token_name(tracker), crate::JIRA_API_TOKEN), format!("{} as {email}", tracker.site()))
                }
                Tracker::Linear { workspace } => {
                    (Service::Linear, if secret(runner, &linear_token_name(workspace)).is_some() { State::Own } else { State::Off }, workspace.clone())
                }
            };
            Connection { service, tracker_id: Some(entry.id.clone()), state, account: Some(account) }
        })
        .collect();
    if connections.is_empty() {
        connections.push(Connection { service: Service::Jira, tracker_id: Some("jira".into()), state: State::Off, account: None });
    }
    let bitbucket = Connection {
        service: Service::Bitbucket,
        tracker_id: None,
        state: state(runner, &scoped(BITBUCKET_API_TOKEN, &desk.name), BITBUCKET_API_TOKEN),
        account: secret(runner, &scoped(ATLASSIAN_EMAIL, &desk.name)),
    };
    let signed_in = runner.run(&Cmd::new("gh").args(["auth", "token"])).is_ok_and(|out| out.code == 0 && !out.stdout.trim().is_empty());
    let github = Connection { service: Service::Github, tracker_id: None, state: if signed_in { State::Shared } else { State::Off }, account: None };
    let slack = Connection { service: Service::Slack, tracker_id: None, state: state(runner, &scoped(SLACK_TOKEN, &desk.name), SLACK_TOKEN), account: None };
    connections.extend([bitbucket, github, slack]);
    connections
}

fn typed<'a>(text: &'a str, what: &str) -> Result<&'a str> {
    match text.trim() {
        "" => bail!("type {what}"),
        text => Ok(text),
    }
}

/// Signs in with what was typed, then keeps the token for the desk and runs
/// `save` with the new connection, for the caller to write the settings. A
/// token is kept only once the service accepts it. If `save` fails, the keychain
/// gets back what it held, so a failed reconnect never replaces a working token.
/// `repo` is one of the desk's Bitbucket repositories, for a token that may
/// read repositories and not its own account.
pub fn connect(
    service: Service,
    desk: &Desk,
    form: &Typed,
    repo: Option<&ForgeRef>,
    http: &dyn Http,
    runner: &dyn Runner,
    save: impl FnOnce(&Connected) -> Result<()>,
) -> Result<Connected> {
    let (connected, keep) = match service {
        Service::Jira => {
            let host = typed(&form.host, "the Jira site, such as acme.atlassian.net")?;
            let tracker = Tracker::jira(host, typed(&form.email, "the email of the Atlassian account")?);
            let token = typed(&form.token, "the API token")?;
            let Tracker::Jira { host, email } = &tracker else { unreachable!() };
            let who = jira::whoami(http, host, email, token).with_context(|| format!("{} did not accept this email and token", tracker.site()))?;
            let keep = vec![(jira_token_name(&tracker), Some(token.to_owned()))];
            (Connected { who, tracker: Some(tracker) }, keep)
        }
        Service::Linear => {
            let workspace = typed(&form.workspace, "the Linear workspace URL key, such as acme in linear.app/acme")?;
            anyhow::ensure!(Tracker::is_linear_workspace(workspace), "type only the Linear workspace URL key, such as acme");
            let token = typed(&form.token, "the personal API key")?;
            let who = linear::whoami(http, workspace, token).context("Linear did not accept this workspace and API key")?;
            let tracker = Tracker::Linear { workspace: workspace.to_owned() };
            (Connected { who, tracker: Some(tracker) }, vec![(linear_token_name(workspace), Some(token.to_owned()))])
        }
        Service::Bitbucket => {
            let email = typed(&form.email, "the email of the Atlassian account")?;
            let token = typed(&form.token, "the API token")?;
            let repo = match repo {
                Some(ForgeRef::Bitbucket { workspace, slug }) => Some((workspace.as_str(), slug.as_str())),
                _ => None,
            };
            let who = bitbucket::whoami(http, email, token, repo).context("Bitbucket did not accept this email and token")?;
            let keep = vec![(scoped(BITBUCKET_API_TOKEN, &desk.name), Some(token.to_owned())), (scoped(ATLASSIAN_EMAIL, &desk.name), Some(email.to_owned()))];
            (Connected { who, tracker: None }, keep)
        }
        Service::Slack => {
            let token = typed(&form.token, "the Slack token")?;
            let who = slack::whoami(http, token)?;
            (Connected { who, tracker: None }, vec![(scoped(SLACK_TOKEN, &desk.name), Some(token.to_owned()))])
        }
        Service::Github => {
            let out = runner.run(&Cmd::new("gh").args(["api", "user", "--jq", ".login"]))?;
            match out.stdout.trim() {
                login if out.code == 0 && !login.is_empty() => (Connected { who: login.to_owned(), tracker: None }, Vec::new()),
                _ => bail!("GitHub is not signed in: run `gh auth login` in a terminal, then press Connect again"),
            }
        }
    };
    keep_then_save(runner, &keep, || save(&connected))?;
    Ok(connected)
}

/// Forgets what Connect kept for the desk. `save` runs first, for the caller
/// to write the settings without it, and the keychain is changed only once that
/// succeeds, so the settings never point at a token that is gone. A token every
/// desk shares stays, and so does a Jira site's token while another desk still
/// uses the site.
pub fn disconnect(
    service: Service,
    tracker_id: Option<&str>,
    desk: &Desk,
    config: &Config,
    runner: &dyn Runner,
    save: impl FnOnce() -> Result<()>,
) -> Result<()> {
    let forget = match service {
        Service::Jira | Service::Linear => {
            let id = tracker_id.ok_or_else(|| anyhow::anyhow!("choose a tracker to disconnect"))?;
            let secret_name = |tracker: &Tracker| match tracker {
                Tracker::Jira { .. } => jira_token_name(tracker),
                Tracker::Linear { workspace } => linear_token_name(workspace),
            };
            let name = desk.tracker(id).map(secret_name).ok_or_else(|| anyhow::anyhow!("no tracker {id:?}"))?;
            let another_uses_it = config
                .desks
                .iter()
                .any(|other| other.trackers.iter().any(|entry| (other.name != desk.name || entry.id != id) && secret_name(&entry.tracker) == name));
            if another_uses_it { Vec::new() } else { vec![name] }
        }
        Service::Bitbucket => vec![scoped(BITBUCKET_API_TOKEN, &desk.name), scoped(ATLASSIAN_EMAIL, &desk.name)],
        Service::Slack => vec![scoped(SLACK_TOKEN, &desk.name)],
        Service::Github => bail!("GitHub signs in through gh for every desk: run `gh auth logout` in a terminal to sign out"),
    };
    save()?;
    forget.iter().try_for_each(|name| secret::remove(runner, name)).context("the settings no longer use it, but the keychain still holds it")
}

/// Sets each name to its value (`None` forgets it), then runs `save`. Every old
/// value is read before anything is written, and a read that fails stops here,
/// so nothing is changed that could not be put back. If a write or `save`
/// fails, every name gets back what it held and `save`'s error is returned.
fn keep_then_save(runner: &dyn Runner, keep: &[(String, Option<String>)], save: impl FnOnce() -> Result<()>) -> Result<()> {
    let was = keep.iter().map(|(name, _)| secret::read(runner, name)).collect::<Result<Vec<_>>>()?;
    let set = |name: &str, value: &Option<String>| match value {
        Some(value) => secret::store(runner, name, value),
        None => secret::remove(runner, name),
    };
    let changed: Vec<_> = keep.iter().zip(&was).filter(|((_, value), was)| value != *was).collect();
    if let Err(err) = changed.iter().try_for_each(|((name, value), _)| set(name, value)).and_then(|()| save()) {
        for ((name, _), was) in &changed {
            set(name, was).with_context(|| format!("{err:#}, and {name} could not be put back"))?;
        }
        return Err(err);
    }
    Ok(())
}

/// Renames desks, `(old, new)` each, and takes along what Connect kept for them.
/// A new name ends up holding exactly what its old name held, so two desks can
/// swap names. The copies are made before `save` writes the settings, and the old
/// names are forgotten only after it succeeds. If `save` fails, every new name gets
/// back what it held before, and the settings and the keychain still agree.
/// A Jira token is kept under its site, so a rename leaves it alone.
pub fn rename_desks(renames: &[(&str, &str)], runner: &dyn Runner, save: impl FnOnce() -> Result<()>) -> Result<()> {
    let names = [BITBUCKET_API_TOKEN, ATLASSIAN_EMAIL, SLACK_TOKEN];
    let moves: Vec<(String, String)> = renames.iter().flat_map(|&(old, new)| names.map(|name| (scoped(name, old), scoped(name, new)))).collect();
    // Everything is read before anything is written, so a swap reads both sides as they were.
    let keep = moves.iter().map(|(from, to)| Ok((to.clone(), secret::read(runner, from)?))).collect::<Result<Vec<_>>>()?;
    keep_then_save(runner, &keep, save)?;
    for (from, _) in moves.iter().filter(|(from, _)| !moves.iter().any(|(_, to)| to == from)) {
        secret::remove(runner, from)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::testing::Fake;
    use crate::secret::testing::FakeRunner;
    use anyhow::anyhow;
    use serde_json::json;

    fn desk(name: &str, tracker: Option<Tracker>) -> Desk {
        let mut desk = Desk { name: name.into(), ..Default::default() };
        if let Some(tracker) = tracker {
            desk.upsert_tracker("jira".into(), tracker);
        }
        desk
    }

    fn form(host: &str, email: &str, token: &str) -> Typed {
        Typed { host: host.into(), email: email.into(), token: token.into(), ..Default::default() }
    }

    #[test]
    fn jira_keeps_the_token_under_its_site_once_the_site_accepts_it() {
        let http = Fake::new([json!({ "displayName": "Kim", "accountId": "1" })]);
        let keychain = Keychain::holding([]);
        let mut saved = None;
        let made = connect(Service::Jira, &desk("work", None), &form(" acme.atlassian.net/ ", "me@acme.test", " tok "), None, &http, &keychain, |made| {
            saved = made.tracker.clone();
            Ok(())
        })
        .unwrap();
        assert_eq!(made.who, "Kim");
        assert_eq!(made.tracker, Some(Tracker::Jira { host: "https://acme.atlassian.net".into(), email: "me@acme.test".into() }));
        assert_eq!(saved, made.tracker, "save gets the tracker to write");
        assert_eq!(http.calls()[0].1, "https://acme.atlassian.net/rest/api/3/myself");
        assert_eq!(keychain.held(), ["JIRA_API_TOKEN@acme.atlassian.net=tok"]);
    }

    #[test]
    fn a_linear_key_must_identify_the_workspace_before_it_is_kept() {
        let identity = |workspace: &str| json!({"data":{"viewer":{"name":"Jamie"},"organization":{"urlKey":workspace}}});
        let http = Fake::new([identity("other"), identity("acme")]);
        let keychain = Keychain::holding([]);
        let desk = desk("work", None);
        let form = Typed { workspace: "acme".into(), token: "personal-test-key".into(), ..Default::default() };
        let err = connect(Service::Linear, &desk, &form, None, &http, &keychain, |_| panic!("must not save a key for another workspace")).unwrap_err();
        assert!(format!("{err:#}").contains("belongs to workspace \"other\""));
        assert!(keychain.held().is_empty());
        let made = connect(Service::Linear, &desk, &form, None, &http, &keychain, |_| Ok(())).unwrap();
        assert_eq!(made.tracker, Some(Tracker::Linear { workspace: "acme".into() }));
        assert_eq!(keychain.held(), ["LINEAR_API_KEY@acme=personal-test-key"]);
        assert_eq!(http.header(1, "Authorization").as_deref(), Some("personal-test-key"));
    }

    #[test]
    fn a_reconnect_whose_save_fails_puts_the_old_token_back() {
        let http = Fake::new([json!({ "displayName": "Kim", "accountId": "1" })]);
        let keychain = Keychain::holding([("JIRA_API_TOKEN@acme.atlassian.net", "old")]);
        let err = connect(Service::Jira, &desk("work", None), &form("acme.atlassian.net", "me@acme.test", "new"), None, &http, &keychain, |_| {
            Err(anyhow!("the settings file changed on disk"))
        })
        .unwrap_err();
        assert_eq!(err.to_string(), "the settings file changed on disk");
        assert_eq!(keychain.held(), ["JIRA_API_TOKEN@acme.atlassian.net=old"]);
        // A first connection whose save fails leaves nothing behind.
        let http = Fake::new([json!({ "ok": true, "user": "kim", "team": "Acme" })]);
        let keychain = Keychain::holding([]);
        connect(Service::Slack, &desk("work", None), &form("", "", "xoxp-1"), None, &http, &keychain, |_| Err(anyhow!("disk full"))).unwrap_err();
        assert!(keychain.held().is_empty());
    }

    #[test]
    fn a_token_the_keychain_cannot_read_is_never_replaced() {
        let http = Fake::new([json!({ "displayName": "Kim", "accountId": "1" })]);
        let keychain = Keychain::holding([("JIRA_API_TOKEN@acme.atlassian.net", UNREADABLE)]);
        let mut saved = false;
        let err = connect(Service::Jira, &desk("work", None), &form("acme.atlassian.net", "me@acme.test", "new"), None, &http, &keychain, |_| {
            saved = true;
            Ok(())
        })
        .unwrap_err();
        assert!(err.to_string().contains("could not read JIRA_API_TOKEN@acme.atlassian.net"), "{err:#}");
        assert!(!saved);
        assert_eq!(keychain.held(), [format!("JIRA_API_TOKEN@acme.atlassian.net={UNREADABLE}")]);
    }

    #[test]
    fn a_refused_token_is_not_kept() {
        let runner = FakeRunner::default();
        let refused = Fake::of([Err(anyhow!("GET … returned 401: no"))]);
        let err =
            connect(Service::Jira, &desk("work", None), &form("acme.atlassian.net", "me@acme.test", "bad"), None, &refused, &runner, |_| Ok(())).unwrap_err();
        assert!(format!("{err:#}").starts_with("acme.atlassian.net did not accept this email and token: "), "{err:#}");
        let refused = Fake::new([json!({ "ok": false, "error": "invalid_auth" })]);
        let err = connect(Service::Slack, &desk("work", None), &form("", "", "bad"), None, &refused, &runner, |_| Ok(())).unwrap_err();
        assert_eq!(err.to_string(), "Slack refused the token: invalid_auth");
        // A form with a hole in it never reaches the network.
        let http = Fake::default();
        assert_eq!(
            connect(Service::Bitbucket, &desk("work", None), &form("", "me@acme.test", " "), None, &http, &runner, |_| Ok(())).unwrap_err().to_string(),
            "type the API token"
        );
        assert!(http.calls().is_empty() && runner.argvs().is_empty());
    }

    #[test]
    fn bitbucket_and_slack_keep_their_tokens_for_the_desk() {
        // This token may not read its own account, so a repository of the desk vouches for it.
        let http = Fake::of([Err(anyhow!("403")), Ok(json!({ "slug": "shop" }))]);
        let keychain = Keychain::holding([]);
        let repo = ForgeRef::Bitbucket { workspace: "ws".into(), slug: "shop".into() };
        let made = connect(Service::Bitbucket, &desk("my desk", None), &form("", "me@acme.test", "tok"), Some(&repo), &http, &keychain, |_| Ok(())).unwrap();
        assert_eq!(made, Connected { who: "me@acme.test on ws/shop".into(), tracker: None });
        assert_eq!(http.calls()[1].1, "https://api.bitbucket.org/2.0/repositories/ws/shop");
        assert_eq!(keychain.held(), ["ATLASSIAN_EMAIL@my desk=me@acme.test", "BITBUCKET_API_TOKEN@my desk=tok"]);

        let http = Fake::new([json!({ "ok": true, "user": "kim", "team": "Acme" })]);
        let keychain = Keychain::holding([]);
        assert_eq!(connect(Service::Slack, &desk("work", None), &form("", "", "xoxp-1"), None, &http, &keychain, |_| Ok(())).unwrap().who, "kim in Acme");
        assert_eq!(http.header(0, "authorization").as_deref(), Some("Bearer xoxp-1"));
        assert_eq!(keychain.held(), ["SLACK_TOKEN@work=xoxp-1"]);
    }

    #[test]
    fn github_goes_by_gh() {
        let gh = |answer| connect(Service::Github, &desk("work", None), &Typed::default(), None, &Fake::default(), &FakeRunner::new([answer]), |_| Ok(()));
        assert_eq!(gh((0, "kim\n")).unwrap().who, "kim");
        assert!(gh((1, "")).unwrap_err().to_string().contains("gh auth login"));
        let mut saved = false;
        let err = disconnect(Service::Github, None, &desk("work", None), &Config::default(), &FakeRunner::default(), || {
            saved = true;
            Ok(())
        })
        .unwrap_err();
        assert!(err.to_string().contains("gh auth logout") && !saved);
    }

    #[test]
    fn status_tells_a_desks_own_token_from_a_shared_one() {
        if [crate::JIRA_API_TOKEN, BITBUCKET_API_TOKEN, SLACK_TOKEN].iter().any(|name| std::env::var_os(name).is_some()) {
            return;
        }
        let jira = Tracker::jira("acme.atlassian.net", "me@acme.test");
        // Jira: the site's own token. Bitbucket: only the shared one, no email kept. gh: signed in. Slack: none.
        let runner = FakeRunner::new([(0, "t\n"), (44, ""), (0, "t\n"), (44, ""), (0, "gho_x\n"), (44, ""), (44, "")]);
        let all = status(&desk("work", Some(jira)), &runner);
        assert_eq!(all.iter().map(|c| c.state).collect::<Vec<_>>(), [State::Own, State::Shared, State::Shared, State::Off]);
        assert_eq!(all[0].account.as_deref(), Some("acme.atlassian.net as me@acme.test"));
        assert_eq!(all[1].account, None);
        assert_eq!(
            status(&desk("lab", None), &FakeRunner::default())[0],
            Connection { service: Service::Jira, tracker_id: Some("jira".into()), state: State::Off, account: None }
        );
    }

    #[test]
    fn disconnecting_keeps_a_site_token_another_desk_still_uses() {
        let jira = || Some(Tracker::jira("acme.atlassian.net", "me@acme.test"));
        let config = Config { desks: vec![desk("work", jira()), desk("lab", jira())], ..Default::default() };
        let runner = FakeRunner::default();
        disconnect(Service::Jira, Some("jira"), &config.desks[0], &config, &runner, || Ok(())).unwrap();
        assert!(runner.argvs().is_empty());
        let alone = Config { desks: vec![desk("work", jira())], ..Default::default() };
        disconnect(Service::Jira, Some("jira"), &alone.desks[0], &alone, &runner, || Ok(())).unwrap();
        disconnect(Service::Slack, None, &alone.desks[0], &alone, &runner, || Ok(())).unwrap();
        let removed: Vec<String> = runner.argvs().into_iter().map(|argv| argv[5].clone()).collect();
        assert_eq!(removed, ["JIRA_API_TOKEN@acme.atlassian.net", "SLACK_TOKEN@work"]);
    }

    #[test]
    fn a_disconnect_whose_save_fails_keeps_the_token() {
        let alone = Config { desks: vec![desk("work", Some(Tracker::jira("acme.atlassian.net", "me@acme.test")))], ..Default::default() };
        let keychain = Keychain::holding([("JIRA_API_TOKEN@acme.atlassian.net", "j"), ("SLACK_TOKEN@work", "xoxp-1")]);
        for service in [Service::Jira, Service::Slack] {
            let err = disconnect(service, service.tracker_id(), &alone.desks[0], &alone, &keychain, || Err(anyhow!("disk full"))).unwrap_err();
            assert_eq!(err.to_string(), "disk full");
        }
        assert_eq!(keychain.held(), ["JIRA_API_TOKEN@acme.atlassian.net=j", "SLACK_TOKEN@work=xoxp-1"]);
    }

    #[test]
    fn a_renamed_desk_takes_its_tokens_along() {
        let keychain = Keychain::holding([("SLACK_TOKEN@work", "xoxp-1"), ("JIRA_API_TOKEN@acme.atlassian.net", "j"), ("SLACK_TOKEN@lab", "xoxp-2")]);
        rename_desks(&[("work", "studio")], &keychain, || Ok(())).unwrap();
        assert_eq!(keychain.held(), ["JIRA_API_TOKEN@acme.atlassian.net=j", "SLACK_TOKEN@lab=xoxp-2", "SLACK_TOKEN@studio=xoxp-1"]);
    }

    #[test]
    fn a_failed_save_leaves_the_keychain_as_it_was() {
        let keychain = Keychain::holding([("SLACK_TOKEN@work", "xoxp-1"), ("SLACK_TOKEN@studio", "stale")]);
        let err = rename_desks(&[("work", "studio")], &keychain, || Err(anyhow!("disk full"))).unwrap_err();
        assert_eq!(err.to_string(), "disk full");
        assert_eq!(keychain.held(), ["SLACK_TOKEN@studio=stale", "SLACK_TOKEN@work=xoxp-1"]);
    }

    #[test]
    fn two_desks_can_swap_names() {
        let keychain = Keychain::holding([("SLACK_TOKEN@a", "xoxp-a"), ("BITBUCKET_API_TOKEN@b", "bb-b")]);
        rename_desks(&[("a", "b"), ("b", "a")], &keychain, || Ok(())).unwrap();
        assert_eq!(keychain.held(), ["BITBUCKET_API_TOKEN@a=bb-b", "SLACK_TOKEN@b=xoxp-a"]);
    }

    /// A value the keychain holds but cannot hand out, as when it is locked.
    const UNREADABLE: &str = "<unreadable>";

    /// A keychain that answers `security` the way macOS does, so a test checks what it ends up holding.
    struct Keychain(std::sync::Mutex<std::collections::BTreeMap<String, String>>);

    impl Keychain {
        fn holding<const N: usize>(items: [(&str, &str); N]) -> Self {
            Self(std::sync::Mutex::new(items.into_iter().map(|(k, v)| (k.into(), v.into())).collect()))
        }

        /// `name=value` for each item, in name order.
        fn held(&self) -> Vec<String> {
            self.0.lock().unwrap().iter().map(|(name, value)| format!("{name}={value}")).collect()
        }
    }

    impl Runner for Keychain {
        fn run(&self, cmd: &Cmd) -> Result<hj_desk_core::run::Output> {
            let mut items = self.0.lock().unwrap();
            let argv = cmd.argv();
            let answer = |code: i32, stdout: String| Ok(hj_desk_core::run::Output { code, stdout, stderr: String::new() });
            match argv.get(1).copied() {
                Some("find-generic-password") => match items.get(argv[5]) {
                    Some(value) if value == UNREADABLE => answer(51, String::new()),
                    Some(value) => answer(0, format!("{value}\n")),
                    None => answer(44, String::new()),
                },
                Some("delete-generic-password") => answer(if items.remove(argv[5]).is_some() { 0 } else { 44 }, String::new()),
                Some("-i") => {
                    // add-generic-password -U -s hj-desk -a "NAME" -w "VALUE"
                    let line = cmd.stdin.as_deref().unwrap_or_default();
                    let words: Vec<String> = line.split('"').skip(1).step_by(2).map(String::from).collect();
                    items.insert(words[0].clone(), words[1].clone());
                    answer(0, String::new())
                }
                other => panic!("unexpected security command {other:?}"),
            }
        }
    }
}
