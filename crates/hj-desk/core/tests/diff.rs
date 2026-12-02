use hj_desk_core::diff::{self, Changes, DraftStat, FileText, Note, Rev, Scope};
use hj_desk_core::git::Change;
use hj_desk_core::run::{Cmd, Output, Runner, System};
use std::fs::{self, File, FileTimes};
use std::path::Path;
use std::time::{Duration, SystemTime};
use tempfile::TempDir;

struct Repo(TempDir);

impl Repo {
    fn new() -> Self {
        let repo = Self(tempfile::tempdir().unwrap());
        repo.git(&["-c", "init.templateDir=", "init", "-q", "-b", "main"]);
        for (key, value) in [
            ("user.email", "fixture@example.test"),
            ("user.name", "Diff Fixture"),
            ("core.hooksPath", "/dev/null"),
            ("core.autocrlf", "false"),
            ("core.filemode", "true"),
            ("commit.gpgsign", "false"),
        ] {
            repo.git(&["config", key, value]);
        }
        repo
    }

    fn dir(&self) -> &Path {
        self.0.path()
    }

    fn command(&self, args: &[&str]) -> Output {
        System.run(&Cmd::new("git").cwd(self.dir()).env("GIT_CONFIG_NOSYSTEM", "1").env("GIT_CONFIG_GLOBAL", "/dev/null").args(args.iter().copied())).unwrap()
    }

    fn git(&self, args: &[&str]) -> String {
        self.command(args).ok().unwrap().trim_end().to_owned()
    }

    fn write(&self, path: &str, text: impl AsRef<[u8]>) {
        fs::write(self.dir().join(path), text).unwrap();
    }

    fn commit(&self, message: &str) -> String {
        self.git(&["add", "-A"]);
        self.git(&["commit", "-qm", message]);
        self.git(&["rev-parse", "HEAD"])
    }

    fn changes(&self, scope: &Scope) -> Changes {
        diff::changes(&System, self.dir(), scope).unwrap()
    }

    fn draft(&self) -> Changes {
        self.changes(&Scope::Draft { dir: self.dir().to_owned() })
    }

    fn stat(&self) -> DraftStat {
        diff::draft_stat(&System, self.dir()).unwrap()
    }
}

