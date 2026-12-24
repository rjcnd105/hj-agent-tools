//! Pure-Rust config & bank ID resolver (exact parity with hindsight-coding-agents@0.9.1).

use crate::json::{parse, Value};
use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::path::{Component, Path, PathBuf};

const CLOUD_URL: &str = "https://api.hindsight.vectorize.io";
const DEFAULT_TEMPLATE: &str = "coding-agent::{gitProject}";

#[derive(Debug, Clone)]
pub struct ResolvedConfig {
    pub disabled: bool,
    pub auto_inject: String,
    pub retain_sessions: bool,
    pub auto_seed: bool,
    pub manage_bank_config: bool,
    pub page_refresh_every_turns: u64,
    pub auto_inject_every_turns: u64,
    pub inject_query_max_chars: Option<usize>,
    pub recall_max_tokens: usize,
    pub write_tools: bool,
    pub has_session_context: bool,
    pub tool_guide_extra: Option<String>,
    pub bank_id: Option<String>,
}

pub fn home_dir() -> PathBuf {
    env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/"))
}

fn expand_home(raw: &str) -> PathBuf {
    if raw == "~" {
        return home_dir();
    }
    if let Some(rest) = raw.strip_prefix("~/") {
        return normalize_path(&home_dir().join(rest));
    }
    normalize_path(Path::new(raw))
}

fn normalize_path(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in p.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            c => out.push(c.as_os_str()),
        }
    }
    out
}

fn is_within(dir: &Path, configured: &Path) -> bool {
    dir == configured || dir.starts_with(configured)
}

fn map_lookup<'a>(map: &'a BTreeMap<String, Value>, dir: &Path) -> Option<&'a Value> {
    let mut best: Option<(usize, &'a Value)> = None;
    for (k, v) in map {
        let p = expand_home(k);
        if is_within(dir, &p) {
            let len = p.as_os_str().len();
            if best.map(|(bl, _)| len > bl).unwrap_or(true) {
                best = Some((len, v));
            }
        }
    }
    best.map(|(_, v)| v)
}

pub fn resolve_git_main_root(directory: &str) -> Option<PathBuf> {
    if directory.is_empty() {
        return None;
    }
    let mut cur = normalize_path(Path::new(directory));
    while !cur.exists() {
        if !cur.pop() {
            return None;
        }
    }
    for _ in 0..64 {
        let dot_git = cur.join(".git");
        if let Ok(meta) = fs::metadata(&dot_git) {
            if meta.is_dir() {
                return Some(cur);
            }
            if meta.is_file() {
                if let Ok(raw) = fs::read_to_string(&dot_git) {
                    for line in raw.lines() {
                        if let Some(rest) = line.trim().strip_prefix("gitdir:") {
                            let gd = normalize_path(&cur.join(rest.trim()));
                            let common_file = gd.join("commondir");
                            if let Ok(rel) = fs::read_to_string(&common_file) {
                                let common = normalize_path(&gd.join(rel.trim()));
                                if common.file_name().and_then(|s| s.to_str()) == Some(".git") {
                                    if let Some(parent) = common.parent() {
                                        return Some(parent.to_path_buf());
                                    }
                                }
                                return Some(common);
                            }
                            let gd_str = gd.to_string_lossy();
                            if let Some(idx) = gd_str.rfind("/.git/worktrees/") {
                                return Some(PathBuf::from(&gd_str[..idx]));
                            }
                            return Some(cur);
                        }
                    }
                }
            }
        }
        if !cur.pop() {
            break;
        }
    }
    None
}

fn parse_bool_env(name: &str) -> Option<bool> {
    let v = env::var(name).ok()?;
    match v.trim().to_ascii_lowercase().as_str() {
        "true" | "1" | "yes" => Some(true),
        "false" | "0" | "no" => Some(false),
        _ => None,
    }
}

fn parse_u64_env(name: &str) -> Option<u64> {
    env::var(name).ok()?.trim().parse::<u64>().ok()
}

fn apply_overlay(
    target: &mut BTreeMap<String, Value>,
    src: &BTreeMap<String, Value>,
    strip_bank_excluded: bool,
) {
    const EXCLUDED: &[&str] = &[
        "bankId",
        "bankIdTemplate",
        "mapPathToBank",
        "dynamicBankId",
        "resolveWorktrees",
        "optInOnly",
        "optInPaths",
        "harness",
        "keepToolInputs",
        "banks",
        "paths",
        "bank",
    ];
    for (k, v) in src {
        if strip_bank_excluded && EXCLUDED.contains(&k.as_str()) {
            continue;
        }
        target.insert(k.clone(), v.clone());
    }
}

