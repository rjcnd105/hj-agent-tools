// Kernel-verified UDS peer identity (`LOCAL_PEERPID` + `proc_pidinfo`) and
// live `hc events` terminal authorization for `hj-teamd`.
// Zero external dependencies; Darwin ABI constants verified against MacOSX.sdk.

use std::collections::HashMap;
use std::ffi::c_void;
use std::fs;
use std::os::raw::c_int;
use std::os::unix::fs::MetadataExt;
use std::os::unix::io::RawFd;
use std::path::Path;

use crate::{CompactTerminal, Json, JsonParser};

const SOL_LOCAL: c_int = 0;
const LOCAL_PEERPID: c_int = 2;
const PROC_PIDTBSDINFO: c_int = 3;
const PROC_BSDINFO_SIZE: c_int = 136;
const PROC_BSDINFO_PPID_OFFSET: usize = 16;

extern "C" {
    fn getsockopt(
        socket: c_int,
        level: c_int,
        option_name: c_int,
        option_value: *mut c_void,
        option_len: *mut u32,
    ) -> c_int;
    fn proc_pidinfo(
        pid: c_int,
        flavor: c_int,
        arg: u64,
        buffer: *mut c_void,
        buffersize: c_int,
    ) -> c_int;
}

pub(crate) fn get_peer_pid(fd: RawFd) -> Option<i64> {
    let mut pid: i32 = 0;
    let mut len: u32 = std::mem::size_of::<i32>() as u32;
    let rc = unsafe {
        getsockopt(
            fd,
            SOL_LOCAL,
            LOCAL_PEERPID,
            (&mut pid as *mut i32) as *mut c_void,
            &mut len,
        )
    };
    if rc == 0 && pid > 0 {
        Some(pid as i64)
    } else {
        None
    }
}

fn get_parent_pid(pid: i64) -> Option<i64> {
    if pid <= 1 || pid > i32::MAX as i64 {
        return None;
    }
    let mut buf = [0u8; PROC_BSDINFO_SIZE as usize];
    let n = unsafe {
        proc_pidinfo(
            pid as c_int,
            PROC_PIDTBSDINFO,
            0,
            buf.as_mut_ptr() as *mut c_void,
            PROC_BSDINFO_SIZE,
        )
    };
    if n < (PROC_BSDINFO_PPID_OFFSET + 4) as c_int {
        return None;
    }
    let ppid = u32::from_ne_bytes([
        buf[PROC_BSDINFO_PPID_OFFSET],
        buf[PROC_BSDINFO_PPID_OFFSET + 1],
        buf[PROC_BSDINFO_PPID_OFFSET + 2],
        buf[PROC_BSDINFO_PPID_OFFSET + 3],
    ]) as i64;
    if ppid > 0 && ppid != pid {
        Some(ppid)
    } else {
        None
    }
}

pub(crate) fn rebuild_pid_index(
    terminals: &HashMap<String, CompactTerminal>,
    pid_index: &mut HashMap<i64, String>,
) {
    pid_index.clear();
    // Insert fg_pid first, then primary pid so primary terminal pid takes precedence.
    for t in terminals.values() {
        if t.state != "finished" {
            if let Some(fg) = t.fg_pid {
                pid_index.insert(fg, t.address.clone());
            }
        }
    }
    for t in terminals.values() {
        if t.state != "finished" {
            if let Some(p) = t.pid {
                pid_index.insert(p, t.address.clone());
            }
        }
    }
}

pub(crate) fn find_kernel_terminal_indexed(
    peer_pid: i64,
    pid_index: &HashMap<i64, String>,
) -> Option<String> {
    let mut cur = peer_pid;
    for _ in 0..20 {
        if let Some(addr) = pid_index.get(&cur) {
            return Some(addr.clone());
        }
        match get_parent_pid(cur) {
            Some(ppid) if ppid > 1 => cur = ppid,
            _ => break,
        }
    }
    None
}

pub(crate) fn read_meta_parent_cached(
    run_id: &str,
    meta_path: &Path,
    cache: &mut HashMap<String, (i64, u64, Option<String>)>,
) -> Result<Option<String>, String> {
    let md = fs::metadata(meta_path)
        .map_err(|_| format!("Unknown run #{run_id} (missing meta.json)"))?;
    let key_mtime = md.mtime();
    let key_len = md.len();
    if let Some((m, l, parent)) = cache.get(run_id) {
        if *m == key_mtime && *l == key_len {
            return Ok(parent.clone());
        }
    }
    let parent = fs::read_to_string(meta_path)
        .ok()
        .and_then(|raw| JsonParser::parse(&raw).ok())
        .and_then(|m| m.get("parent").and_then(Json::as_str).map(String::from));
    if cache.len() >= 128 && !cache.contains_key(run_id) {
        cache.clear();
    }
    cache.insert(run_id.to_string(), (key_mtime, key_len, parent.clone()));
    Ok(parent)
}

