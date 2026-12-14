//! Undo and redo against throwaway git repositories, pressed the way the
//! toolbar presses them: read the offers, run the command, read again.

use hj_desk_core::run::{Cmd, Runner, System};
use hj_desk_core::undo::{Offer, offers};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

static NEXT: AtomicU32 = AtomicU32::new(0);

struct Repo(PathBuf);

impl Repo {
    fn new() -> Self {
        let dir = std::env::temp_dir().join(format!("hj-desk-undo-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let repo = Self(dir);
        repo.sh("git init -q -b main && git config user.name t && git config user.email t@t && git commit -q --allow-empty -m one");
        repo
    }

    fn sh(&self, script: &str) -> String {
        let out = System.run(&Cmd::new("sh").args(["-ec", script]).cwd(&self.0)).unwrap();
        assert_eq!(out.code, 0, "{script}\n{}", out.stderr);
        out.stdout.trim().to_owned()
    }

    fn path(&self) -> &Path {
        &self.0
    }

    /// Presses a button: the tooltip it showed, after running its command.
    fn press(&self, which: fn(&hj_desk_core::undo::Offers) -> &Offer) -> String {
        let offers = offers(&System, self.path()).unwrap();
        let Offer::Ready { label, plan } = which(&offers) else { panic!("the button is off: {:?}", which(&offers)) };
        plan.apply(&System).unwrap();
        label.clone()
    }

    fn off(&self, which: fn(&hj_desk_core::undo::Offers) -> &Offer) -> String {
        match which(&offers(&System, self.path()).unwrap()) {
            Offer::Not(why) => why.clone(),
            Offer::Ready { label, .. } => panic!("the button is on: {label}"),
        }
    }
}

impl Drop for Repo {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn undo(offers: &hj_desk_core::undo::Offers) -> &Offer {
    &offers.undo
}

fn redo(offers: &hj_desk_core::undo::Offers) -> &Offer {
    &offers.redo
}

#[test]
fn a_commit_is_undone_into_staged_changes_and_redone() {
    let repo = Repo::new();
    repo.sh("echo hi > a.txt && git add a.txt && git commit -q -m 'Fix login'");
    let committed = repo.sh("git rev-parse HEAD");
    assert_eq!(repo.off(redo), "No recent undo to redo");

    assert_eq!(repo.press(undo), "Undo commit \"Fix login\"");
    assert_eq!(repo.sh("git log --format=%s"), "one");
    assert_eq!(repo.sh("git status --porcelain"), "A  a.txt", "the commit's change stays staged");
    assert!(repo.off(undo).contains("Redo puts it back"));

    assert_eq!(repo.press(redo), "Redo commit \"Fix login\"");
    assert_eq!(repo.sh("git rev-parse HEAD"), committed);
    assert_eq!(repo.sh("git status --porcelain"), "");
    assert_eq!(repo.off(redo), "No recent undo to redo");
    // A redone commit can be undone again.
    assert_eq!(repo.press(undo), "Undo commit \"Fix login\"");
    assert_eq!(repo.sh("git log --format=%s"), "one");
}

#[test]
fn a_checkout_goes_back_to_the_branch_it_left() {
    let repo = Repo::new();
    repo.sh("git checkout -q -b feature/ABC-1");
    assert_eq!(repo.press(undo), "Undo checkout feature/ABC-1");
    assert_eq!(repo.sh("git symbolic-ref --short HEAD"), "main");
    assert_eq!(repo.press(redo), "Redo checkout feature/ABC-1");
    assert_eq!(repo.sh("git symbolic-ref --short HEAD"), "feature/ABC-1");
}

#[test]
fn moving_the_destination_branch_invalidates_checkout_undo() {
    let repo = Repo::new();
    repo.sh("git checkout -qb original && git commit -q --allow-empty -m two && git checkout -qb feature");
    let Offer::Ready { plan, .. } = offers(&System, repo.path()).unwrap().undo else { panic!() };
    repo.sh("git branch -f original main");
    assert!(plan.apply(&System).is_err());
    assert_eq!(repo.sh("git branch --show-current"), "feature");
}

#[test]
fn a_reset_and_an_amend_can_be_undone() {
    let repo = Repo::new();
    repo.sh("git commit -q --allow-empty -m two && git reset -q --soft HEAD~1");
    assert_eq!(repo.press(undo), "Undo reset");
    assert_eq!(repo.sh("git log -1 --format=%s"), "two");
    repo.sh("git commit -q --allow-empty --amend -m 'two, better'");
    assert_eq!(repo.press(undo), "Undo commit (amend) \"two, better\"");
    assert_eq!(repo.sh("git log -1 --format=%s"), "two");
}

#[test]
fn what_git_cannot_reverse_safely_is_not_offered() {
    let repo = Repo::new();
    assert_eq!(repo.off(undo), "Cannot undo commit (initial) \"one\"");
    repo.sh("git checkout -q -b side && git commit -q --allow-empty -m side && git checkout -q main && git merge -q --ff-only side");
    assert!(repo.off(undo).starts_with("Cannot undo merge side"), "{}", repo.off(undo));
}

#[test]
fn undo_checkout_cannot_restore_a_file_named_like_a_deleted_branch() {
    let repo = Repo::new();
    repo.sh("echo original >main && git add main && git commit -qm tracked && git checkout -qb topic");
    let offered = offers(&System, repo.path()).unwrap();
    repo.sh("git branch -D main && echo manual >main");
    let Offer::Ready { plan, .. } = offered.undo else { panic!() };
    let result = plan.apply(&System);
    assert_eq!(std::fs::read_to_string(repo.path().join("main")).unwrap(), "manual\n");
    assert!(result.is_err());
    assert_eq!(repo.sh("git branch --show-current"), "topic");
}

#[test]
fn undo_checkout_rejects_a_new_reflog_even_if_the_commit_matches() {
    let repo = Repo::new();
    repo.sh("git checkout -qb topic");
    let offered = offers(&System, repo.path()).unwrap();
    repo.sh("git checkout -qb other");
    let Offer::Ready { plan, .. } = offered.undo else { panic!() };
    assert!(plan.apply(&System).is_err());
    assert_eq!(repo.sh("git branch --show-current"), "other");
}

#[test]
fn undo_is_unavailable_even_for_a_clean_paused_merge() {
    let repo = Repo::new();
    repo.sh("git checkout -qb side && git commit -q --allow-empty -m side && git checkout -q main && git merge --no-ff --no-commit side");
    for action in [undo, redo] {
        assert!(repo.off(action).contains("merge"));
    }
}

#[test]
fn a_stale_undo_fails_instead_of_dropping_a_newer_commit() {
    let repo = Repo::new();
    repo.sh("git commit -q --allow-empty -m two");
    let offers = offers(&System, repo.path()).unwrap();
    // An agent commits after the toolbar read its offer.
    repo.sh("git commit -q --allow-empty -m three");
    let Offer::Ready { plan, .. } = offers.undo else { panic!() };
    assert!(plan.apply(&System).is_err());
    assert_eq!(repo.sh("git log -1 --format=%s"), "three");
}
