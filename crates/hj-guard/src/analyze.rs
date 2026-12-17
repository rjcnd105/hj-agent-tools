use std::collections::HashMap;
use std::env;
use std::path::{Path, PathBuf};

use crate::event::HookEvent;
use crate::gitmeta::{check_current_branch_safe, expand_dir, is_protected_ref, path_is_gm, resolve_git_alias, GmStatus};
use crate::lex::{is_env_assignment, is_shell_name, lex_script, SepKind, SimpleCmd, Word};
use crate::Verdict;

const PROTECTED_NAMES: [&str; 4] = ["main", "dev", "master", "stg-frontend"];
const CD_DENY_REASON: &str = "cd로 시작하는 복합 명령은 자동 승인 판정에서 막히기 쉽습니다. cd 없이 절대 경로나 git -C, npm --prefix 같은 옵션으로 고쳐 다시 실행하세요. 폴더 이동이 꼭 필요하면 cd만 먼저 따로 실행하세요.";
const MAX_SCRIPT_RECURSION: usize = 4;

struct EvalCtx {
    base_cwd: PathBuf,
    has_explicit_cwd: bool,
    any_gm: bool,
    gm_cache: HashMap<PathBuf, GmStatus>,
}

impl EvalCtx {
    fn new(ev: &HookEvent) -> Self {
        let pwd = env::current_dir().unwrap_or_else(|_| PathBuf::from("/"));
        let mut base_cwd = pwd.clone();
        for cand in [
            ev.arg_cwd.as_deref(),
            ev.top_cwd.as_deref(),
            ev.workspace_paths.first().map(String::as_str),
        ] {
            if let Some(c) = cand {
                let p = PathBuf::from(c);
                if p.is_dir() {
                    base_cwd = p;
                    break;
                }
            }
        }
        let has_explicit_cwd = ev.arg_cwd.is_some() || ev.top_cwd.is_some();
        let mut ctx = Self {
            base_cwd,
            has_explicit_cwd,
            any_gm: false,
            gm_cache: HashMap::new(),
        };
        if let Some(d) = ev.arg_cwd.as_deref() {
            ctx.mark_candidate_dir(d, false);
        }
        if let Some(d) = ev.top_cwd.as_deref() {
            ctx.mark_candidate_dir(d, false);
        }
        for ws in &ev.workspace_paths {
            ctx.mark_candidate_dir(ws, false);
        }
        if !ctx.has_explicit_cwd && ev.workspace_paths.is_empty() {
            let p = ctx.base_cwd.clone();
            if ctx.cached_gm(&p) != GmStatus::NotGm {
                ctx.any_gm = true;
            }
        }
        ctx
    }

    fn cached_gm(&mut self, p: &Path) -> GmStatus {
        if let Some(&st) = self.gm_cache.get(p) {
            return st;
        }
        let st = path_is_gm(p);
        self.gm_cache.insert(p.to_path_buf(), st);
        st
    }

    fn mark_candidate_dir(&mut self, raw: &str, is_dynamic: bool) -> GmStatus {
        if raw.is_empty() {
            return GmStatus::NotGm;
        }
        if is_dynamic || raw.contains('$') || raw.contains('`') {
            self.any_gm = true;
            return GmStatus::Unknown;
        }
        let exp = expand_dir(raw, &self.base_cwd);
        let st = self.cached_gm(&exp);
        if st != GmStatus::NotGm {
            self.any_gm = true;
        }
        st
    }
}

pub(crate) fn evaluate(ev: &HookEvent, with_cd_guard: bool, cd_only: bool) -> Verdict {
    // 1. Lex top-level script
    let parsed = match lex_script(&ev.command, 0) {
        Ok(p) => p,
        Err(_) => {
            if cd_only {
                return Verdict::Pass;
            }
            let ctx = EvalCtx::new(ev);
            if ctx.any_gm || ev.command.contains("/work/gm/") {
                return Verdict::Ask(
                    "셸 구문을 확정할 수 없어(닫히지 않은 따옴표/치환/heredoc) 안전을 위해 확인이 필요합니다."
                        .into(),
                );
            }
            return Verdict::Pass;
        }
    };

    // 2. Leading `cd <dir> (&&|;|\|\|)` check takes precedence over push ask (matches deny-leading-cd.sh)
    if with_cd_guard {
        if let Some(first) = parsed.commands.first() {
            if is_leading_cd_compound(first) {
                return Verdict::Deny(CD_DENY_REASON.into());
            }
        }
        if cd_only {
            return Verdict::Pass;
        }
    }

    let mut ctx = EvalCtx::new(ev);
    // Pre-scan command-level candidate directories so `cd /work/gm/... && git push` sets any_gm.
    collect_cmd_dirs(&parsed.commands, &mut ctx);
    for nested in &parsed.nested_scripts {
        if nested.contains("/work/gm/") || nested.contains("cd ") || nested.contains("pushd") || nested.contains("-C") || nested.contains("-R") || nested.contains("GIT_DIR") {
            if let Ok(np) = lex_script(nested, 1) {
                collect_cmd_dirs(&np.commands, &mut ctx);
            } else {
                ctx.any_gm = true;
            }
        }
    }

    if !ctx.any_gm {
        return Verdict::Pass;
    }

    // 3. Analyze top-level commands + all nested command substitutions / shell heredocs
    let cur_dir = ctx.base_cwd.clone();
    if let Err(reason) = analyze_commands(&parsed.commands, &mut ctx, cur_dir.clone(), None, false, 0) {
        return Verdict::Ask(reason);
    }
    for nested in &parsed.nested_scripts {
        if let Err(reason) = analyze_nested_script(nested, &mut ctx, cur_dir.clone(), None, 1) {
            return Verdict::Ask(reason);
        }
    }

    Verdict::Pass
}