pub fn resolve_config_and_bank(canonical_harness: &str, cwd: &str) -> ResolvedConfig {
    let cfg_path = env::var("HINDSIGHT_CONFIG")
        .map(PathBuf::from)
        .unwrap_or_else(|_| home_dir().join(".hindsight").join("coding-agent.json"));
    let file_val = fs::read_to_string(&cfg_path)
        .ok()
        .and_then(|s| parse(&s))
        .unwrap_or(Value::Obj(BTreeMap::new()));

    let mut merged: BTreeMap<String, Value> = BTreeMap::new();
    // Env defaults
    merged.insert(
        "apiUrl".into(),
        Value::Str(env::var("HINDSIGHT_API_URL").unwrap_or_else(|_| CLOUD_URL.into())),
    );
    if let Ok(tok) = env::var("HINDSIGHT_API_TOKEN") {
        if !tok.is_empty() {
            merged.insert("apiToken".into(), Value::Str(tok));
        }
    }
    merged.insert(
        "disabled".into(),
        Value::Bool(parse_bool_env("HINDSIGHT_DISABLED").unwrap_or(false)),
    );
    merged.insert(
        "autoInject".into(),
        Value::Str(env::var("HINDSIGHT_AUTO_INJECT").unwrap_or_else(|_| "reflect".into())),
    );
    merged.insert(
        "retainSessions".into(),
        Value::Bool(parse_bool_env("HINDSIGHT_RETAIN_SESSIONS").unwrap_or(true)),
    );
    merged.insert(
        "autoSeed".into(),
        Value::Bool(parse_bool_env("HINDSIGHT_AUTO_SEED").unwrap_or(true)),
    );
    merged.insert(
        "manageBankConfig".into(),
        Value::Bool(parse_bool_env("HINDSIGHT_MANAGE_BANK_CONFIG").unwrap_or(true)),
    );
    merged.insert(
        "pageRefreshEveryTurns".into(),
        Value::Num(parse_u64_env("HINDSIGHT_PAGE_REFRESH_EVERY_TURNS").unwrap_or(1) as f64),
    );
    merged.insert(
        "autoInjectEveryTurns".into(),
        Value::Num(parse_u64_env("HINDSIGHT_AUTO_INJECT_EVERY_TURNS").unwrap_or(0) as f64),
    );
    if let Some(m) = parse_u64_env("HINDSIGHT_INJECT_QUERY_MAX_CHARS") {
        merged.insert("injectQueryMaxChars".into(), Value::Num(m as f64));
    }
    merged.insert(
        "optInOnly".into(),
        Value::Bool(parse_bool_env("HINDSIGHT_OPT_IN_ONLY").unwrap_or(false)),
    );
    merged.insert(
        "resolveWorktrees".into(),
        Value::Bool(parse_bool_env("HINDSIGHT_RESOLVE_WORKTREES").unwrap_or(true)),
    );
    merged.insert(
        "writeTools".into(),
        Value::Bool(parse_bool_env("HINDSIGHT_WRITE_TOOLS").unwrap_or(true)),
    );
    merged.insert(
        "bankIdTemplate".into(),
        Value::Str(env::var("HINDSIGHT_BANK_ID_TEMPLATE").unwrap_or_else(|_| DEFAULT_TEMPLATE.into())),
    );

    // Layer 3: top-level file
    if let Some(obj) = file_val.as_obj() {
        apply_overlay(&mut merged, obj, false);
        // Layer 4: harnesses.<name>
        if let Some(h_obj) = obj
            .get("harnesses")
            .and_then(|v| v.as_obj())
            .and_then(|m| m.get(canonical_harness))
            .and_then(|v| v.as_obj())
        {
            apply_overlay(&mut merged, h_obj, false);
        }
    }

    let disabled_top = merged.get("disabled").and_then(|v| v.as_bool()).unwrap_or(false);
    if disabled_top {
        return build_resolved(&merged, None, true);
    }

    let resolve_wt = merged
        .get("resolveWorktrees")
        .and_then(|v| v.as_bool())
        .unwrap_or(true);
    let mut dirs = vec![normalize_path(Path::new(cwd))];
    if resolve_wt {
        if let Some(root) = resolve_git_main_root(cwd) {
            if root != dirs[0] {
                dirs.push(root);
            }
        }
    }

    // Opt-in check
    if merged.get("optInOnly").and_then(|v| v.as_bool()).unwrap_or(false) {
        let mut opted = false;
        if let Some(arr) = merged.get("optInPaths").and_then(|v| v.as_arr()) {
            for d in &dirs {
                for item in arr {
                    if let Some(ps) = item.as_str() {
                        if !ps.is_empty() && is_within(d, &expand_home(ps)) {
                            opted = true;
                        }
                    }
                }
            }
        }
        if !opted {
            if let Some(pmap) = merged.get("mapPathToBank").and_then(|v| v.as_obj()) {
                for d in &dirs {
                    if map_lookup(pmap, d).is_some() {
                        opted = true;
                    }
                }
            }
        }
        if !opted {
            return build_resolved(&merged, None, true);
        }
    }

    // Bank ID derivation
    let mut bank_id: Option<String> = None;
    if let Some(pmap) = merged.get("mapPathToBank").and_then(|v| v.as_obj()) {
        for d in &dirs {
            if let Some(v) = map_lookup(pmap, d).and_then(|v| v.as_str()) {
                bank_id = Some(v.to_string());
                break;
            }
        }
    }
    if bank_id.is_none() {
        let explicit_bank = merged.get("bankId").and_then(|v| v.as_str()).filter(|s| !s.is_empty());
        let dynamic = merged
            .get("dynamicBankId")
            .and_then(|v| v.as_bool())
            .unwrap_or(explicit_bank.is_none());
        if !dynamic {
            bank_id = Some(explicit_bank.unwrap_or("coding-agent").to_string());
        } else {
            let main_root = if resolve_wt {
                resolve_git_main_root(cwd)
            } else {
                None
            };
            let git_project = main_root
                .as_deref()
                .unwrap_or_else(|| Path::new(cwd))
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("unknown");
            let project = Path::new(cwd)
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("unknown");
            let tpl = merged
                .get("bankIdTemplate")
                .and_then(|v| v.as_str())
                .unwrap_or(DEFAULT_TEMPLATE);
            let ch = env::var("HINDSIGHT_CHANNEL_ID").unwrap_or_else(|_| "default".into());
            let usr = env::var("HINDSIGHT_USER_ID").unwrap_or_else(|_| "anonymous".into());
            let resolved = tpl
                .replace("{gitProject}", git_project)
                .replace("{project}", project)
                .replace("{harness}", canonical_harness)
                .replace("{channel}", &ch)
                .replace("{user}", &usr);
            bank_id = Some(resolved);
        }
    }

    // Layer 5: paths.<prefix>
    if let Some(paths_map) = merged.get("paths").and_then(|v| v.as_obj()).cloned() {
        for d in &dirs {
            if let Some(sec) = map_lookup(&paths_map, d).and_then(|v| v.as_obj()) {
                apply_overlay(&mut merged, sec, true);
                break;
            }
        }
    }

    // Layer 6: banks.<resolvedBankId>
    if let Some(ref mut bid) = bank_id {
        if let Some(banks_map) = merged.get("banks").and_then(|v| v.as_obj()).cloned() {
            if let Some(sec) = banks_map.get(bid.as_str()).and_then(|v| v.as_obj()) {
                if let Some(rename) = sec.get("bank").and_then(|v| v.as_str()).filter(|s| !s.is_empty()) {
                    *bid = rename.to_string();
                }
                apply_overlay(&mut merged, sec, true);
            }
        }
    }

    let mut disabled = merged.get("disabled").and_then(|v| v.as_bool()).unwrap_or(false);
    let api_url = merged
        .get("apiUrl")
        .and_then(|v| v.as_str())
        .unwrap_or(CLOUD_URL)
        .trim_end_matches('/');
    let has_token = merged
        .get("apiToken")
        .and_then(|v| v.as_str())
        .map(|s| !s.is_empty())
        .unwrap_or(false);
    if !disabled && !has_token && api_url == CLOUD_URL {
        disabled = true;
    }

    build_resolved(&merged, if disabled { None } else { bank_id }, disabled)
}

