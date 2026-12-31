use std::io::Write;
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};

use super::{Acp, Set, Want, handshake};
#[cfg(unix)]
use crate::engine::Engine;
use crate::{App, B};

#[derive(Clone, Default)]
struct Sink(Arc<Mutex<Vec<u8>>>);

impl Write for Sink {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.0.lock().expect("sink lock").extend_from_slice(b);
        Ok(b.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Sink {
    fn sent(&self) -> Vec<Value> {
        String::from_utf8_lossy(&self.0.lock().expect("sink lock"))
            .lines()
            .map(|l| serde_json::from_str(l).expect("noname writes JSON lines"))
            .collect()
    }

    fn methods(&self) -> Vec<String> {
        self.sent()
            .iter()
            .filter_map(|v| v["method"].as_str().map(String::from))
            .collect()
    }
}

fn agent(prepare: impl FnOnce(&mut Acp)) -> (App, Sink) {
    let s = Sink::default();
    let mut e = Acp::new("gemini", vec![]);
    e.out = Some(Box::new(s.clone()));
    e.cfg = "/nonexistent/noname-rules".into();
    e.call(Want::Init, "initialize", handshake());
    prepare(&mut e);
    let mut a = App::with_engine(Box::new(e)).expect("app");
    a.inp = "hi".into();
    a.submit();
    (a, s)
}

fn session(models: &[&str], current: &str) -> Value {
    let options: Vec<Value> = models.iter().map(|m| json!({"value": m})).collect();
    json!({"sessionId": "s1", "configOptions": [
        {"id": "model", "category": "model", "currentValue": current, "options": options},
    ]})
}

fn said(a: &App) -> String {
    a.bs.iter()
        .filter_map(|b| match b {
            B::T(t) | B::Sys(t) => Some(t.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn start(a: &mut App, result: Value) {
    a.feed(json!({"id": 1, "result": {"agentCapabilities": {}}}));
    a.feed(json!({"id": 2, "result": result}));
}

#[test]
fn a_picked_model_is_set_before_the_message_goes_out() {
    let (mut a, s) = agent(|e| e.choices.choose(Set::Model, "m2"));
    start(&mut a, session(&["m1", "m2"], "m1"));
    assert_eq!(
        s.methods(),
        ["initialize", "session/new", "session/set_config_option"]
    );
    a.feed(json!({"id": 3, "result": {}}));
    assert_eq!(
        s.methods().last().map(String::as_str),
        Some("session/prompt")
    );
    assert_eq!(a.mname, "m2");
}

#[test]
fn a_model_the_agent_rejects_fails_the_turn_and_sends_nothing() {
    let (mut a, s) = agent(|e| e.choices.choose(Set::Model, "nope"));
    start(&mut a, session(&["m1"], "m1"));
    a.feed(json!({"id": 3, "error": {"message": "model not found"}}));
    assert!(!a.busy);
    assert!(!s.methods().iter().any(|m| m == "session/prompt"));
    assert!(said(&a).contains("could not switch to nope: model not found"));
}

#[test]
fn model_switches_in_the_running_session() {
    let (mut a, s) = agent(|_| {});
    start(&mut a, session(&["list-m1", "list-m2"], "list-m1"));
    a.feed(json!({"id": 3, "result": {"stopReason": "end_turn"}}));
    a.cmd("model list-m2");
    a.inp = "again".into();
    a.submit();
    let last = s.sent().pop().unwrap_or_default();
    assert_eq!(last["params"]["value"], "list-m2");
}

#[test]
fn an_agent_without_models_has_no_model_command() {
    let (mut a, _) = agent(|_| {});
    start(&mut a, json!({"sessionId": "s1"}));
    let e = a.en.as_mut().expect("engine");
    assert!(matches!(
        e.command("model", "x"),
        crate::engine::Reply::Unknown
    ));
}

#[test]
fn resume_is_gone_once_the_agent_cannot_list_sessions() {
    let (mut a, _) = agent(|_| {});
    let lists = |a: &App| a.en.as_ref().is_some_and(|e| e.lists_sessions());
    assert!(lists(&a));
    start(&mut a, json!({"sessionId": "s1"}));
    assert!(!lists(&a));
    let (mut a, _) = agent(|_| {});
    a.feed(json!({"id": 1, "result": {"agentCapabilities":
        {"loadSession": true, "sessionCapabilities": {"list": {}}}}}));
    assert!(lists(&a));
}

#[test]
fn a_named_tool_shows_its_name_and_what_it_works_on() {
    let (mut a, _) = agent(|_| {});
    start(&mut a, json!({"sessionId": "s1"}));
    let cwd = std::env::current_dir().expect("cwd");
    let update = |a: &mut App, u: Value| {
        a.feed(json!({"method": "session/update", "params": {"sessionId": "s1", "update": u}}));
    };
    update(
        &mut a,
        json!({"sessionUpdate": "tool_call", "toolCallId": "c", "name": "shell", "title": "shell",
            "kind": "execute", "locations": [{"path": cwd}], "rawInput": {}}),
    );
    update(
        &mut a,
        json!({"sessionUpdate": "tool_call_update", "toolCallId": "c", "title": "ls -l",
            "rawInput": {"command": "ls -l"}}),
    );
    let call = a.bs.iter().find_map(|b| match b {
        B::Tl(t) => Some((t.nm.clone(), t.a.clone())),
        _ => None,
    });
    assert_eq!(call, Some(("shell".into(), "ls -l".into())));
    a.feed(
        json!({"id": 9, "method": "session/request_permission", "params": {"sessionId": "s1",
            "toolCall": {"toolCallId": "e", "name": "edit", "title": "note.txt", "kind": "edit",
                "locations": [{"path": "note.txt"}]},
            "options": [{"optionId": "once", "kind": "allow_once"}]}}),
    );
    let asked = a.bs.iter().find_map(|b| match b {
        B::Ask(q) => Some(q.cmd.clone()),
        _ => None,
    });
    assert_eq!(asked.as_deref(), Some("edit  note.txt"));
}

#[cfg(unix)]
#[test]
fn a_second_process_of_the_agent_lists_the_sessions_of_the_folder() {
    let cwd = std::env::current_dir().expect("cwd");
    let script = format!(
        "read a; echo '{}'; read b; echo '{}'",
        json!({"id": 1, "result": {"agentCapabilities":
            {"loadSession": true, "sessionCapabilities": {"list": {}}}}}),
        json!({"id": 2, "result": {"sessions": [
            {"sessionId": "old", "cwd": cwd, "title": "Earlier"},
            {"sessionId": "now", "cwd": cwd, "title": "This one"},
        ]}}),
    );
    let mut e = Acp::new("gemini", vec![]);
    e.cmd = vec!["sh".into(), "-c".into(), script];
    e.sid = Some("now".into());
    let rows = e.sessions().expect("listable")().expect("listed");
    assert_eq!(rows, [("old".into(), "Earlier".into(), String::new())]);
}