fn is_leading_cd_compound(first: &SimpleCmd) -> bool {
    if !matches!(first.sep_kind, Some(SepKind::And | SepKind::Or | SepKind::Semi)) {
        return false;
    }
    if first.words.len() < 2 {
        return false;
    }
    first.words[0].value == "cd" && !first.words[0].quoted_or_escaped
}

fn collect_cmd_dirs(cmds: &[SimpleCmd], ctx: &mut EvalCtx) {
    collect_cmd_dirs_depth(cmds, ctx, 0);
}

fn collect_cmd_dirs_depth(cmds: &[SimpleCmd], ctx: &mut EvalCtx, depth: usize) {
    if depth > MAX_SCRIPT_RECURSION {
        ctx.any_gm = true;
        return;
    }
    for cmd in cmds {
        let ws = &cmd.words;
        for (idx, w) in ws.iter().enumerate() {
            let v = w.value.as_str();
            if matches!(v, "-C" | "-R" | "--git-dir" | "cd" | "pushd") {
                if let Some(next) = ws.get(idx + 1) {
                    ctx.mark_candidate_dir(&next.value, next.dynamic);
                }
            } else if v == "popd" {
                ctx.any_gm = true;
            } else if let Some(rest) = v.strip_prefix("--git-dir=") {
                ctx.mark_candidate_dir(rest, w.dynamic);
            } else if let Some(rest) = v.strip_prefix("GIT_DIR=") {
                ctx.mark_candidate_dir(rest, w.dynamic);
            } else if let Some(rest) = v.strip_prefix("--repository=") {
                ctx.mark_candidate_dir(rest, w.dynamic);
            } else if !w.dynamic && is_shell_name(v) {
                if let Some(script_word) = extract_shell_c_arg(&ws[idx + 1..]) {
                    if script_word.dynamic {
                        ctx.any_gm = true;
                    } else if script_word.value.contains("/work/gm")
                        || script_word.value.contains("work/gm")
                        || script_word.value.contains("cd ")
                        || script_word.value.contains("pushd")
                        || script_word.value.contains("popd")
                        || script_word.value.contains("-C")
                        || script_word.value.contains("-R")
                        || script_word.value.contains("GIT_DIR")
                    {
                        if let Ok(np) = lex_script(&script_word.value, depth + 1) {
                            collect_cmd_dirs_depth(&np.commands, ctx, depth + 1);
                            for ns in &np.nested_scripts {
                                if ns.contains("work/gm") || ns.contains("cd ") || ns.contains("popd") {
                                    ctx.any_gm = true;
                                }
                            }
                        } else {
                            ctx.any_gm = true;
                        }
                    }
                }
            }
        }
    }
}

fn analyze_nested_script(
    script: &str,
    ctx: &mut EvalCtx,
    cur_dir: PathBuf,
    cur_git_dir: Option<PathBuf>,
    rec_depth: usize,
) -> Result<(), String> {
    if rec_depth > MAX_SCRIPT_RECURSION {
        return Err("중첩 셸 실행 깊이가 한도를 초과해 확인이 필요합니다.".into());
    }
    let parsed = lex_script(script, rec_depth).map_err(|_| {
        "중첩 셸 구문을 확정할 수 없어 안전을 위해 확인이 필요합니다.".to_string()
    })?;
    collect_cmd_dirs(&parsed.commands, ctx);
    analyze_commands(&parsed.commands, ctx, cur_dir.clone(), cur_git_dir.clone(), false, rec_depth)?;
    for n in &parsed.nested_scripts {
        analyze_nested_script(n, ctx, cur_dir.clone(), cur_git_dir.clone(), rec_depth + 1)?;
    }
    Ok(())
}

