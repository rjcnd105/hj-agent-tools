//! Secrets come from the environment first, then the macOS keychain under the
//! service `hj-desk`. Nothing here prints or returns a secret inside an error.

use anyhow::{Result, bail};
use hj_desk_core::run::{Cmd, Runner};

/// The keychain service every hj-desk secret is stored under.
pub const SERVICE: &str = "hj-desk";

pub fn secret(runner: &dyn Runner, name: &str) -> Option<String> {
    secret_from(std::env::var(name).ok(), runner, name)
}

fn secret_from(env: Option<String>, runner: &dyn Runner, name: &str) -> Option<String> {
    if let Some(value) = env.map(|v| v.trim().to_owned()).filter(|v| !v.is_empty()) {
        return Some(value);
    }
    let out = runner.run(&lookup(name)).ok()?;
    let value = out.stdout.trim();
    (out.code == 0 && !value.is_empty()).then(|| value.to_owned())
}

fn lookup(name: &str) -> Cmd {
    Cmd::new("security").args(["find-generic-password", "-s", SERVICE, "-a", name, "-w"])
}

/// One word of a `security -i` command line: quoted, with the two characters it reads specially escaped.
fn quoted(text: &str) -> String {
    format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\""))
}

/// Keeps a secret in the keychain, replacing the one already there. The value
/// travels on standard input, so it never shows in a process list.
pub fn store(runner: &dyn Runner, name: &str, value: &str) -> Result<()> {
    let value = value.trim();
    if value.is_empty() {
        bail!("{name} is empty");
    }
    if name.chars().chain(value.chars()).any(char::is_control) {
        bail!("{name} has a line break or a control character in it");
    }
    let line = format!("add-generic-password -U -s {SERVICE} -a {} -w {}\n", quoted(name), quoted(value));
    runner.run(&Cmd::new("security").arg("-i").stdin(line))?;
    // `security -i` exits 0 whatever its command did, so the keychain is asked what it kept.
    let kept = runner.run(&lookup(name))?;
    if kept.code == 0 && kept.stdout.trim() == value { Ok(()) } else { bail!("the keychain did not keep {name}") }
}

/// Forgets a secret. One that was never there is already forgotten.
pub fn remove(runner: &dyn Runner, name: &str) -> Result<()> {
    let out = runner.run(&Cmd::new("security").args(["delete-generic-password", "-s", SERVICE, "-a", name]))?;
    // 44 is the keychain's "no such item".
    if out.code == 0 || out.code == 44 { Ok(()) } else { bail!("the keychain did not remove {name} (exit {})", out.code) }
}

/// The keychain's own copy, whatever the environment says.
pub fn kept(runner: &dyn Runner, name: &str) -> Option<String> {
    secret_from(None, runner, name)
}

/// The keychain's own copy, or `None` when it keeps nothing under the name.
/// Unlike [`kept`], a read that fails is an error, so a caller about to replace
/// a secret never mistakes one it could not read for one that is not there.
pub fn read(runner: &dyn Runner, name: &str) -> Result<Option<String>> {
    let out = runner.run(&lookup(name))?;
    match out.code {
        0 => Ok(Some(out.stdout.trim().to_owned()).filter(|value| !value.is_empty())),
        // 44 is the keychain's "no such item".
        44 => Ok(None),
        code => bail!("the keychain could not read {name} (exit {code})"),
    }
}

/// What to tell a person whose secret is missing.
pub fn missing(name: &str) -> anyhow::Error {
    missing_as(name, name)
}

/// The same for a secret kept under a keychain account that is no variable name, such as a site's own token.
pub fn missing_as(account: &str, variable: &str) -> anyhow::Error {
    anyhow::anyhow!("{account} is not set: run `security add-generic-password -s {SERVICE} -a {account} -w` (it asks for the value) or export {variable}")
}

#[cfg(test)]
pub mod testing {
    use anyhow::Result;
    use hj_desk_core::run::{Cmd, Output, Runner};
    use std::collections::VecDeque;
    use std::sync::Mutex;

    /// Answers commands with canned outputs in order and keeps what was run.
    #[derive(Default)]
    pub struct FakeRunner {
        outputs: Mutex<VecDeque<Output>>,
        pub ran: Mutex<Vec<Cmd>>,
    }