#[test]
fn draft_lists_modified_added_deleted_and_untracked_files() {
    let repo = Repo::new();
    repo.write("a modified.txt", "old\nkept\n");
    repo.write("c deleted.txt", "one\ntwo\n");
    let head = repo.commit("initial");
    repo.write("a modified.txt", "new\nkept\nextra\n");
    repo.git(&["add", "a modified.txt"]);
    repo.write("a modified.txt", "new\nkept\nextra\nunstaged\n");
    repo.write("b\tstaged.txt", "one\ntwo\n");
    repo.git(&["add", "b\tstaged.txt"]);
    fs::remove_file(repo.dir().join("c deleted.txt")).unwrap();
    repo.write("[literal].txt", "hello\nworld");
    fs::create_dir_all(repo.dir().join(".git/info")).unwrap();
    repo.write(".git/info/exclude", "ignored.txt\n");
    repo.write("ignored.txt", "not part of the Draft\n");

    let draft = repo.draft();
    assert_eq!(draft.old, Rev::Sha(head));
    assert_eq!(draft.new, Rev::Worktree(repo.dir().to_owned()));
    assert_eq!(
        draft.files.iter().map(|file| (file.path.as_str(), file.change, file.added, file.deleted)).collect::<Vec<_>>(),
        [
            ("a modified.txt", Change::Modified, 3, 1),
            ("b\tstaged.txt", Change::Added, 2, 0),
            ("c deleted.txt", Change::Deleted, 0, 2),
            ("[literal].txt", Change::Untracked, 2, 0),
        ],
    );
    let tracked = diff::patch(&System, repo.dir(), &draft, "b\tstaged.txt").unwrap();
    assert!(tracked.text.contains("+one\n+two\n"));
    let untracked = diff::patch(&System, repo.dir(), &draft, "[literal].txt").unwrap();
    assert!(untracked.text.contains("@@ -0,0 +1,2 @@\n+hello\n+world\n\\ No newline at end of file\n"));
    let full = diff::full_patch(&System, repo.dir(), &draft, 1024 * 1024).unwrap();
    assert!(full.contains("+unstaged\n"));
    assert!(full.ends_with(&untracked.text));

    use std::os::unix::fs::{PermissionsExt as _, symlink};
    repo.write("untracked script", "#!/bin/sh\nexit 0\n");
    fs::set_permissions(repo.dir().join("untracked script"), fs::Permissions::from_mode(0o755)).unwrap();
    symlink("a modified.txt", repo.dir().join("untracked link")).unwrap();
    let with_modes = repo.draft();
    for (path, mode) in [("untracked script", "100755"), ("untracked link", "120000")] {
        let patch = diff::patch(&System, repo.dir(), &with_modes, path).unwrap();
        assert!(patch.text.contains(&format!("new file mode {mode}\n")));
        assert!(diff::full_patch(&System, repo.dir(), &with_modes, 1024 * 1024).unwrap().contains(&patch.text));
    }
    let capped = diff::full_patch(&System, repo.dir(), &draft, 96).unwrap();
    assert!(capped.len() <= 96 && capped.contains("a modified.txt") && capped.ends_with("Patch too large; run the command above.\n"));

    let unborn = Repo::new();
    assert!(unborn.draft().files.is_empty());
    unborn.write("staged.txt", "first\n");
    unborn.git(&["add", "staged.txt"]);
    unborn.write("untracked.txt", "second\n");
    let draft = unborn.draft();
    assert_eq!(draft.old, Rev::EmptyTree);
    assert_eq!(draft.files.iter().map(|file| (file.change, file.added)).collect::<Vec<_>>(), [(Change::Added, 1), (Change::Untracked, 1)]);
}

#[test]
fn draft_reconciles_a_path_removed_from_the_index_but_present_on_disk() {
    use std::sync::atomic::{AtomicBool, Ordering};

    #[derive(Default)]
    struct Hookless(AtomicBool);
    impl Runner for Hookless {
        fn run(&self, cmd: &Cmd) -> anyhow::Result<Output> {
            let argv = cmd.argv();
            if argv.contains(&"update-index") {
                assert!(cmd.env.iter().any(|(key, _)| key == "GIT_INDEX_FILE"));
                assert!(argv.windows(2).any(|args| args == ["-c", "core.hooksPath=/dev/null"]));
                self.0.store(true, Ordering::Relaxed);
            }
            System.run(cmd)
        }
    }

    let runner = Hookless::default();
    let repo = Repo::new();
    repo.write("[restored]", "before\nkept\n");
    repo.write("same", "same\n");
    repo.commit("initial");
    repo.write("[restored]", "after\nkept\nextra\n");
    repo.write("staged", "staged\n");
    repo.git(&["add", "staged"]);
    repo.write("untracked", "untracked\n");
    let before_staged_deletion = repo.stat();
    repo.git(&["--literal-pathspecs", "rm", "--cached", "--", "[restored]", "same"]);
    let index = repo.dir().join(".git/index");
    let before = (fs::read(&index).unwrap(), fs::metadata(&index).unwrap().modified().unwrap());

    let draft = diff::changes(&runner, repo.dir(), &Scope::Draft { dir: repo.dir().to_owned() }).unwrap();
    assert_eq!(
        draft.files.iter().map(|file| (file.path.as_str(), file.change, file.added, file.deleted)).collect::<Vec<_>>(),
        [("[restored]", Change::Modified, 2, 1), ("staged", Change::Added, 1, 0), ("untracked", Change::Untracked, 1, 0)],
    );
    let patch = diff::patch(&runner, repo.dir(), &draft, "[restored]").unwrap();
    assert!(patch.text.contains("-before\n+after\n kept\n+extra\n"));
    assert!(!patch.text.contains("/dev/null"));
    let full = diff::full_patch(&runner, repo.dir(), &draft, 1024 * 1024).unwrap();
    assert_eq!(full.matches("diff --git a/[restored] b/[restored]\n").count(), 1);
    assert!(full.contains(&patch.text) && full.contains("+staged\n") && full.contains("+untracked\n"));
    assert!(!full.contains("a/same"));
    let stat = diff::draft_stat(&runner, repo.dir()).unwrap();
    assert!(runner.0.load(Ordering::Relaxed), "the partial-index path must be exercised");
    assert_eq!((stat.files, stat.added, stat.deleted), (3, Some(4), Some(1)));
    assert_eq!(stat, before_staged_deletion);
    assert_eq!((fs::read(&index).unwrap(), fs::metadata(&index).unwrap().modified().unwrap()), before);
}