fn analyze_commands(
    cmds: &[SimpleCmd],
    ctx: &mut EvalCtx,
    mut cur_dir: PathBuf,
    mut cur_git_dir: Option<PathBuf>,
    mut cur_dir_unknown: bool,
    rec_depth: usize,
) -> Result<(), String> {
    for cmd in cmds {
        if cmd.has_shell_herestring {
            return Err("셸 인터프리터에 동적 here-string을 전달해 확인이 필요합니다.".into());
        }
        if cmd.words.is_empty() {
            continue;
        }
        let mut idx = 0usize;
        let mut cmd_git_dir: Option<(String, bool)> = None;

        // Strip leading shell keywords and VAR=val assignments
        while idx < cmd.words.len() {
            let w = &cmd.words[idx];
            if !w.dynamic
                && matches!(
                    w.value.as_str(),
                    "if" | "then" | "elif" | "else" | "fi" | "do" | "done" | "while" | "until" | "!" | "time" | "nohup" | "exec" | "builtin"
                )
            {
                idx += 1;
                continue;
            }
            if is_env_assignment(&w.value) {
                if let Some(rest) = w.value.strip_prefix("GIT_DIR=") {
                    cmd_git_dir = Some((rest.to_string(), w.dynamic));
                }
                idx += 1;
                continue;
            }
            break;
        }
        if idx >= cmd.words.len() {
            // Assignment-only statement (e.g. `GIT_DIR=...` or `B=main`)
            if let Some((gd, dyn_gd)) = cmd_git_dir {
                if dyn_gd {
                    cur_dir_unknown = true;
                } else {
                    cur_git_dir = Some(expand_dir(&gd, &cur_dir));
                }
            }
            continue;
        }

        // Track `cd` / `pushd` / `popd` across subsequent commands in the sequence
        if !cmd.words[idx].dynamic && cmd.words[idx].value == "popd" {
            cur_dir_unknown = true;
            continue;
        }
        if !cmd.words[idx].dynamic && matches!(cmd.words[idx].value.as_str(), "cd" | "pushd") {
            let mut target: Option<&Word> = None;
            let mut j = idx + 1;
            while j < cmd.words.len() {
                let w = &cmd.words[j];
                if w.value == "--" {
                    target = cmd.words.get(j + 1);
                    break;
                }
                if w.value.starts_with('-') && w.value.len() > 1 {
                    j += 1;
                    continue;
                }
                target = Some(w);
                break;
            }
            if let Some(tw) = target {
                if tw.dynamic || tw.value.contains('$') || tw.value.contains('`') {
                    cur_dir_unknown = true;
                } else {
                    cur_dir = expand_dir(&tw.value, &cur_dir);
                    cur_dir_unknown = false;
                }
            }
            continue;
        }

        // Resolve per-command effective git_dir (from prefix `GIT_DIR=...` or inherited)
        let mut eff_git_dir = cur_git_dir.clone();
        let mut eff_unknown = cur_dir_unknown;
        if let Some((gd, dyn_gd)) = cmd_git_dir {
            if dyn_gd || gd.contains('$') || gd.contains('`') {
                eff_unknown = true;
            } else {
                eff_git_dir = Some(expand_dir(&gd, &cur_dir));
            }
        }

        // Unwrap wrappers: command, env, nice, sudo, timeout, gtimeout
        idx = unwrap_wrappers(&cmd.words, idx, &mut eff_git_dir, &mut eff_unknown, &cur_dir)?;
        if idx >= cmd.words.len() {
            continue;
        }

        let cmd_word = &cmd.words[idx];
        let args = &cmd.words[idx + 1..];

        // Dynamic command word (e.g. `$g push origin main`, `git${IFS}push${IFS}origin${IFS}main`)
        if cmd_word.dynamic {
            let v = cmd_word.value.as_str();
            let looks_risky = v.contains("git")
                || v.contains("jj")
                || v.contains("push")
                || v.contains("eval")
                || v.contains("xargs")
                || (!v.contains('/') && args.iter().any(|w| w.value == "push" || w.value == "git" || w.value == "jj"));
            if looks_risky {
                return Err("변수/치환 명령으로 실행되는 push 가능성이 있어 확인이 필요합니다.".into());
            }
            continue;
        }

        let base = cmd_word.value.rsplit('/').next().unwrap_or(&cmd_word.value);

        // 1) eval
        if base == "eval" {
            return Err("eval을 통한 명령은 보호 브랜치(main|dev|master|stg-frontend) push 여부를 검증할 수 없어 확인이 필요합니다.".into());
        }

        // 2) xargs
        if base == "xargs" {
            check_xargs(args)?;
            continue;
        }

        // 3) Shell interpreter: sh/bash/zsh/dash/ksh/fish/ash
        if is_shell_name(base) {
            check_shell_invocation(args, ctx, &cur_dir, &eff_git_dir, rec_depth)?;
            continue;
        }

        // 4) git
        if base == "git" {
            check_git_cmd(args, ctx, &cur_dir, eff_git_dir.as_deref(), eff_unknown, rec_depth)?;
            continue;
        }

        // 5) jj
        if base == "jj" {
            check_jj_cmd(args, ctx, &cur_dir, eff_unknown)?;
            continue;
        }
    }
    Ok(())
}