    impl FakeRunner {
        pub fn new(outputs: impl IntoIterator<Item = (i32, impl Into<String>)>) -> Self {
            let outputs = outputs.into_iter().map(|(code, stdout)| Output { code, stdout: stdout.into(), stderr: String::new() }).collect();
            Self { outputs: Mutex::new(outputs), ran: Mutex::default() }
        }

        pub fn argvs(&self) -> Vec<Vec<String>> {
            self.ran.lock().unwrap().iter().map(|c| c.argv().into_iter().map(String::from).collect()).collect()
        }
    }

    impl Runner for FakeRunner {
        fn run(&self, cmd: &Cmd) -> Result<Output> {
            self.ran.lock().unwrap().push(cmd.clone());
            Ok(self.outputs.lock().unwrap().pop_front().unwrap_or(Output { code: 0, stdout: String::new(), stderr: String::new() }))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::testing::FakeRunner;
    use super::*;

    #[test]
    fn environment_wins_over_keychain() {
        let runner = FakeRunner::new([(0, "from-keychain\n")]);
        assert_eq!(secret_from(Some("from-env".into()), &runner, "JIRA_API_TOKEN").as_deref(), Some("from-env"));
        assert!(runner.argvs().is_empty());
    }

    #[test]
    fn falls_back_to_the_keychain() {
        let runner = FakeRunner::new([(0, "from-keychain\n")]);
        assert_eq!(secret_from(Some("  ".into()), &runner, "SLACK_TOKEN").as_deref(), Some("from-keychain"));
        assert_eq!(runner.argvs(), [["security", "find-generic-password", "-s", "hj-desk", "-a", "SLACK_TOKEN", "-w"]]);
        let absent = FakeRunner::new([(44, "")]);
        assert_eq!(secret_from(None, &absent, "SLACK_TOKEN"), None);
    }

    #[test]
    fn a_stored_secret_goes_in_on_standard_input_and_is_read_back() {
        let runner = FakeRunner::new([(0, ""), (0, "to\"k\\en\n")]);
        store(&runner, "SLACK_TOKEN@my desk", " to\"k\\en ").unwrap();
        let ran = runner.ran.lock().unwrap();
        assert_eq!(ran[0].argv(), ["security", "-i"]);
        assert_eq!(ran[0].stdin.as_deref(), Some("add-generic-password -U -s hj-desk -a \"SLACK_TOKEN@my desk\" -w \"to\\\"k\\\\en\"\n"));
        assert_eq!(ran[1].argv(), ["security", "find-generic-password", "-s", "hj-desk", "-a", "SLACK_TOKEN@my desk", "-w"]);
        drop(ran);
        // A keychain that kept something else, an empty value and a line break are all refused.
        assert!(store(&FakeRunner::new([(0, ""), (0, "other\n")]), "T", "tok").unwrap_err().to_string().contains("did not keep T"));
        assert!(store(&FakeRunner::default(), "T", "  ").unwrap_err().to_string().contains("T is empty"));
        let broken = FakeRunner::default();
        assert!(store(&broken, "T", "a\nb").is_err());
        assert!(broken.argvs().is_empty());
    }

    #[test]
    fn removing_a_secret_that_is_not_there_is_fine() {
        let runner = FakeRunner::new([(44, ""), (0, ""), (51, "")]);
        remove(&runner, "T").unwrap();
        remove(&runner, "T").unwrap();
        assert!(remove(&runner, "T").unwrap_err().to_string().contains("exit 51"));
        assert_eq!(runner.argvs()[0], ["security", "delete-generic-password", "-s", "hj-desk", "-a", "T"]);
    }

    #[test]
    fn read_tells_a_missing_secret_from_a_failed_read() {
        let runner = FakeRunner::new([(0, "tok\n"), (44, ""), (51, "")]);
        assert_eq!(read(&runner, "T").unwrap().as_deref(), Some("tok"));
        assert_eq!(read(&runner, "T").unwrap(), None);
        assert!(read(&runner, "T").unwrap_err().to_string().contains("exit 51"));
    }

    #[test]
    fn missing_names_the_secret_and_the_fix() {
        let text = missing("JIRA_API_TOKEN").to_string();
        assert!(text.contains("security add-generic-password -s hj-desk -a JIRA_API_TOKEN -w"));
    }
}