#[test]
fn draft_gives_binary_empty_mode_only_and_unmerged_notes() {
    use std::os::unix::fs::PermissionsExt as _;

    let repo = Repo::new();
    repo.write("binary", b"\0old\n");
    repo.write("conflict", "initial\n");
    repo.write("executable", "echo hi\n");
    repo.commit("initial");
    repo.git(&["switch", "-qc", "other"]);
    repo.write("conflict", "other\n");
    repo.commit("other change");
    repo.git(&["switch", "-q", "main"]);
    repo.write("conflict", "main\n");
    repo.commit("main change");
    assert_eq!(repo.command(&["merge", "other"]).code, 1);
    repo.write("conflict", "main\n"); // same content as HEAD, still unmerged
    repo.write("binary", b"\0new\n");
    repo.write("new binary", b"\0new\n");
    repo.git(&["add", "new binary"]);
    repo.write("non-utf8", [0xe2, 0x82]);
    repo.git(&["add", "non-utf8"]);
    repo.write("untracked binary", [0xff, b'\n']);
    repo.write("empty", "");
    repo.git(&["add", "empty"]);
    repo.write("untracked empty", "");
    repo.write("oversize", vec![b'x'; 1024 * 1024 + 1]);
    fs::set_permissions(repo.dir().join("executable"), fs::Permissions::from_mode(0o755)).unwrap();
    let draft = repo.draft();
    repo.write("removed after listing", "text\n");
    let gone = repo.draft();
    fs::remove_file(repo.dir().join("removed after listing")).unwrap();
    assert_eq!(diff::patch(&System, repo.dir(), &gone, "removed after listing").unwrap().note, Some(Note::Unreadable));

    for (path, expected) in [
        ("binary", Note::Binary),
        ("new binary", Note::BinaryNew),
        ("non-utf8", Note::BinaryNew),
        ("untracked binary", Note::BinaryNew),
        ("empty", Note::Empty),
        ("untracked empty", Note::Empty),
        ("executable", Note::ModeOnly),
        ("conflict", Note::Unmerged),
        ("oversize", Note::Unreadable),
    ] {
        let patch = diff::patch(&System, repo.dir(), &draft, path).unwrap();
        assert_eq!(patch.note, Some(expected), "{path}");
        assert!(patch.text.is_empty() && !patch.cut, "{path}");
    }
    assert!(draft.files.iter().any(|file| file.path == "conflict" && file.change == Change::Conflicted));
    assert!(draft.files.iter().any(|file| file.path == "binary" && file.binary));
}