fn unwrap_wrappers(
    words: &[Word],
    mut idx: usize,
    eff_git_dir: &mut Option<PathBuf>,
    eff_unknown: &mut bool,
    cur_dir: &Path,
) -> Result<usize, String> {
    for _ in 0..8 {
        if idx >= words.len() {
            break;
        }
        let w = &words[idx];
        if w.dynamic {
            break;
        }
        let base = w.value.rsplit('/').next().unwrap_or(&w.value);
        match base {
            "command" | "builtin" | "nohup" | "exec" | "time" => {
                idx += 1;
                while idx < words.len() && words[idx].value.starts_with('-') && words[idx].value != "--" {
                    idx += 1;
                }
                if idx < words.len() && words[idx].value == "--" {
                    idx += 1;
                }
            }
            "env" => {
                idx += 1;
                while idx < words.len() {
                    let t = &words[idx];
                    if t.value == "--" {
                        idx += 1;
                        break;
                    }
                    if matches!(t.value.as_str(), "-u" | "-C" | "-S" | "--unset" | "--chdir") {
                        idx += 2;
                        continue;
                    }
                    if t.value.starts_with('-') {
                        idx += 1;
                        continue;
                    }
                    if is_env_assignment(&t.value) {
                        if let Some(rest) = t.value.strip_prefix("GIT_DIR=") {
                            if t.dynamic {
                                *eff_unknown = true;
                            } else {
                                *eff_git_dir = Some(expand_dir(rest, cur_dir));
                            }
                        }
                        idx += 1;
                        continue;
                    }
                    break;
                }
            }
            "timeout" | "gtimeout" => {
                idx += 1;
                while idx < words.len() && words[idx].value.starts_with('-') {
                    let f = words[idx].value.as_str();
                    if matches!(f, "-k" | "-s" | "--kill-after" | "--signal") {
                        idx += 2;
                    } else {
                        idx += 1;
                    }
                }
                // Consume duration positional arg
                if idx < words.len() {
                    idx += 1;
                }
            }
            "nice" => {
                idx += 1;
                while idx < words.len() && words[idx].value.starts_with('-') {
                    if words[idx].value == "-n" {
                        idx += 2;
                    } else {
                        idx += 1;
                    }
                }
            }
            "sudo" => {
                idx += 1;
                while idx < words.len() && words[idx].value.starts_with('-') {
                    if matches!(words[idx].value.as_str(), "-u" | "-g" | "-C" | "-p" | "-h") {
                        idx += 2;
                    } else {
                        idx += 1;
                    }
                }
            }
            _ => break,
        }
    }
    Ok(idx)
}

fn is_safe_xargs_util(u: &str) -> bool {
    if u.is_empty() {
        return true;
    }
    let base = if u.contains('/') {
        let valid_prefix = u.starts_with("/bin/")
            || u.starts_with("/usr/bin/")
            || u.starts_with("/opt/homebrew/bin/");
        if !valid_prefix {
            return false;
        }
        let b = u.rsplit('/').next().unwrap_or("");
        if b.is_empty() || u[..u.len() - b.len() - 1].contains("..") {
            return false;
        }
        b
    } else {
        u
    };
    if !base
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
    {
        return false;
    }
    matches!(
        base,
        "wc" | "grep" | "egrep" | "fgrep" | "rg" | "head" | "tail" | "cat" | "ls" | "stat"
            | "file" | "cksum" | "md5" | "md5sum" | "shasum" | "sha256sum" | "sort" | "uniq"
            | "cut" | "tr" | "dirname" | "basename" | "realpath" | "readlink" | "du" | "echo"
            | "printf" | "nl" | "fold" | "fmt" | "diff" | "cmp" | "comm" | "paste" | "rev"
            | "strings" | "od" | "hexdump" | "xxd" | "rm" | "mkdir" | "touch" | "cp" | "mv"
            | "chmod" | "tee"
    )
}

fn check_xargs(args: &[Word]) -> Result<(), String> {
    let err = || {
        "xargs를 통한 명령은 보호 브랜치(main|dev|master|stg-frontend) push 여부를 검증할 수 없어 확인이 필요합니다."
            .to_string()
    };
    let mut j = 0usize;
    while j < args.len() {
        let w = &args[j];
        if w.dynamic {
            return Err(err());
        }
        let tok = w.value.as_str();
        if tok == "--" {
            j += 1;
            break;
        }
        if let Some(long) = tok.strip_prefix("--") {
            if matches!(
                long,
                "null" | "no-run-if-empty" | "verbose" | "exit" | "interactive" | "open-tty" | "replace" | "eof"
            ) {
                j += 1;
                continue;
            }
            if let Some((k, _)) = long.split_once('=') {
                if matches!(
                    k,
                    "max-args" | "max-lines" | "max-procs" | "max-chars" | "replace" | "eof" | "delimiter" | "arg-file" | "process-slot-var"
                ) {
                    j += 1;
                    continue;
                }
            }
            if matches!(
                long,
                "max-args" | "max-lines" | "max-procs" | "max-chars" | "delimiter" | "arg-file" | "process-slot-var"
            ) {
                if j + 1 >= args.len() {
                    return Err(err());
                }
                j += 2;
                continue;
            }
            return Err(err());
        }
        if let Some(short) = tok.strip_prefix('-') {
            if !short.is_empty() {
                let bytes = short.as_bytes();
                for (k, &ch) in bytes.iter().enumerate() {
                    if matches!(ch, b'0' | b'r' | b't' | b'p' | b'x' | b'o' | b'e' | b'i') {
                        continue;
                    } else if matches!(ch, b'E' | b'I' | b'J' | b'L' | b'n' | b'P' | b'R' | b'S' | b's' | b'd' | b'a') {
                        if k + 1 < bytes.len() {
                            break; // attached value e.g. -I{} or -n1
                        }
                        if j + 1 >= args.len() {
                            return Err(err());
                        }
                        j += 1;
                        break;
                    } else {
                        return Err(err());
                    }
                }
                j += 1;
                continue;
            }
        }
        break;
    }
    if j >= args.len() {
        return Ok(()); // default echo
    }
    if args[j].dynamic || !is_safe_xargs_util(&args[j].value) {
        return Err(err());
    }
    Ok(())
}