fn build_resolved(
    merged: &BTreeMap<String, Value>,
    bank_id: Option<String>,
    disabled: bool,
) -> ResolvedConfig {
    let mut cadence = merged
        .get("pageRefreshEveryTurns")
        .and_then(|v| v.as_u64())
        .unwrap_or(1);
    if cadence == 0 {
        cadence = 1;
    }
    let recall_max_tokens = merged
        .get("recallOptions")
        .and_then(|v| v.get("max_tokens"))
        .and_then(|v| v.as_u64())
        .unwrap_or(1000) as usize;
    let has_session_context = merged
        .get("sessionContext")
        .and_then(|v| v.as_arr())
        .map(|a| !a.is_empty())
        .unwrap_or(false);

    ResolvedConfig {
        disabled,
        auto_inject: merged
            .get("autoInject")
            .and_then(|v| v.as_str())
            .unwrap_or("reflect")
            .to_string(),
        retain_sessions: merged
            .get("retainSessions")
            .and_then(|v| v.as_bool())
            .unwrap_or(true),
        auto_seed: merged
            .get("autoSeed")
            .and_then(|v| v.as_bool())
            .unwrap_or(true),
        manage_bank_config: merged
            .get("manageBankConfig")
            .and_then(|v| v.as_bool())
            .unwrap_or(true),
        page_refresh_every_turns: cadence,
        auto_inject_every_turns: merged
            .get("autoInjectEveryTurns")
            .and_then(|v| v.as_u64())
            .unwrap_or(0),
        inject_query_max_chars: merged
            .get("injectQueryMaxChars")
            .and_then(|v| v.as_u64())
            .map(|n| n as usize),
        recall_max_tokens,
        write_tools: merged
            .get("writeTools")
            .and_then(|v| v.as_bool())
            .unwrap_or(true),
        has_session_context,
        tool_guide_extra: merged
            .get("toolGuideExtra")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string()),
        bank_id,
    }
}
