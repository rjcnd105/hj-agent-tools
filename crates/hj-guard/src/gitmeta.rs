use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const GIT_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum GmStatus {
    InGm,
    NotGm,
    Unknown,
}

pub(crate) fn is_protected_ref(raw: &str) -> bool {
    let s = raw.strip_prefix('+').unwrap_or(raw);
    let s = s.strip_prefix("refs/heads/").unwrap_or(s);
    matches!(s, "main" | "dev" | "master" | "stg-frontend")
}

pub(crate) fn expand_dir(raw: &str, base_cwd: &Path) -> PathBuf {
    let home = env::var("HOME").unwrap_or_default();
    if raw.is_empty() {
        return base_cwd.to_path_buf();
    }
    if raw == "~" {
        return PathBuf::from(&home);
    }
    if let Some(rest) = raw.strip_prefix("~/") {
        return PathBuf::from(&home).join(rest);
    }
    if raw == "$HOME" {
        return PathBuf::from(&home);
    }
    if let Some(rest) = raw.strip_prefix("$HOME/") {
        return PathBuf::from(&home).join(rest);
    }
    let p = Path::new(raw);
    if p.is_absolute() {
        p.to_path_buf()
    } else {
        base_cwd.join(p)
    }
}

fn contains_gm_segment(p: &str) -> bool {
    let mut s = String::with_capacity(p.len() + 2);
    s.push_str(p);
    if !s.ends_with('/') {
        s.push('/');
    }
    s.contains("/work/gm/")
}

/// Resolve (git_dir, common_dir) purely via filesystem without spawning `git`.
/// Returns None if ambiguous (e.g. missing .git, unreadable gitdir file).
fn resolve_git_dirs_fast(target_dir: &Path, git_dir_override: Option<&Path>) -> Option<(PathBuf, PathBuf)> {
    let git_dir = if let Some(gd) = git_dir_override {
        if !gd.is_dir() || !gd.join("HEAD").is_file() {
            return None;
        }
        fs::canonicalize(gd).unwrap_or_else(|_| gd.to_path_buf())
    } else {
        let mut cur = fs::canonicalize(target_dir).unwrap_or_else(|_| target_dir.to_path_buf());
        let mut found = None;
        for _ in 0..32 {
            let dot_git = cur.join(".git");
            if dot_git.is_dir() && dot_git.join("HEAD").is_file() {
                found = Some(dot_git);
                break;
            }
            if dot_git.is_file() {
                let raw = fs::read_to_string(&dot_git).ok()?;
                let first = raw.lines().next()?.trim();
                let target = first.strip_prefix("gitdir:")?.trim();
                let resolved = if Path::new(target).is_absolute() {
                    PathBuf::from(target)
                } else {
                    cur.join(target)
                };
                if resolved.is_dir() && resolved.join("HEAD").is_file() {
                    found = Some(fs::canonicalize(&resolved).unwrap_or(resolved));
                    break;
                }
                return None;
            }
            // Bare repo directly at target_dir?
            if cur == target_dir && cur.join("HEAD").is_file() && cur.join("config").is_file() && cur.join("objects").is_dir() {
                found = Some(cur);
                break;
            }
            let Some(parent) = cur.parent() else {
                break;
            };
            if parent == cur {
                break;
            }
            cur = parent.to_path_buf();
        }
        found?
    };

    let commondir_file = git_dir.join("commondir");
    let common_dir = if commondir_file.is_file() {
        let rel = fs::read_to_string(&commondir_file).ok()?;
        let rel = rel.lines().next()?.trim();
        let joined = if Path::new(rel).is_absolute() {
            PathBuf::from(rel)
        } else {
            git_dir.join(rel)
        };
        fs::canonicalize(&joined).unwrap_or(joined)
    } else {
        git_dir.clone()
    };

    Some((git_dir, common_dir))
}

fn run_git_timeout(args: &[&str]) -> Option<String> {
    let mut child = Command::new("git")
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let deadline = Instant::now() + GIT_TIMEOUT;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                if !status.success() {
                    return None;
                }
                let out = child.wait_with_output().ok()?;
                return String::from_utf8(out.stdout)
                    .ok()
                    .map(|s| s.trim().to_string());
            }
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return None;
                }
                std::thread::sleep(Duration::from_millis(2));
            }
            Err(_) => return None,
        }
    }
}

pub(crate) fn path_is_gm(path: &Path) -> GmStatus {
    let s = path.to_string_lossy();
    if s.is_empty() {
        return GmStatus::NotGm;
    }
    if contains_gm_segment(&s) {
        return GmStatus::InGm;
    }
    if !path.is_dir() {
        return GmStatus::Unknown;
    }
    // Zero-exec fast path: resolve .git / worktree commondir directly.
    if let Some((_, common_dir)) = resolve_git_dirs_fast(path, None) {
        return if contains_gm_segment(&common_dir.to_string_lossy()) {
            GmStatus::InGm
        } else {
            GmStatus::NotGm
        };
    }
    if let Some((_, common_dir)) = resolve_git_dirs_fast(path, Some(path)) {
        return if contains_gm_segment(&common_dir.to_string_lossy()) {
            GmStatus::InGm
        } else {
            GmStatus::NotGm
        };
    }
    GmStatus::NotGm
}

fn unescape_git_subsection(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            if let Some(n) = chars.next() {
                out.push(n);
            }
        } else {
            out.push(ch);
        }
    }
    out
}