fn extract_shell_c_arg(args: &[Word]) -> Option<&Word> {
    let mut j = 0usize;
    while j < args.len() {
        let w = &args[j];
        let v = w.value.as_str();
        if v == "--" {
            return None;
        }
        if v == "-c" {
            return args.get(j + 1);
        }
        if v == "-o" || v == "+o" {
            j += 2;
            continue;
        }
        if v.starts_with("--") {
            j += 1;
            continue;
        }
        if (v.starts_with('-') || v.starts_with('+')) && v.len() > 1 {
            let flags = &v[1..];
            if v.starts_with('-') && flags.contains('c') {
                // e.g. `-ec 'script'` or `-euo` followed by option name
                let takes_o = flags.contains('o');
                return args.get(j + 1 + usize::from(takes_o));
            }
            if flags.contains('o') {
                // e.g. `bash -euo pipefail -c '...'` consumes `pipefail`
                j += 2;
                continue;
            }
            j += 1;
            continue;
        }
        break;
    }
    None
}

fn check_shell_invocation(
    args: &[Word],
    ctx: &mut EvalCtx,
    cur_dir: &Path,
    eff_git_dir: &Option<PathBuf>,
    rec_depth: usize,
) -> Result<(), String> {
    let mut j = 0usize;
    let mut has_c = false;
    let mut script_idx = 0usize;
    while j < args.len() {
        let w = &args[j];
        let v = w.value.as_str();
        if v == "--" {
            j += 1;
            break;
        }
        if v == "-c" {
            has_c = true;
            script_idx = j + 1;
            break;
        }
        if v == "-o" || v == "+o" {
            j += 2;
            continue;
        }
        if v.starts_with("--") {
            j += 1;
            continue;
        }
        if (v.starts_with('-') || v.starts_with('+')) && v.len() > 1 {
            let flags = &v[1..];
            if v.starts_with('-') && flags.contains('c') {
                has_c = true;
                script_idx = j + 1 + usize::from(flags.contains('o'));
                break;
            }
            if flags.contains('o') {
                j += 2;
                continue;
            }
            j += 1;
            continue;
        }
        break;
    }
    if has_c {
        let Some(script_word) = args.get(script_idx) else {
            return Err("셸 -c 인자를 확인할 수 없어 확인이 필요합니다.".into());
        };
        if script_word.dynamic {
            return Err("동적 셸 -c 스크립트는 보호 브랜치 push 여부를 검증할 수 없어 확인이 필요합니다.".into());
        }
        return analyze_nested_script(
            &script_word.value,
            ctx,
            cur_dir.to_path_buf(),
            eff_git_dir.clone(),
            rec_depth + 1,
        );
    }
    // Piped stdin to bare `sh` / `bash` (e.g. `rg "push" src | sh` or `base64 -d | sh`)
    if j >= args.len() {
        return Err("표준입력으로 셸을 실행하는 명령(pipe to sh)은 확인이 필요합니다.".into());
    }
    Ok(())
}

fn is_dangerous_git_config(kv: &str) -> bool {
    let key = kv.split('=').next().unwrap_or(kv).to_ascii_lowercase();
    key.starts_with("alias.")
        || key == "push.default"
        || (key.starts_with("remote.") && key.ends_with(".push"))
        || (key.starts_with("url.") && key.ends_with(".insteadof"))
        || (key.starts_with("url.") && key.ends_with(".pushinsteadof"))
}

fn seg_is_in_gm(
    ctx: &mut EvalCtx,
    target_dir: &Path,
    git_dir_override: Option<&Path>,
    dir_unknown: bool,
) -> bool {
    if dir_unknown {
        return true;
    }
    if let Some(gd) = git_dir_override {
        return ctx.cached_gm(gd) != GmStatus::NotGm;
    }
    if ctx.cached_gm(target_dir) != GmStatus::NotGm {
        return true;
    }
    ctx.any_gm && !ctx.has_explicit_cwd
}