#[test]
fn commit_diffs_against_first_parent_and_root_commit_against_empty_tree() {
    let repo = Repo::new();
    repo.write("root", "first line\n");
    let root = repo.commit("root");
    let changes = repo.changes(&Scope::Commit { sha: root.clone() });
    assert_eq!(changes.old, Rev::EmptyTree);
    assert_eq!((changes.files[0].change, changes.files[0].added), (Change::Added, 1));
    assert!(diff::patch(&System, repo.dir(), &changes, "root").unwrap().text.contains("+first line\n"));

    repo.git(&["switch", "-qc", "side"]);
    repo.write("side", "side only\n");
    let side = repo.commit("on side");
    repo.git(&["switch", "-q", "main"]);
    repo.write("main", "main only\n");
    let main = repo.commit("on main");
    repo.git(&["merge", "--no-ff", "--no-edit", "side"]);
    let sha = repo.git(&["rev-parse", "HEAD"]);
    let changes = repo.changes(&Scope::Commit { sha: sha.clone() });
    assert_eq!(changes.old, Rev::Sha(main.clone()));
    assert_eq!(changes.files.iter().map(|file| file.path.as_str()).collect::<Vec<_>>(), ["side"]);
    assert!(diff::is_ancestor(&System, repo.dir(), &root, &sha).unwrap());
    assert!(diff::is_ancestor(&System, repo.dir(), &side, &sha).unwrap());
    assert!(!diff::is_ancestor(&System, repo.dir(), &side, &main).unwrap());
    assert!(diff::is_ancestor(&System, repo.dir(), "missing", &main).is_err());
}

#[test]
fn branch_and_pr_diff_from_the_merge_base() {
    let repo = Repo::new();
    repo.write("old-name", "file content\n");
    let fork = repo.commit("fork point");
    repo.git(&["switch", "-qc", "feature"]);
    repo.git(&["mv", "old-name", "new-name"]);
    let source = repo.commit("rename on the branch");
    repo.git(&["switch", "-q", "main"]);
    repo.write("unrelated", "only on the target\n");
    repo.commit("target moves on");
    let branch = repo.changes(&Scope::Branch { tip: "feature".into(), base: "main".into() });
    let pr = repo.changes(&Scope::Pr { source: "feature".into(), target: "main".into() });
    assert_eq!(branch, pr);
    assert_eq!((branch.old, branch.new), (Rev::Sha(fork), Rev::Sha(source)));
    assert_eq!(
        branch.files.iter().map(|file| (file.path.as_str(), file.change)).collect::<Vec<_>>(),
        [("new-name", Change::Added), ("old-name", Change::Deleted)]
    );
    assert!(diff::changes(&System, repo.dir(), &Scope::Pr { source: "missing".into(), target: "main".into() }).is_err());
}

#[test]
fn compare_two_shas_and_compare_with_worktree() {
    let repo = Repo::new();
    repo.write("shared", "fork\n");
    repo.commit("fork");
    repo.git(&["switch", "-qc", "feature"]);
    repo.write("shared", "feature\n");
    let feature = repo.commit("feature");
    repo.git(&["switch", "-q", "main"]);
    repo.write("shared", "main\n");
    repo.write("[literal]", "only on main\n");
    let main = repo.commit("main");
    let old = Rev::Sha(feature);
    let changes = repo.changes(&Scope::Compare { old: old.clone(), new: Rev::Sha(main) });
    assert_eq!(changes.files.iter().map(|file| file.path.as_str()).collect::<Vec<_>>(), ["[literal]", "shared"]);
    let patch = diff::patch(&System, repo.dir(), &changes, "shared").unwrap();
    assert!(patch.text.contains("-feature\n+main\n"));
    let literal = diff::patch(&System, repo.dir(), &changes, "[literal]").unwrap();
    assert!(literal.text.contains("+only on main\n"));

    let linked = tempfile::tempdir().unwrap();
    let worktree = linked.path().join("feature");
    repo.git(&["worktree", "add", "-q", worktree.to_str().unwrap(), "feature"]);
    fs::write(worktree.join("shared"), "working here\n").unwrap();
    fs::write(worktree.join("untracked"), "not tracked\n").unwrap();
    let new = Rev::Worktree(worktree.clone());
    let changes = repo.changes(&Scope::Compare { old: old.clone(), new: new.clone() });
    let patch = diff::patch(&System, repo.dir(), &changes, "shared").unwrap();
    assert!(patch.text.contains("-feature\n+working here\n"));
    assert_eq!(changes.files[1].change, Change::Untracked);
    assert!(diff::changes(&System, repo.dir(), &Scope::Compare { old: new, new: old }).is_err());
}

