use super::Terminal;
use crate::run::{Cmd, Lines, Runner};
use anyhow::{Context, Result};
use serde::Deserialize;
use serde_json::Value;
use std::collections::BTreeMap;

pub fn events_cmd() -> Cmd {
    Cmd::new("hc").args(["events", "--json"])
}

pub fn events(runner: &dyn Runner) -> Result<Lines> {
    runner.lines(&events_cmd())
}

#[derive(Debug, PartialEq, Eq, Deserialize)]
pub struct AgentStatus {
    app: Option<String>,
    state: String,
}

/// `hc events` first sends a full snapshot and then JSON-RPC notifications.
#[derive(Debug, PartialEq, Eq)]
pub enum Event {
    Initial(Vec<Terminal>),
    Created(Terminal),
    Status(String, Option<AgentStatus>),
    Labels(String, BTreeMap<String, String>),
    Turn(String, u64),
    State(String, &'static str),
    Remove(String),
}

fn event_terminal(mut value: Value) -> Option<Terminal> {
    // Decode the optional status independently so a newer status payload cannot drop the terminal.
    let status = value.as_object_mut()?.remove("status");
    let mut terminal: Terminal = serde_json::from_value(value).ok()?;
    match status {
        Some(Value::String(state)) => terminal.status = Some(state),
        Some(status) => {
            if let Ok(AgentStatus { app, state }) = serde_json::from_value(status) {
                terminal.agent = app.or(terminal.agent);
                terminal.status = Some(state);
            }
        }
        None => {}
    }
    terminal.place = terminal.labels.get("where").cloned().or(terminal.place);
    Some(terminal)
}

/// Only malformed JSON is an error. Well-formed events may use newer wire shapes than this client.
pub fn parse_event(line: &str) -> Result<Option<Event>> {
    let mut record: Value = serde_json::from_str(line).context("hc events --json")?;
    if let Some(Value::Array(terminals)) = record.get_mut("terminals").map(Value::take) {
        let terminals =
            terminals.into_iter().filter_map(event_terminal).filter(|terminal| terminal.state != "finished" && !terminal.address.contains('/')).collect();
        return Ok(Some(Event::Initial(terminals)));
    }
    Ok(notification(&record))
}

fn notification(record: &Value) -> Option<Event> {
    if record.get("method")?.as_str()? != "event" {
        return None;
    }
    let params = record.get("params")?.as_object()?;
    let address = params.get("terminal")?.as_str()?;
    if address.contains('/') || params.get("machine").is_some_and(|machine| !machine.is_null()) {
        return None;
    }
    let data = || params.get("data");
    let event = match params.get("type")?.as_str()? {
        "created" => {
            let terminal = event_terminal(data()?.clone())?;
            (terminal.address == address).then_some(Event::Created(terminal))?
        }
        "status" => Event::Status(address.to_owned(), serde_json::from_value(data()?.get("status")?.clone()).ok()?),
        "labels" => Event::Labels(address.to_owned(), serde_json::from_value(data()?.get("labels")?.clone()).ok()?),
        "turn" => Event::Turn(address.to_owned(), data()?.get("turn")?.as_u64()?),
        "lost" => Event::State(address.to_owned(), "lost"),
        "restarted" => Event::State(address.to_owned(), "live"),
        "finished" | "removed" => Event::Remove(address.to_owned()),
        _ => return None,
    };
    Some(event)
}

impl Event {
    /// Merges one fact; true when it may also have changed the Herdr layout.
    pub fn apply(self, terminals: &mut Vec<Terminal>) -> bool {
        let by_address = |address: &str| terminals.iter().position(|terminal| terminal.address == address);
        match self {
            Self::Initial(list) => {
                *terminals = list;
                true
            }
            Self::Created(terminal) => {
                if let Some(index) = by_address(&terminal.address) {
                    terminals[index] = terminal;
                } else {
                    terminals.push(terminal);
                }
                true
            }
            Self::Status(address, status) => {
                if let Some(index) = by_address(&address) {
                    let terminal = &mut terminals[index];
                    if let Some(status) = status {
                        if let Some(app) = status.app {
                            terminal.agent = Some(app);
                        }
                        terminal.status = Some(status.state);
                    } else {
                        terminal.status = None;
                    }
                }
                false
            }
            Self::Labels(address, labels) => {
                let Some(index) = by_address(&address) else { return false };
                let terminal = &mut terminals[index];
                let layout_changed = ["herdr.space", "herdr.tab"].into_iter().any(|key| terminal.labels.get(key) != labels.get(key));
                terminal.place = labels.get("where").cloned();
                terminal.labels = labels;
                layout_changed
            }
            Self::Turn(address, turn) => {
                if let Some(index) = by_address(&address) {
                    terminals[index].turn = Some(turn);
                }
                false
            }
            Self::State(address, state) => {
                if let Some(index) = by_address(&address) {
                    terminals[index].state = state.to_owned();
                    terminals[index].status = None;
                }
                true
            }
            Self::Remove(address) => {
                if let Some(index) = by_address(&address) {
                    terminals.remove(index);
                    return true;
                }
                false
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recorded_hc_events_add_update_and_remove_a_scratch_terminal() {
        // Captured from hc events --json on a scratch child, trimming unrelated fields and paths.
        let lines = [
            r#"{"channel":null,"seq":37200,"terminals":[{"address":"t2pm","state":"finished","status":null}]}"#,
            r#"{"jsonrpc":"2.0","method":"event","params":{"data":{"address":"t2px","argv":["sh","-c"],"cwd":"/scratch","labels":{},"name":"s63-status-osc","state":"live","status":null,"turn":0},"seq":37200,"terminal":"t2px","type":"created"}}"#,
            r#"{"jsonrpc":"2.0","method":"event","params":{"data":{"records":{},"reported":true,"status":{"app":"s63-probe","state":"working"},"status_ms":1796279493726},"seq":37211,"terminal":"t2px","type":"status"}}"#,
            r#"{"jsonrpc":"2.0","method":"event","params":{"data":{"records":{},"reported":true,"status":{"app":"s63-probe","state":"blocked"},"status_ms":1796279494740},"seq":37216,"terminal":"t2px","type":"status"}}"#,
            r#"{"jsonrpc":"2.0","method":"event","params":{"data":{"exit_code":0,"finished_ms":1796279495750,"reason":"exited","signal":null},"seq":37220,"terminal":"t2px","type":"finished"}}"#,
        ];
        let mut terminals = Vec::new();
        for (line, expected) in lines.iter().zip([None, Some(None), Some(Some("working")), Some(Some("blocked")), None]) {
            parse_event(line).unwrap().unwrap().apply(&mut terminals);
            assert_eq!(terminals.first().map(|terminal| terminal.status.as_deref()), expected);
        }
        assert!(parse_event(r#"{"method":"event","params":{"type":"keep","terminal":"t2px","data":{"keep":true}}}"#).unwrap().is_none());
    }

    #[test]
    fn new_wire_shapes_do_not_interrupt_local_terminal_events() {
        let initial = r#"{"terminals":[{"address":"t1","state":"live","status":["new-shape"],"labels":{"where":"scratch"}},null,{"address":"t2","state":"live","status":{"app":"pi","state":"blocked"}},{"address":"other/t3","state":"live"},{"address":"t4","state":"finished"}]}"#;
        let mut terminals = Vec::new();
        parse_event(initial).unwrap().unwrap().apply(&mut terminals);
        assert_eq!(terminals.iter().map(|terminal| terminal.address.as_str()).collect::<Vec<_>>(), ["t1", "t2"]);
        assert_eq!(terminals[0].place.as_deref(), Some("scratch"));
        assert_eq!(terminals[0].status, None);
        assert_eq!(terminals[1].status.as_deref(), Some("blocked"));

        for line in [
            r#"{"method":"heartbeat","params":[1,2]}"#,
            r#"["valid","but not an event"]"#,
            r#"{"method":"event","params":{"space":{"name":"Desk"}}}"#,
            r#"{"method":"event","params":{"type":"server","terminal":{"address":"t2"}}}"#,
            r#"{"method":"event","params":{"type":"status","terminal":"t2","data":{"status":{"phase":1}}}}"#,
            r#"{"method":"event","params":{"type":"status","terminal":"t2","data":{}}}"#,
        ] {
            assert_eq!(parse_event(line).unwrap(), None, "{line}");
        }
        let created = r#"{"method":"event","params":{"type":"created","terminal":"t3","data":{"address":"t3","state":"live","status":{"phase":1}}}}"#;
        parse_event(created).unwrap().unwrap().apply(&mut terminals);
        assert_eq!(terminals[2].address, "t3");
        let status = r#"{"method":"event","params":{"type":"status","terminal":"t2","data":{"status":null}}}"#;
        parse_event(status).unwrap().unwrap().apply(&mut terminals);
        assert_eq!(terminals[1].status, None);
        assert!(parse_event("{truncated").is_err());
    }

    #[test]
    fn moving_between_tabs_in_one_space_refreshes_layout_but_task_labels_do_not() {
        let mut terminals = vec![serde_json::from_value(serde_json::json!({"address":"t1","labels":{"herdr.space":"s1","herdr.tab":"tab1"}})).unwrap()];
        let labels =
            |tab: &str| BTreeMap::from([("herdr.space".into(), "s1".into()), ("herdr.tab".into(), tab.into()), ("hj-desk.branch".into(), "main".into())]);
        assert!(!Event::Labels("t1".into(), labels("tab1")).apply(&mut terminals));
        assert!(Event::Labels("t1".into(), labels("tab2")).apply(&mut terminals));
    }

    #[test]
    fn initial_event_carries_full_agent_status_and_server_labels() {
        let initial = r#"{"channel":null,"seq":7,"terminals":[{"address":"t1","cwd":"/scratch","state":"live","status":{"app":"pi","state":"blocked"},"labels":{"where":"scratch"}},{"address":"t2","state":"live","status":null,"labels":{"hj.url":"http://localhost:4000"}}]}"#;
        let Some(Event::Initial(list)) = parse_event(initial).unwrap() else { panic!("not an initial snapshot") };
        assert_eq!(list[0].agent.as_deref(), Some("pi"));
        assert_eq!(list[0].status.as_deref(), Some("blocked"));
        assert_eq!(list[0].place.as_deref(), Some("scratch"));
        assert_eq!(list[1].urls(), ["http://localhost:4000"]);
    }
}