fn is_builtin_git_subcmd(s: &str) -> bool {
    matches!(
        s,
        "add" | "am" | "apply" | "archive" | "bisect" | "blame" | "branch" | "bundle"
            | "cat-file" | "check-attr" | "check-ignore" | "checkout" | "cherry" | "cherry-pick"
            | "clean" | "clone" | "commit" | "config" | "count-objects" | "describe" | "diff"
            | "diff-files" | "diff-index" | "diff-tree" | "fetch" | "for-each-ref" | "format-patch"
            | "fsck" | "gc" | "grep" | "hash-object" | "help" | "init" | "log" | "ls-files"
            | "ls-remote" | "ls-tree" | "merge" | "merge-base" | "merge-tree" | "mv" | "notes"
            | "pack-refs" | "prune" | "pull" | "range-diff" | "read-tree" | "rebase" | "reflog"
            | "remote" | "repack" | "replace" | "rerere" | "reset" | "restore" | "rev-list"
            | "rev-parse" | "revert" | "rm" | "shortlog" | "show" | "show-branch" | "show-ref"
            | "sparse-checkout" | "stage" | "stash" | "status" | "submodule" | "switch"
            | "symbolic-ref" | "tag" | "unpack-objects" | "update-index" | "update-ref"
            | "verify-commit" | "verify-pack" | "verify-tag" | "version" | "whatchanged" | "worktree"
    )
}

fn check_git_cmd(
    args: &[Word],
    ctx: &mut EvalCtx,
    cur_dir: &Path,
    inherited_git_dir: Option<&Path>,
    mut dir_unknown: bool,
    rec_depth: usize,
) -> Result<(), String> {
    let mut target_dir = cur_dir.to_path_buf();
    let mut git_dir = inherited_git_dir.map(Path::to_path_buf);

    let mut i = 0usize;
    while i < args.len() {
        let w = &args[i];
        let v = w.value.as_str();
        if v == "-C" {
            let Some(next) = args.get(i + 1) else {
                dir_unknown = true;
                break;
            };
            if next.dynamic || next.value.contains('$') || next.value.contains('`') {
                dir_unknown = true;
            } else {
                target_dir = expand_dir(&next.value, &target_dir);
            }
            i += 2;
            continue;
        }
        if v == "--git-dir" {
            let Some(next) = args.get(i + 1) else {
                dir_unknown = true;
                break;
            };
            if next.dynamic || next.value.contains('$') || next.value.contains('`') {
                dir_unknown = true;
            } else {
                git_dir = Some(expand_dir(&next.value, &target_dir));
            }
            i += 2;
            continue;
        }
        if let Some(rest) = v.strip_prefix("--git-dir=") {
            if w.dynamic || rest.contains('$') || rest.contains('`') {
                dir_unknown = true;
            } else {
                git_dir = Some(expand_dir(rest, &target_dir));
            }
            i += 1;
            continue;
        }
        if v == "--work-tree" || v == "--namespace" || v == "--super-prefix" || v == "--config-env" {
            i += 2;
            continue;
        }
        if v == "-c" {
            let Some(next) = args.get(i + 1) else {
                return Err("git -c 옵션을 확인할 수 없어 확인이 필요합니다.".into());
            };
            if next.dynamic || is_dangerous_git_config(&next.value) {
                if seg_is_in_gm(ctx, &target_dir, git_dir.as_deref(), dir_unknown) {
                    return Err("git 설정 재정의(alias/push.default/remote.push)가 포함돼 확인이 필요합니다.".into());
                }
            }
            i += 2;
            continue;
        }
        if v.starts_with('-') {
            i += 1;
            continue;
        }
        break;
    }

    let Some(sub) = args.get(i) else {
        return Ok(());
    };
    if !seg_is_in_gm(ctx, &target_dir, git_dir.as_deref(), dir_unknown) {
        return Ok(());
    }
    if sub.dynamic {
        return Err("동적 git 하위 명령은 보호 브랜치(main|dev|master|stg-frontend) push 여부를 검증할 수 없어 확인이 필요합니다.".into());
    }
    if sub.value == "subtree" {
        if args.get(i + 1).is_some_and(|w| w.value == "push" || w.dynamic) {
            return Err("git subtree push는 보호 브랜치 여부를 검증할 수 없어 확인이 필요합니다.".into());
        }
        return Ok(());
    }
    if sub.value != "push" {
        // Resolve non-builtin git aliases so configured `alias.p = push` cannot bypass the guard.
        if !is_builtin_git_subcmd(&sub.value) && rec_depth < MAX_SCRIPT_RECURSION {
            if let Some(expansion) = resolve_git_alias(&sub.value, &target_dir, git_dir.as_deref()) {
                let trimmed = expansion.trim();
                if trimmed.starts_with('!') {
                    return analyze_nested_script(
                        &trimmed[1..],
                        ctx,
                        target_dir.clone(),
                        git_dir.clone(),
                        rec_depth + 1,
                    );
                }
                let mut rest_str = format!("git {trimmed}");
                for extra in &args[i + 1..] {
                    if extra.dynamic {
                        return Err("git alias에 동적 인자가 전달돼 확인이 필요합니다.".into());
                    }
                    rest_str.push(' ');
                    rest_str.push('\'');
                    rest_str.push_str(&extra.value.replace('\'', "'\\''"));
                    rest_str.push('\'');
                }
                return analyze_nested_script(
                    &rest_str,
                    ctx,
                    target_dir.clone(),
                    git_dir.clone(),
                    rec_depth + 1,
                );
            }
        }
        return Ok(());
    }
    if sub.quoted_or_escaped {
        return Err("따옴표/이스케이프로 분할된 push 명령은 확인이 필요합니다.".into());
    }

    check_git_push_args(&args[i + 1..], &target_dir, git_dir.as_deref())
}