#[test]
fn patch_is_cut_at_5000_rows_and_says_so() {
    let repo = Repo::new();
    repo.write("long", "changed\n".repeat(350_000));
    let sha = repo.commit("large diff");
    let changes = repo.changes(&Scope::Commit { sha });
    let patch = diff::patch(&System, repo.dir(), &changes, "long").unwrap();
    assert!(patch.cut);
    assert_eq!(patch.text.lines().count(), 5000);
    assert!(patch.text.capacity() <= patch.text.len() + "+changed\n".len());
    let full = diff::full_patch(&System, repo.dir(), &changes, 4 * 1024 * 1024).unwrap();
    assert_eq!(patch.rows, full.lines().count());
    assert_eq!(full.lines().filter(|line| *line == "+changed").count(), 350_000);
    assert!(full.starts_with(&patch.text));
    let summary = diff::full_patch(&System, repo.dir(), &changes, 80).unwrap();
    assert!(summary.len() <= 80 && summary.contains("+350000\t-0\tlong\n") && summary.ends_with("Patch too large; run the command above.\n"));
}

#[test]
fn changes_stops_at_1000_files_and_counts_the_rest() {
    let repo = Repo::new();
    for n in 0..1001 {
        repo.write(&format!("file-{n:04}"), "first\n");
    }
    repo.commit("many files");
    for n in 0..1001 {
        repo.write(&format!("file-{n:04}"), "changed\n");
    }
    repo.write("untracked", "untracked\n");
    let draft = repo.draft();
    assert_eq!(draft.files.len(), 1000);
    assert_eq!(draft.more, 2);
    assert_eq!(draft.files.first().unwrap().path, "file-0000");
    assert_eq!(draft.files.last().unwrap().path, "file-0999");
    let full = diff::full_patch(&System, repo.dir(), &draft, 1024 * 1024).unwrap();
    assert!(full.contains("diff --git a/file-1000 b/file-1000\n") && full.contains("diff --git a/untracked b/untracked\n"));
}

#[test]
fn file_at_reads_a_revision_and_the_worktree_and_refuses_large_or_binary() {
    let repo = Repo::new();
    repo.write("text", "first\r\nlast \u{fffd}");
    repo.write("large", vec![b'x'; 1024 * 1024 + 1]);
    repo.write("binary", b"\0binary");
    repo.write("invalid", [0xf0, 0x90, 0x80]); // decodes lossily to three bytes too
    let old = Rev::Sha(repo.commit("initial"));
    let new = Rev::Worktree(repo.dir().to_owned());
    repo.write("text", "updated\n");
    assert_eq!(diff::file_at(&System, repo.dir(), &old, "text").unwrap(), FileText::Text("first\r\nlast \u{fffd}".into()));
    assert_eq!(diff::file_at(&System, repo.dir(), &new, "text").unwrap(), FileText::Text("updated\n".into()));
    for rev in [&old, &new] {
        assert_eq!(diff::file_at(&System, repo.dir(), rev, "large").unwrap(), FileText::TooLarge);
        assert_eq!(diff::file_at(&System, repo.dir(), rev, "binary").unwrap(), FileText::Binary);
        assert_eq!(diff::file_at(&System, repo.dir(), rev, "invalid").unwrap(), FileText::Binary);
    }
    assert!(diff::file_at(&System, repo.dir(), &new, "../outside").is_err());
    assert!(diff::file_at(&System, repo.dir(), &new, ".git/config").is_err());
}

