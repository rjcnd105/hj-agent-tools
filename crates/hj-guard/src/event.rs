use crate::json_mini::{parse_top_array, parse_top_object};
use crate::Mode;

pub(crate) struct HookEvent {
    pub(crate) command: String,
    pub(crate) arg_cwd: Option<String>,
    pub(crate) top_cwd: Option<String>,
    pub(crate) workspace_paths: Vec<String>,
}

fn may_contain_danger_raw(s: &str) -> bool {
    s.contains("push")
        || s.contains("alias.")
        || s.contains("eval")
        || s.contains("xargs")
        || s.contains("pu\"")
        || s.contains("pu'")
        || s.contains("pu\\")
        || s.contains("pus\"")
        || s.contains("pus'")
        || s.contains("pus\\")
}

pub(crate) fn parse_event(
    mode: Mode,
    input: &str,
    cd_only: bool,
) -> Result<Option<HookEvent>, String> {
    match mode {
        Mode::Antigravity => parse_agy_event(input),
        Mode::Claude => parse_claude_event(input, cd_only),
    }
}

fn parse_agy_event(input: &str) -> Result<Option<HookEvent>, String> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err("Antigravity 입력이 비어 있어 안전을 위해 확인이 필요합니다.".into());
    }
    let Some(root) = parse_top_object(trimmed) else {
        return Err("Antigravity 이벤트 JSON을 검증할 수 없어 확인이 필요합니다.".into());
    };

    let top_cwd = root
        .get_str("cwd")
        .filter(|s| !s.is_empty())
        .map(String::from);

    let mut workspace_paths = Vec::new();
    if let Some(ws_raw) = root.get_raw("workspacePaths") {
        if let Some(items) = parse_top_array(ws_raw) {
            for item in items {
                // Parse string element using a wrapper object so json_mini unescapes it cleanly.
                let wrapped = format!("{{\"v\":{item}}}");
                if let Some(obj) = parse_top_object(&wrapped) {
                    if let Some(s) = obj.get_str("v").filter(|s| !s.is_empty()) {
                        workspace_paths.push(s.to_string());
                    }
                }
            }
        }
    }

    let tool_call_raw = root.get_raw("toolCall");
    let tool_call = tool_call_raw.and_then(parse_top_object);
    let tool_name = tool_call
        .as_ref()
        .and_then(|tc| tc.get_str("name"))
        .unwrap_or("");
    let args_obj = tool_call
        .as_ref()
        .and_then(|tc| tc.get_raw("args"))
        .and_then(parse_top_object);

    if let Some(args) = &args_obj {
        if let Some(cmd_raw) = args.get_raw("CommandLine") {
            let Some(cmd) = args.get_str("CommandLine") else {
                // CommandLine exists but is not a JSON string (e.g. array/null/number)
                if cmd_raw == "null" {
                    return handle_empty_agy_cmd(tool_name, trimmed);
                }
                return Err(
                    "Antigravity CommandLine이 문자열이 아니어서 안전을 위해 확인이 필요합니다."
                        .into(),
                );
            };
            if cmd.is_empty() {
                return handle_empty_agy_cmd(tool_name, trimmed);
            }
            let arg_cwd = args
                .get_str("Cwd")
                .filter(|s| !s.is_empty())
                .map(String::from);
            return Ok(Some(HookEvent {
                command: cmd.to_string(),
                arg_cwd,
                top_cwd,
                workspace_paths,
            }));
        }
    }

    handle_empty_agy_cmd(tool_name, trimmed)
}

fn handle_empty_agy_cmd(tool_name: &str, raw: &str) -> Result<Option<HookEvent>, String> {
    if tool_name == "run_command" || tool_name.is_empty() {
        return Err(
            "Antigravity 명령 스키마(CommandLine)를 확인할 수 없어 안전을 위해 확인이 필요합니다."
                .into(),
        );
    }
    if may_contain_danger_raw(raw) {
        return Err(
            "Antigravity 명령 스키마(CommandLine)를 확인할 수 없어 안전을 위해 확인이 필요합니다."
                .into(),
        );
    }
    Ok(None)
}

fn parse_claude_event(input: &str, cd_only: bool) -> Result<Option<HookEvent>, String> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let Some(root) = parse_top_object(trimmed) else {
        if !cd_only && may_contain_danger_raw(trimmed) {
            return Err("명령 JSON 스키마를 검증할 수 없어 안전을 위해 확인이 필요합니다.".into());
        }
        return Ok(None);
    };

    let top_cwd = root
        .get_str("cwd")
        .filter(|s| !s.is_empty())
        .map(String::from);

    let Some(ti_raw) = root.get_raw("tool_input") else {
        if !cd_only && may_contain_danger_raw(trimmed) {
            return Err("명령 JSON 스키마를 확인할 수 없어 안전을 위해 확인이 필요합니다.".into());
        }
        return Ok(None);
    };
    let Some(ti) = parse_top_object(ti_raw) else {
        if !cd_only && may_contain_danger_raw(trimmed) {
            return Err("명령 JSON 스키마를 확인할 수 없어 안전을 위해 확인이 필요합니다.".into());
        }
        return Ok(None);
    };
    let Some(cmd_raw) = ti.get_raw("command") else {
        if !cd_only && may_contain_danger_raw(trimmed) {
            return Err("명령 JSON 스키마를 확인할 수 없어 안전을 위해 확인이 필요합니다.".into());
        }
        return Ok(None);
    };
    let Some(cmd) = ti.get_str("command") else {
        if cmd_raw == "null" {
            return Ok(None);
        }
        if !cd_only {
            return Err("명령 필드가 문자열이 아니어서 안전을 위해 확인이 필요합니다.".into());
        }
        return Ok(None);
    };
    if cmd.is_empty() {
        return Ok(None);
    }
    Ok(Some(HookEvent {
        command: cmd.to_string(),
        arg_cwd: None,
        top_cwd,
        workspace_paths: Vec::new(),
    }))
}