fn check_git_push_args(
    args: &[Word],
    target_dir: &Path,
    git_dir: Option<&Path>,
) -> Result<(), String> {
    let mut pos: Vec<&Word> = Vec::new();
    let mut skip_next = false;
    let mut end_of_opts = false;
    let mut dry_run = false;
    let mut any_dynamic_opt = false;

    for w in args {
        if skip_next {
            skip_next = false;
            continue;
        }
        let v = w.value.as_str();
        if !end_of_opts {
            if v == "--" {
                end_of_opts = true;
                continue;
            }
            if v == "--help" || v == "-h" {
                return Ok(());
            }
            if v == "--dry-run" || v == "-n" {
                dry_run = true;
                continue;
            }
            if v == "--no-dry-run" {
                dry_run = false;
                continue;
            }
            if w.dynamic && v.starts_with('-') {
                any_dynamic_opt = true;
            }
            if matches!(v, "--all" | "--branches" | "--mirror" | "--tracked" | "--deleted" | "--tags") {
                return Err("여러 브랜치/태그를 한꺼번에 보내는 push라 보호 브랜치(main|dev|master|stg-frontend)가 포함될 수 있습니다.".into());
            }
            if matches!(v, "-o" | "--push-option" | "--repo" | "--receive-pack" | "--exec") {
                skip_next = true;
                continue;
            }
            if v.starts_with('-') {
                continue;
            }
        }
        pos.push(w);
    }

    if dry_run && !any_dynamic_opt {
        return Ok(());
    }

    let mut need_branch_check = pos.len() < 2;
    for ref_w in pos.iter().skip(1) {
        if ref_w.dynamic || ref_w.quoted_or_escaped {
            // Check if quoted refspec is a simple static non-protected refspec?
            // Keep existing strict rule: quotes/escapes/metachars in refspec -> check carefully!
            if ref_w.dynamic {
                return Err(format!(
                    "동적/확장 문자가 포함된 push refspec({})입니다.",
                    ref_w.value
                ));
            }
        }
        let raw = ref_w.value.as_str();
        if raw.contains("@{") || raw.contains("^{") || raw.contains('*') || raw.contains('?') || raw.contains('[') {
            return Err(format!(
                "허용되지 않은 메타문자가 포함된 push refspec({raw})입니다."
            ));
        }
        let (src, dst) = match raw.split_once(':') {
            Some((s, d)) => (s, d),
            None => (raw, raw),
        };
        let dst_clean = dst.strip_prefix('+').unwrap_or(dst);
        let dst_clean = dst_clean.strip_prefix("refs/heads/").unwrap_or(dst_clean);
        let src_clean = src.strip_prefix('+').unwrap_or(src);
        let src_clean = src_clean.strip_prefix("refs/heads/").unwrap_or(src_clean);

        if dst_clean.is_empty() {
            return Err(format!("대상 ref가 비어 있는 push({raw})입니다. 확인이 필요합니다."));
        }
        if is_protected_ref(dst_clean) {
            return Err(format!(
                "보호 브랜치(main|dev|master|stg-frontend)를 가리키는 push({raw})입니다."
            ));
        }
        if src == dst && is_protected_ref(src_clean) {
            return Err(format!(
                "보호 브랜치(main|dev|master|stg-frontend)를 가리키는 push({raw})입니다."
            ));
        }
        if dst_clean == "HEAD"
            || dst_clean == "@"
            || dst_clean.starts_with("HEAD~")
            || dst_clean.starts_with("HEAD^")
            || dst_clean.starts_with("@~")
            || dst_clean.starts_with("@^")
        {
            need_branch_check = true;
        }
    }

    if need_branch_check {
        check_current_branch_safe(target_dir, git_dir)?;
    }
    Ok(())
}