/// Fast zero-exec check of HEAD + local config when safe (refStorage=files, no include/includeIf/worktreeConfig).
/// Returns None if fallback to `git` CLI is required.
fn check_branch_direct_fast(
    target_dir: &Path,
    git_dir_override: Option<&Path>,
) -> Option<Result<(), String>> {
    let (git_dir, common_dir) = resolve_git_dirs_fast(target_dir, git_dir_override)?;
    let cfg_text = fs::read_to_string(common_dir.join("config")).ok()?;

    // Bail out to `git` CLI whenever repo config uses reftable, includes, worktreeConfig,
    // or non-trivial push.default / remote.*.push rules.
    let cfg_lower = cfg_text.to_ascii_lowercase();
    if cfg_lower.contains("[include")
        || cfg_lower.contains("refstorage")
        || cfg_lower.contains("worktreeconfig")
    {
        return None;
    }

    let head_raw = fs::read_to_string(git_dir.join("HEAD")).ok()?;
    let head_line = head_raw.lines().next()?.trim();
    let branch = head_line.strip_prefix("ref: refs/heads/")?;
    if branch.is_empty() || branch == ".invalid" {
        return None;
    }
    if is_protected_ref(branch) {
        return Some(Err(format!(
            "현재 브랜치({branch})가 보호 브랜치(main|dev|master|stg-frontend)입니다."
        )));
    }

    // Parse local config for `[branch "<branch>"]` merge ref & any dangerous `[push]`/`[remote]` settings.
    let mut in_matching_branch = false;
    let mut in_push = false;
    let mut in_remote = false;
    let mut merge_ref: Option<String> = None;

    for raw_line in cfg_text.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            let inner = &line[1..line.len() - 1].trim();
            in_matching_branch = false;
            in_push = false;
            in_remote = false;
            if let Some((sec, rest)) = inner.split_once(char::is_whitespace) {
                let sec_l = sec.to_ascii_lowercase();
                let sub = rest.trim();
                let sub_unq = if sub.starts_with('"') && sub.ends_with('"') && sub.len() >= 2 {
                    unescape_git_subsection(&sub[1..sub.len() - 1])
                } else {
                    sub.to_string()
                };
                if sec_l == "branch" && sub_unq == branch {
                    in_matching_branch = true;
                } else if sec_l == "remote" {
                    in_remote = true;
                }
            } else if inner.eq_ignore_ascii_case("push") {
                in_push = true;
            }
            continue;
        }
        if let Some((k, v)) = line.split_once('=') {
            let key = k.trim().to_ascii_lowercase();
            let val = v.split('#').next().unwrap_or(v).split(';').next().unwrap_or(v).trim();
            let val = val.trim_matches('"');
            if in_matching_branch && key == "merge" {
                merge_ref = Some(val.to_string());
            } else if in_push && key == "default" && val.eq_ignore_ascii_case("matching") {
                return Some(Err(
                    "push.default=matching 설정은 보호 브랜치를 함께 push할 수 있어 확인이 필요합니다."
                        .into(),
                ));
            } else if in_remote && key == "push" {
                return None; // custom remote.*.push refspec -> let git/ASK handle carefully
            }
        }
    }

    if let Some(mref) = merge_ref {
        if is_protected_ref(&mref) {
            return Some(Err(format!(
                "현재 upstream({mref})이 보호 브랜치(main|dev|master|stg-frontend)입니다."
            )));
        }
    }
    Some(Ok(()))
}

pub(crate) fn check_current_branch_safe(
    target_dir: &Path,
    git_dir_override: Option<&Path>,
) -> Result<(), String> {
    if let Some(fast_res) = check_branch_direct_fast(target_dir, git_dir_override) {
        return fast_res;
    }

    let (branch, upstream) = if let Some(gd) = git_dir_override {
        let gd_arg = format!("--git-dir={}", gd.to_string_lossy());
        let b = run_git_timeout(&[&gd_arg, "branch", "--show-current"]);
        let u = run_git_timeout(&[&gd_arg, "rev-parse", "--abbrev-ref", "@{u}"]);
        (b, u)
    } else {
        let dir_s = target_dir.to_string_lossy();
        let b = run_git_timeout(&["-C", &dir_s, "branch", "--show-current"]);
        let u = run_git_timeout(&["-C", &dir_s, "rev-parse", "--abbrev-ref", "@{u}"]);
        (b, u)
    };

    let Some(br) = branch.filter(|b| !b.is_empty()) else {
        return Err(
            "현재 브랜치를 확인할 수 없어 보호 브랜치(main|dev|master|stg-frontend) 여부를 보장할 수 없습니다."
                .into(),
        );
    };
    if is_protected_ref(&br) {
        return Err(format!(
            "현재 브랜치({br})가 보호 브랜치(main|dev|master|stg-frontend)입니다."
        ));
    }
    if let Some(up) = upstream.filter(|u| !u.is_empty()) {
        let up_branch = up.split_once('/').map(|(_, b)| b).unwrap_or(&up);
        if is_protected_ref(up_branch) {
            return Err(format!(
                "현재 upstream({up})이 보호 브랜치(main|dev|master|stg-frontend)입니다."
            ));
        }
    }
    Ok(())
}

pub(crate) fn resolve_git_alias(
    subcmd: &str,
    target_dir: &Path,
    git_dir_override: Option<&Path>,
) -> Option<String> {
    let key = format!("alias.{subcmd}");
    if let Some(gd) = git_dir_override {
        let gd_arg = format!("--git-dir={}", gd.to_string_lossy());
        run_git_timeout(&[&gd_arg, "config", "--get", &key])
    } else {
        let dir_s = target_dir.to_string_lossy();
        run_git_timeout(&["-C", &dir_s, "config", "--get", &key])
    }
}
