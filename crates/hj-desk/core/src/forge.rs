//! Pull requests and the hosts that serve them. Bitbucket Cloud and GitHub are
//! the two hosts; another one is another `Forge`.

use crate::feed::PrActivity;
use anyhow::{Result, anyhow};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PrState {
    Open,
    Draft,
    Merged,
    Declined,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum BuildState {
    Running,
    Passed,
    Failed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ReviewState {
    Approved,
    ChangesRequested,
    Commented,
    Dismissed,
    Pending,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reviewer {
    pub name: String,
    /// The Forge's user identifier, distinct from the displayed name.
    #[serde(default)]
    pub account_id: Option<String>,
    pub state: Option<ReviewState>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PullRequest {
    pub id: u64,
    pub title: String,
    pub source: String,
    pub target: String,
    pub state: PrState,
    pub url: String,
    #[serde(default)]
    pub author: String,
    #[serde(default)]
    pub author_id: Option<String>,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub reviewers: Vec<Reviewer>,
    #[serde(default)]
    pub approvals: u32,
    #[serde(default)]
    pub comments: u32,
    #[serde(default)]
    pub build: Option<BuildState>,
    /// When it merged, in seconds since the epoch.
    #[serde(default)]
    pub merged_at: Option<i64>,
    /// Last activity, in seconds since the epoch.
    #[serde(default)]
    pub updated_at: Option<i64>,
}

impl PullRequest {
    /// Limit what each Snapshot publish writes; the Forge has the full text.
    pub fn description_excerpt(description: &str) -> String {
        const MAX_BYTES: usize = 4096;
        const ELLIPSIS: &str = "…";
        if description.len() <= MAX_BYTES {
            return description.to_owned();
        }
        let end = description.floor_char_boundary(MAX_BYTES - ELLIPSIS.len());
        format!("{}{ELLIPSIS}", description[..end].trim_end())
    }
}

#[cfg(test)]
#[test]
fn the_description_excerpt_caps_utf8_bytes_including_the_ellipsis() {
    let at_limit = "x".repeat(4096);
    assert_eq!(PullRequest::description_excerpt(&at_limit), at_limit);
    let description = "가".repeat(1400);
    let excerpt = PullRequest::description_excerpt(&description);
    assert!(excerpt.len() <= 4096);
    assert_eq!(excerpt, format!("{}…", "가".repeat(1364)));
}

/// A comment in a pull request's conversation or review thread.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PrComment {
    pub id: String,
    pub author: String,
    /// Creation time in the Forge's ISO 8601 format.
    pub created: String,
    pub body: String,
    pub location: Option<String>,
    pub inline: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewPullRequest {
    pub title: String,
    pub body: String,
    pub source: String,
    pub target: String,
    pub draft: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MergeStrategy {
    Merge,
    Squash,
    FastForward,
}

pub trait Forge: Send + Sync {
    /// Short id used in settings: `bitbucket` or `github`.
    fn id(&self) -> &str;
    fn is_read_only(&self) -> bool {
        false
    }
    /// The signed-in account's identifier already available without a request.
    fn cached_account_id(&self) -> Option<&str> {
        None
    }
    /// The signed-in Forge account's identifier, when the connection can read it.
    fn account_id(&self) -> Option<&str> {
        self.cached_account_id()
    }
    /// Open pull requests, plus recently merged or declined ones.
    fn pull_requests(&self) -> Result<Vec<PullRequest>>;
    /// A bounded, read-only thread in creation order. IDs match Summary comment events.
    fn pr_comments(&self, _id: u64) -> Result<Vec<PrComment>> {
        Ok(Vec::new())
    }
    /// Read a single Summary comment outside the thread window without paging.
    /// `Ok(None)` means the comment cannot be found; a failed read is `Err`.
    fn pr_comment(&self, _pr: u64, _comment: &str, _inline: bool) -> Result<Option<PrComment>> {
        Ok(None)
    }
    /// Bounded, read-only Summary activity for this Repository.
    fn recent_activity(&self, _prs: &[PullRequest], _since: i64, _limit: usize, _identity: &crate::feed::SummaryIdentityLookup) -> Result<Vec<PrActivity>> {
        Ok(Vec::new())
    }
    fn create(&self, new: &NewPullRequest) -> Result<PullRequest>;
    fn merge(&self, id: u64, strategy: MergeStrategy) -> Result<()>;
    fn approve(&self, id: u64) -> Result<()>;
    fn decline(&self, id: u64) -> Result<()>;
    fn comment(&self, id: u64, body: &str) -> Result<()>;
    /// The web page that starts a pull request by hand.
    fn compare_url(&self, source: &str, target: &str) -> String;
}

/// Enforces a Repository's read-only policy before calls reach its Forge.
pub struct ReadOnlyForge {
    inner: Box<dyn Forge>,
    target: String,
}

impl ReadOnlyForge {
    pub fn new(inner: Box<dyn Forge>, target: impl Into<String>) -> Self {
        Self { inner, target: target.into() }
    }

    fn refuse<T>(&self, operation: &str) -> Result<T> {
        Err(anyhow!("Forge for Repository {} is read-only: cannot {operation}", self.target))
    }
}

impl Forge for ReadOnlyForge {
    fn id(&self) -> &str {
        self.inner.id()
    }
    fn is_read_only(&self) -> bool {
        true
    }
    fn cached_account_id(&self) -> Option<&str> {
        self.inner.cached_account_id()
    }
    fn account_id(&self) -> Option<&str> {
        self.inner.account_id()
    }
    fn pull_requests(&self) -> Result<Vec<PullRequest>> {
        self.inner.pull_requests()
    }
    fn pr_comments(&self, id: u64) -> Result<Vec<PrComment>> {
        self.inner.pr_comments(id)
    }
    fn pr_comment(&self, pr: u64, comment: &str, inline: bool) -> Result<Option<PrComment>> {
        self.inner.pr_comment(pr, comment, inline)
    }
    fn recent_activity(&self, prs: &[PullRequest], since: i64, limit: usize, identity: &crate::feed::SummaryIdentityLookup) -> Result<Vec<PrActivity>> {
        self.inner.recent_activity(prs, since, limit, identity)
    }
    fn compare_url(&self, source: &str, target: &str) -> String {
        self.inner.compare_url(source, target)
    }
    fn create(&self, _: &NewPullRequest) -> Result<PullRequest> {
        self.refuse("open a pull request")
    }
    fn merge(&self, _: u64, _: MergeStrategy) -> Result<()> {
        self.refuse("merge a pull request")
    }
    fn approve(&self, _: u64) -> Result<()> {
        self.refuse("approve a pull request")
    }
    fn decline(&self, _: u64) -> Result<()> {
        self.refuse("decline a pull request")
    }
    fn comment(&self, _: u64, _: &str) -> Result<()> {
        self.refuse("comment on a pull request")
    }
}

/// Where a repository's pull requests live.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum ForgeRef {
    Bitbucket { workspace: String, slug: String },
    Github { owner: String, repo: String },
}

impl ForgeRef {
    /// Reads a remote URL such as `git@bitbucket.org:ws/repo.git` or
    /// `https://github.com/owner/repo`.
    pub fn from_remote_url(url: &str) -> Option<Self> {
        let rest = url.trim().trim_end_matches('/').trim_end_matches(".git");
        let (host, path) = if let Some(scp) = rest.strip_prefix("git@") {
            scp.split_once(':')?
        } else {
            let scheme = rest.split_once("://");
            if let Some((prefix, _)) = scheme {
                // A scheme starts the input and has the form ALPHA *( ALPHA / DIGIT / "+" / "-" / "." ).
                let (first, rest) = prefix.as_bytes().split_first()?;
                if !first.is_ascii_alphabetic() || !rest.iter().all(|&byte| byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'-' | b'.')) {
                    return None;
                }
            }
            let (authority, path) = scheme.map_or(rest, |(_, r)| r).split_once('/')?;
            // Only the authority can contain user info; an '@' in the path is not a host delimiter.
            let mut host = authority.rsplit_once('@').map_or(authority, |(_, host)| host);
            if scheme.is_some()
                && let Some((domain, port)) = host.split_once(':')
            {
                if !port.bytes().all(|byte| byte.is_ascii_digit()) || port.parse::<u16>().is_err() {
                    return None;
                }
                host = domain;
            }
            (host, path)
        };
        let (owner, name) = path.split_once('/')?;
        if owner.is_empty() || name.is_empty() || name.contains('/') {
            return None;
        }
        match host.to_ascii_lowercase().as_str() {
            "bitbucket.org" | "ssh.bitbucket.org" | "altssh.bitbucket.org" => Some(Self::Bitbucket { workspace: owner.to_owned(), slug: name.to_owned() }),
            "github.com" | "ssh.github.com" => Some(Self::Github { owner: owner.to_owned(), repo: name.to_owned() }),
            _ => None,
        }
    }

    pub fn compare_url(&self, source: &str, target: &str) -> String {
        match self {
            Self::Bitbucket { workspace, slug } => {
                format!("https://bitbucket.org/{workspace}/{slug}/pull-requests/new?source={}&dest={}", encode(source), encode(target))
            }
            Self::Github { owner, repo } => format!("https://github.com/{owner}/{repo}/compare/{}...{}?expand=1", encode(target), encode(source)),
        }
    }

    pub fn home_url(&self) -> String {
        match self {
            Self::Bitbucket { workspace, slug } => {
                format!("https://bitbucket.org/{workspace}/{slug}")
            }
            Self::Github { owner, repo } => format!("https://github.com/{owner}/{repo}"),
        }
    }

    pub fn branch_url(&self, branch: &str) -> String {
        match self {
            Self::Bitbucket { workspace, slug } => format!("https://bitbucket.org/{workspace}/{slug}/branch/{}", encode(branch)),
            Self::Github { owner, repo } => {
                format!("https://github.com/{owner}/{repo}/tree/{}", encode(branch))
            }
        }
    }

    pub fn commit_url(&self, sha: &str) -> String {
        match self {
            Self::Bitbucket { workspace, slug } => {
                format!("https://bitbucket.org/{workspace}/{slug}/commits/{sha}")
            }
            Self::Github { owner, repo } => {
                format!("https://github.com/{owner}/{repo}/commit/{sha}")
            }
        }
    }
}

/// Percent-encodes what a branch name may hold that a URL may not, keeping `/`.
pub fn encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~/".contains(&byte) {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn read_only_forge_forwards_reads_and_refuses_writes_without_touching_inner() {
        use std::sync::{Arc, Mutex};

        struct Probe {
            calls: Arc<Mutex<Vec<&'static str>>>,
            prs: crate::fixture::Prs,
        }
        impl Probe {
            fn called<T>(&self, method: &'static str, value: T) -> T {
                self.calls.lock().unwrap().push(method);
                value
            }
        }
        impl Forge for Probe {
            fn id(&self) -> &str {
                self.called("id", "probe")
            }
            fn account_id(&self) -> Option<&str> {
                self.called("account_id", Some("someone"))
            }
            fn pull_requests(&self) -> Result<Vec<PullRequest>> {
                self.called("pull_requests", self.prs.pull_requests())
            }
            fn pr_comments(&self, id: u64) -> Result<Vec<PrComment>> {
                assert_eq!(id, 1);
                Ok(self.called("pr_comments", vec![]))
            }
            fn pr_comment(&self, pr: u64, comment: &str, inline: bool) -> Result<Option<PrComment>> {
                assert_eq!((pr, comment, inline), (1, "42", true));
                Ok(self.called("pr_comment", None))
            }
            fn compare_url(&self, source: &str, target: &str) -> String {
                self.called("compare_url", format!("{source} -> {target}"))
            }
            fn recent_activity(
                &self,
                prs: &[PullRequest],
                since: i64,
                limit: usize,
                _identity: &crate::feed::SummaryIdentityLookup,
            ) -> Result<Vec<PrActivity>> {
                assert_eq!(prs[0].title, "A change");
                assert_eq!((since, limit), (120, 3));
                Ok(self.called("recent_activity", vec![]))
            }
            fn create(&self, new: &NewPullRequest) -> Result<PullRequest> {
                self.called("create", self.prs.create(new))
            }
            fn merge(&self, _: u64, _: MergeStrategy) -> Result<()> {
                self.called("merge", Ok(()))
            }
            fn approve(&self, _: u64) -> Result<()> {
                self.called("approve", Ok(()))
            }
            fn decline(&self, _: u64) -> Result<()> {
                self.called("decline", Ok(()))
            }
            fn comment(&self, _: u64, _: &str) -> Result<()> {
                self.called("comment", Ok(()))
            }
        }

        let pr = NewPullRequest { title: "A change".into(), body: String::new(), source: "feature".into(), target: "main".into(), draft: false };
        let calls = Arc::new(Mutex::new(Vec::new()));
        let prs = crate::fixture::Prs::default();
        let existing = prs.create(&pr).unwrap();
        let read_only = ReadOnlyForge::new(Box::new(Probe { calls: calls.clone(), prs }), "lab-repo");
        assert!(read_only.is_read_only());
        for (error, verb) in [
            (read_only.create(&pr).unwrap_err(), "open a pull request"),
            (read_only.merge(1, MergeStrategy::Merge).unwrap_err(), "merge a pull request"),
            (read_only.approve(1).unwrap_err(), "approve a pull request"),
            (read_only.decline(1).unwrap_err(), "decline a pull request"),
            (read_only.comment(1, "note").unwrap_err(), "comment on a pull request"),
        ] {
            assert_eq!(error.to_string(), format!("Forge for Repository lab-repo is read-only: cannot {verb}"));
        }
        assert!(calls.lock().unwrap().is_empty());
        assert_eq!(read_only.id(), "probe");
        assert_eq!(read_only.account_id(), Some("someone"));
        let prs = read_only.pull_requests().unwrap();
        assert_eq!(prs, [existing]);
        assert_eq!(read_only.compare_url("branch", "base"), "branch -> base");
        assert!(read_only.recent_activity(&prs, 120, 3, &crate::feed::SummaryIdentityLookup::default()).unwrap().is_empty());
        assert!(read_only.pr_comments(1).unwrap().is_empty());
        assert!(read_only.pr_comment(1, "42", true).unwrap().is_none());
        assert_eq!(*calls.lock().unwrap(), ["id", "account_id", "pull_requests", "compare_url", "recent_activity", "pr_comments", "pr_comment"]);
    }

    #[test]
    fn reads_official_ssh_hosts_with_optional_ports() {
        let bitbucket = Some(ForgeRef::Bitbucket { workspace: "ws".into(), slug: "repo".into() });
        for url in [
            "git@ssh.bitbucket.org:ws/repo.git",
            "ssh://git@ssh.bitbucket.org/ws/repo.git",
            "ssh://git@altssh.bitbucket.org:443/ws/repo.git",
            "git@SSH.BITBUCKET.ORG:ws/repo.git",
            "https://BITBUCKET.ORG:443/ws/repo.git",
        ] {
            assert_eq!(ForgeRef::from_remote_url(url), bitbucket, "{url}");
        }

        let github = Some(ForgeRef::Github { owner: "o".into(), repo: "r".into() });
        for url in ["git@ssh.github.com:o/r.git", "ssh://git@ssh.github.com:443/o/r.git", "ssh://git@ssh.github.com:443/o/r.git/"] {
            assert_eq!(ForgeRef::from_remote_url(url), github, "{url}");
        }
        assert_eq!(ForgeRef::from_remote_url("ssh://git@SSH.GITHUB.COM:443/O/R.git"), Some(ForgeRef::Github { owner: "O".into(), repo: "R".into() }));
    }

    #[test]
    fn rejects_unofficial_hosts_invalid_ports_and_incomplete_paths() {
        for url in [
            "git@evil-bitbucket.org:ws/repo.git",
            "ssh://git@bitbucket.org.evil.com:443/ws/repo.git",
            "ssh://git@foo.bitbucket.org:443/ws/repo.git",
            "ssh://git@ssh.github.com.evil.com:443/o/r.git",
            "https://unknown.invalid/path@bitbucket.org/ws/repo.git",
            "ssh://git@altssh.bitbucket.org:notaport/ws/repo.git",
            "ssh://git@altssh.bitbucket.org:/ws/repo.git",
            "ssh://git@altssh.bitbucket.org:+443/ws/repo.git",
            "ssh://git@altssh.bitbucket.org:65536/ws/repo.git",
            "git@ssh.bitbucket.org:/repo.git",
            "ssh://git@ssh.github.com:443/o/.git",
            "/local/path",
        ] {
            assert_eq!(ForgeRef::from_remote_url(url), None, "{url}");
        }
    }

    #[test]
    fn rejects_paths_other_than_one_owner_and_one_repository() {
        for url in [
            "ssh://git@ssh.github.com:443/team/sub/repo.git",
            "ssh://git@ssh.github.com:443//o/r.git",
            "git@ssh.bitbucket.org:/ws/repo.git",
            "git@ssh.bitbucket.org:ws//repo.git",
        ] {
            assert_eq!(ForgeRef::from_remote_url(url), None, "{url}");
        }
    }

    #[test]
    fn rejects_scheme_delimiters_outside_a_valid_scheme_prefix() {
        for url in ["/local/clones/ssh://git@ssh.github.com:443/o/r.git", "1ssh://git@ssh.github.com:443/o/r.git", "://bitbucket.org/ws/repo.git"] {
            assert_eq!(ForgeRef::from_remote_url(url), None, "{url}");
        }
    }

    #[test]
    fn reads_remote_urls() {
        assert_eq!(ForgeRef::from_remote_url("git@bitbucket.org:ws/repo.git"), Some(ForgeRef::Bitbucket { workspace: "ws".into(), slug: "repo".into() }));
        assert_eq!(
            ForgeRef::from_remote_url("https://me@bitbucket.org/ws/repo.git"),
            Some(ForgeRef::Bitbucket { workspace: "ws".into(), slug: "repo".into() })
        );
        assert_eq!(ForgeRef::from_remote_url("https://github.com/o/r/"), Some(ForgeRef::Github { owner: "o".into(), repo: "r".into() }));
        assert_eq!(ForgeRef::from_remote_url("ssh://git@github.com/o/r.git"), Some(ForgeRef::Github { owner: "o".into(), repo: "r".into() }));
        assert_eq!(ForgeRef::from_remote_url("/local/path"), None);
    }

    #[test]
    fn compare_url_encodes_commas() {
        let forge = ForgeRef::Bitbucket { workspace: "ws".into(), slug: "r".into() };
        assert_eq!(forge.compare_url("feature/A-1,A-2-x", "dev"), "https://bitbucket.org/ws/r/pull-requests/new?source=feature/A-1%2CA-2-x&dest=dev");
    }
}