fn check_jj_bookmark_pattern(pat: &str, dynamic: bool) -> Result<(), String> {
    if dynamic || pat.is_empty() {
        return Err(format!("동적 jj bookmark 패턴({pat})은 확인이 필요합니다."));
    }
    if let Some(exact) = pat.strip_prefix("exact:") {
        if is_protected_ref(exact) {
            return Err(format!("보호 브랜치를 가리키는 jj git push({pat})입니다."));
        }
        return Ok(());
    }
    if let Some(sub) = pat.strip_prefix("substring:") {
        if sub.is_empty() || PROTECTED_NAMES.iter().any(|p| p.contains(sub)) {
            return Err(format!(
                "보호 브랜치와 일치할 수 있는 jj substring 패턴({pat})입니다."
            ));
        }
        return Ok(());
    }
    if pat.starts_with("glob:")
        || pat.starts_with("regex:")
        || pat.starts_with("exact-i:")
        || pat.starts_with("substring-i:")
        || pat.starts_with("glob-i:")
        || pat.starts_with("regex-i:")
        || pat.contains('*')
        || pat.contains('?')
        || pat.contains('[')
        || pat.contains('|')
        || pat.contains('&')
        || pat.contains('~')
        || pat.contains('(')
    {
        return Err(format!(
            "와일드카드/정규식/복합 패턴이 포함된 jj git push({pat})입니다."
        ));
    }
    if is_protected_ref(pat) {
        return Err(format!(
            "보호 브랜치(main|dev|master|stg-frontend)를 가리키는 jj git push({pat})입니다."
        ));
    }
    Ok(())
}

fn check_jj_cmd(
    args: &[Word],
    ctx: &mut EvalCtx,
    cur_dir: &Path,
    mut dir_unknown: bool,
) -> Result<(), String> {
    let mut target_dir = cur_dir.to_path_buf();
    let mut i = 0usize;
    while i < args.len() {
        let w = &args[i];
        let v = w.value.as_str();
        if v == "-R" || v == "--repository" {
            let Some(next) = args.get(i + 1) else {
                dir_unknown = true;
                break;
            };
            if next.dynamic || next.value.contains('$') || next.value.contains('`') {
                dir_unknown = true;
            } else {
                target_dir = expand_dir(&next.value, &target_dir);
            }
            i += 2;
            continue;
        }
        if let Some(rest) = v.strip_prefix("--repository=") {
            if w.dynamic || rest.contains('$') || rest.contains('`') {
                dir_unknown = true;
            } else {
                target_dir = expand_dir(rest, &target_dir);
            }
            i += 1;
            continue;
        }
        if matches!(v, "--at-operation" | "--at-op" | "--config" | "--config-file" | "--color") {
            i += 2;
            continue;
        }
        if v.starts_with('-') {
            i += 1;
            continue;
        }
        break;
    }

    if !seg_is_in_gm(ctx, &target_dir, None, dir_unknown) {
        return Ok(());
    }
    let Some(sub) = args.get(i) else {
        return Ok(());
    };
    if sub.dynamic {
        return Err("동적 jj 하위 명령은 확인이 필요합니다.".into());
    }
    if sub.value != "git" {
        return Ok(());
    }
    let Some(sub2) = args.get(i + 1) else {
        return Ok(());
    };
    if sub2.dynamic {
        return Err("동적 jj git 하위 명령은 확인이 필요합니다.".into());
    }
    if sub2.value != "push" {
        return Ok(());
    }

    let push_args = &args[i + 2..];
    let mut has_explicit_target = false;
    let mut j = 0usize;
    while j < push_args.len() {
        let w = &push_args[j];
        let v = w.value.as_str();
        if w.dynamic {
            return Err("동적 인자가 포함된 jj git push입니다.".into());
        }
        if v == "--help" || v == "-h" {
            return Ok(());
        }
        if matches!(v, "--all" | "--tracked" | "--deleted" | "-r" | "--revisions")
            || v.starts_with("--revisions=")
        {
            return Err("보호 브랜치가 포함될 수 있는 jj git push 옵션입니다.".into());
        }
        if v == "-b" || v == "--bookmark" {
            has_explicit_target = true;
            let Some(val) = push_args.get(j + 1) else {
                return Err("jj git push -b 대상이 비어 있습니다.".into());
            };
            check_jj_bookmark_pattern(&val.value, val.dynamic)?;
            j += 2;
            continue;
        }
        if let Some(rest) = v.strip_prefix("--bookmark=") {
            has_explicit_target = true;
            check_jj_bookmark_pattern(rest, w.dynamic)?;
            j += 1;
            continue;
        }
        if v == "--named" {
            has_explicit_target = true;
            let Some(val) = push_args.get(j + 1) else {
                return Err("jj git push --named 대상이 비어 있습니다.".into());
            };
            let bname = val.value.split('=').next().unwrap_or(&val.value);
            check_jj_bookmark_pattern(bname, val.dynamic)?;
            j += 2;
            continue;
        }
        if let Some(rest) = v.strip_prefix("--named=") {
            has_explicit_target = true;
            let bname = rest.split('=').next().unwrap_or(rest);
            check_jj_bookmark_pattern(bname, w.dynamic)?;
            j += 1;
            continue;
        }
        if v == "-c" || v == "--change" {
            has_explicit_target = true;
            j += 2;
            continue;
        }
        if v.starts_with("--change=") {
            has_explicit_target = true;
            j += 1;
            continue;
        }
        if v == "--remote" {
            j += 2;
            continue;
        }
        j += 1;
    }

    if !has_explicit_target {
        return Err("보낼 bookmark를 지정하지 않은 jj git push입니다. 보호 브랜치가 포함될 수 있습니다.".into());
    }
    Ok(())
}