pub(crate) struct AuthorizedReport {
    pub(crate) run_id: String,
    pub(crate) from: String,
    pub(crate) kind: &'static str,
    pub(crate) tags: Vec<String>,
    pub(crate) auth_verified: bool,
}

pub(crate) fn build_report_payloads(
    run_id: &str,
    from: &str,
    kind: &str,
    summary: &str,
    slice: Option<&str>,
    tags: &[String],
    req_id: Option<&str>,
    ts: &str,
    auth_verified: bool,
) -> (Json, Json) {
    let mut fields = vec![
        ("ts", Json::Str(ts.into())),
        ("from", Json::Str(from.into())),
        ("to", Json::Str("board".into())),
        ("kind", Json::Str(kind.into())),
        ("summary", Json::Str(summary.into())),
    ];
    if let Some(s) = slice.filter(|s| !s.is_empty()) {
        fields.push(("slice", Json::Str(s.into())));
    }
    if !tags.is_empty() {
        fields.push((
            "tags",
            Json::Arr(tags.iter().map(|t| Json::Str(t.clone())).collect()),
        ));
    }
    if let Some(rid_key) = req_id {
        fields.push(("requestId", Json::Str(rid_key.into())));
    }
    let ev = Json::obj(fields);
    let mut out_fields = vec![
        ("runId", Json::Str(run_id.into())),
        ("ts", Json::Str(ts.into())),
        ("from", Json::Str(from.into())),
        ("kind", Json::Str(kind.into())),
        (
            "slice",
            slice
                .filter(|s| !s.is_empty())
                .map(|s| Json::Str(s.into()))
                .unwrap_or(Json::Null),
        ),
        ("summary", Json::Str(summary.into())),
        ("recorded", Json::Bool(true)),
        ("interrupts", Json::Int(0)),
        ("authVerified", Json::Bool(auth_verified)),
        ("event", ev.clone()),
    ];
    if !tags.is_empty() {
        out_fields.push((
            "tags",
            Json::Arr(tags.iter().map(|t| Json::Str(t.clone())).collect()),
        ));
    }
    (ev, Json::obj(out_fields))
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn authorize_report(
    params: &Json,
    fd: RawFd,
    require_auth: bool,
    hc_live: bool,
    runs_dir: &Path,
    terminals: &HashMap<String, CompactTerminal>,
    pid_index: &mut HashMap<i64, String>,
    pid_index_dirty: &mut bool,
    meta_parent_cache: &mut HashMap<String, (i64, u64, Option<String>)>,
    is_valid_run_id: fn(&str) -> bool,
) -> Result<AuthorizedReport, String> {
    let claimed = params
        .get("callerTerminal")
        .and_then(Json::as_str)
        .filter(|s| !s.is_empty());

    if require_auth && !hc_live {
        return Err("FALLBACK_AUTH: hc mirror not connected".into());
    }

    let mut kernel_verified = false;
    let self_term_addr: Option<String> = if hc_live {
        if *pid_index_dirty {
            rebuild_pid_index(terminals, pid_index);
            *pid_index_dirty = false;
        }
        let kernel_addr = get_peer_pid(fd).and_then(|p| find_kernel_terminal_indexed(p, pid_index));
        match (kernel_addr, claimed) {
            (Some(k_addr), Some(c_addr)) if k_addr != c_addr => {
                return Err(format!(
                    "Terminal identity mismatch: process belongs to {k_addr}, not {c_addr}"
                ));
            }
            (Some(k_addr), _) => {
                kernel_verified = true;
                Some(k_addr)
            }
            (None, Some(_)) => {
                // Kernel ancestry could not verify the claimed terminal (e.g., reparented to PID 1).
                // Never trust self-claimed HC_TERMINAL_ID as authVerified=true in broker fast-path.
                return Err(
                    "FALLBACK_AUTH: kernel peer PID not matched to claimed hc terminal".into(),
                );
            }
            (None, None) => None,
        }
    } else {
        None
    };

    let mut run_id_owned = params
        .get("runId")
        .and_then(Json::as_str)
        .filter(|s| !s.is_empty())
        .map(String::from);
    if run_id_owned.is_none() {
        if let Some(ref self_addr) = self_term_addr {
            if let Some(t) = terminals.get(self_addr) {
                if let Some(tr) = t.label("hc.team.run").filter(|s| is_valid_run_id(s)) {
                    run_id_owned = Some(tr.to_string());
                } else {
                    let mut owned: Vec<String> = Vec::new();
                    for other in terminals.values() {
                        if other.label("hc.team.parent") == Some(self_addr.as_str()) {
                            if let Some(r) = other.label("hc.team.run") {
                                if is_valid_run_id(r) && !owned.iter().any(|x| x == r) {
                                    owned.push(r.to_string());
                                }
                            }
                        }
                    }
                    if owned.len() == 1 {
                        run_id_owned = Some(owned.remove(0));
                    } else if owned.len() > 1 {
                        return Err(format!(
                            "Multiple live runs for parent ({}); pass --run <runId>",
                            owned.join(", ")
                        ));
                    }
                }
            }
        }
    }
    let run_id = run_id_owned.ok_or("runId required")?;
    if !is_valid_run_id(&run_id) {
        return Err("invalid runId".into());
    }
    let meta_path = runs_dir.join(&run_id).join("meta.json");
    let meta_parent = read_meta_parent_cached(&run_id, &meta_path, meta_parent_cache)?;

    let requested_from = params
        .get("from")
        .and_then(Json::as_str)
        .filter(|s| !s.is_empty());

    let effective_from: String = if let Some(ref self_addr) = self_term_addr {
        let Some(self_t) = terminals.get(self_addr) else {
            return Err(format!("FALLBACK_AUTH: terminal {self_addr} vanished"));
        };
        let run_parent = meta_parent.or_else(|| {
            terminals
                .values()
                .find(|t| t.label("hc.team.run") == Some(run_id.as_str()))
                .and_then(|t| t.label("hc.team.parent").map(String::from))
        });
        let role = self_t.label("hc.team.role");
        let term_run = self_t.label("hc.team.run");
        match role {
            None => {
                if let Some(tr) = term_run {
                    if run_parent.as_deref() != Some(self_addr.as_str()) {
                        return Err(format!(
                            "Terminal {self_addr} has no active role in run {tr}"
                        ));
                    }
                }
            }
            Some(r) => {
                if term_run != Some(run_id.as_str()) {
                    if run_parent.as_deref() != Some(self_addr.as_str()) {
                        return Err("Role belongs to a different run".into());
                    }
                } else if let Some(f) = requested_from {
                    if f != r {
                        return Err(format!("Role {r} cannot act as {f} in run {run_id}"));
                    }
                }
            }
        }
        let self_is_role = term_run == Some(run_id.as_str()) && role.is_some();
        let self_is_parent = run_parent.as_deref() == Some(self_addr.as_str());
        if let Some(f) = requested_from {
            f.to_string()
        } else if self_is_role {
            role.unwrap().to_string()
        } else if self_is_parent {
            "parent".to_string()
        } else {
            "parent".to_string()
        }
    } else {
        // Peer PID is not inside any known hc terminal (e.g. standalone shell or reparented child).
        // When the run has an active parent terminal or strict auth is requested, refuse unverified
        // `from=parent` spoofing in the broker fast-path.
        if (require_auth || (hc_live && meta_parent.is_some()))
            && requested_from == Some("parent")
        {
            return Err(
                "FALLBACK_AUTH: unverified peer cannot report as parent".into(),
            );
        }
        requested_from.unwrap_or("worker").to_string()
    };

    let kind = match params
        .get("kind")
        .and_then(Json::as_str)
        .filter(|s| !s.is_empty())
    {
        None | Some("report") => "report",
        Some("user-reject") => "user-reject",
        Some(other) => return Err(format!("Invalid report kind: {other}")),
    };
    let mut tags: Vec<String> = Vec::new();
    if let Some(arr) = params.get("tags").and_then(Json::as_arr) {
        for item in arr {
            if let Some(s) = item.as_str() {
                let t = s.trim();
                if !t.is_empty() && !tags.iter().any(|x| x == t) {
                    tags.push(t.to_string());
                }
            }
        }
    }

    Ok(AuthorizedReport {
        run_id,
        from: effective_from,
        kind,
        tags,
        auth_verified: kernel_verified,
    })
}