#[test]
fn draft_stat_digest_changes_when_a_file_changes_and_not_otherwise() {
    let repo = Repo::new();
    repo.write("tracked", "first\n");
    repo.commit("initial");
    let clean = repo.stat();
    assert_eq!((clean.files, clean.added, clean.deleted), (0, Some(0), Some(0)));
    repo.write("tracked", "first\nsecond\n");
    let tracked = repo.stat();
    assert_ne!(clean.digest, tracked.digest);
    assert_eq!((tracked.files, tracked.added, tracked.deleted), (1, Some(1), Some(0)));
    assert_eq!(tracked, repo.stat());
    repo.write("draft", "new\n");
    let untracked = repo.stat();
    assert_ne!(untracked.digest, tracked.digest);
    assert_eq!((untracked.files, untracked.added, untracked.deleted), (2, Some(2), Some(0)));
    repo.write("draft", "a different size\n");
    assert_ne!(untracked.digest, repo.stat().digest);
    repo.write("large", vec![b'x'; 2 * 1024 * 1024]);
    let over_bytes = repo.stat();
    assert_eq!((over_bytes.files, over_bytes.added, over_bytes.deleted), (3, None, None));
    fs::remove_file(repo.dir().join("large")).unwrap();
    for n in 0..256 {
        repo.write(&format!("untracked-{n}"), "");
    }
    let over_files = repo.stat();
    assert_eq!((over_files.files, over_files.added, over_files.deleted), (258, None, None));
}

#[test]
fn reads_leave_the_index_untouched() {
    struct ReadOnly;
    impl Runner for ReadOnly {
        fn run(&self, cmd: &Cmd) -> anyhow::Result<Output> {
            let args = cmd.argv();
            assert_eq!(args[0], "git");
            for flag in ["--no-optional-locks", "--literal-pathspecs", "core.fsmonitor=false", "diff.autoRefreshIndex=false", "diff.suppressBlankEmpty=false"] {
                assert!(args.contains(&flag), "missing {flag}: {args:?}");
            }
            if args.contains(&"diff") {
                for flag in ["--no-ext-diff", "--no-textconv", "--no-color", "--no-renames"] {
                    assert!(args.contains(&flag), "missing {flag}: {args:?}");
                }
            }
            System.run(cmd)
        }
    }

    let repo = Repo::new();
    repo.write("tracked", "first\n");
    let sha = repo.commit("initial");
    repo.git(&["config", "diff.autoRefreshIndex", "true"]);
    repo.write("tracked", "draft line\n");
    repo.write("staged", "staged\n");
    repo.git(&["add", "staged"]);
    repo.write("untracked", "untracked\n");
    let index = repo.dir().join(".git/index");
    File::open(&index).unwrap().set_times(FileTimes::new().set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000))).unwrap();
    let snapshot = || (fs::read(&index).unwrap(), fs::metadata(&index).unwrap().modified().unwrap());
    let before = snapshot();
    let assert_untouched = || {
        assert_eq!(snapshot(), before);
        assert!(!index.with_extension("lock").exists());
    };
    let dir = repo.dir();
    let changes = diff::changes(&ReadOnly, dir, &Scope::Draft { dir: dir.to_owned() }).unwrap();
    assert_untouched();
    diff::patch(&ReadOnly, dir, &changes, "tracked").unwrap();
    assert_untouched();
    diff::full_patch(&ReadOnly, dir, &changes, 1024 * 1024).unwrap();
    assert_untouched();
    diff::file_at(&ReadOnly, dir, &changes.old, "tracked").unwrap();
    assert_untouched();
    diff::file_at(&ReadOnly, dir, &changes.new, "tracked").unwrap();
    assert_untouched();
    diff::draft_stat(&ReadOnly, dir).unwrap();
    assert_untouched();
    assert!(diff::is_ancestor(&ReadOnly, dir, &sha, &sha).unwrap());
    assert_untouched();
}
