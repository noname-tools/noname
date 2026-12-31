use std::io::Write;
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};

use super::super::Want;
use super::*;
use crate::engine::{Engine, Prompt};
use crate::mcp::Row;
use crate::mcp::fake::hub;
use crate::scratch::Scratch;

/// Collects what noname writes to the agent.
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

/// An engine with servers of its own and a project server `p`, asked to initialize (request 1).
fn agent() -> (Acp, Sink, Scratch) {
    let dir = Scratch::new("mcpacp");
    let project = json!({"mcpServers": {"p": {"command": "no-such-program-for-noname"}}});
    std::fs::write(dir.join(".mcp.json"), project.to_string()).unwrap();
    let s = Sink::default();
    let mut e = Acp::new("opencode", vec![]);
    e.servers.hub = hub(
        dir.path(),
        json!({
            "a": {"command": "no-such-program-for-noname"},
            "h": {"url": "http://h/mcp"},
        }),
    );
    e.out = Some(Box::new(s.clone()));
    e.call(Want::Init, "initialize", json!({}));
    (e, s, dir)
}

fn initialized(e: &mut Acp, http: bool) -> Vec<Ev> {
    e.ingest(
        json!({"jsonrpc": "2.0", "id": 1, "result": {"protocolVersion": 1,
        "agentCapabilities": {"mcpCapabilities": {"http": http}}}}),
    )
}

fn say(e: &mut Acp) {
    let p = Prompt {
        text: "go",
        imgs: &[],
        mode: 0,
        t: 0,
        effort: "",
    };
    e.send(&p).unwrap();
}

fn asked(events: &[Ev]) -> Vec<&str> {
    events
        .iter()
        .filter_map(|e| match e {
            Ev::Ask(t) => Some(t.as_str()),
            _ => None,
        })
        .collect()
}

fn names(request: &Value) -> Vec<&str> {
    let servers = request["params"]["mcpServers"].as_array().unwrap();
    servers.iter().filter_map(|s| s["name"].as_str()).collect()
}

#[test]
fn the_session_opens_after_the_question_with_the_servers_the_agent_can_take() {
    for (http, answer, passed) in [
        (true, 'y', vec!["a", "h", "p"]),
        (false, 'y', vec!["a", "p"]),
        (true, 'n', vec!["a", "h"]),
    ] {
        let (mut e, s, _dir) = agent();
        say(&mut e);
        let out = initialized(&mut e, http);
        assert_eq!(asked(&out).len(), 1);
        assert!(asked(&out)[0].starts_with("start the MCP server p of .mcp.json: "));
        assert_eq!(s.methods(), ["initialize"]);
        say(&mut e);
        assert_eq!(s.methods(), ["initialize"]);
        assert!(e.answer(answer).is_empty());
        assert_eq!(s.methods(), ["initialize", "session/new"]);
        assert_eq!(names(&s.sent()[1]), passed, "{http} {answer}");
        e.ingest(json!({"jsonrpc": "2.0", "id": 2, "result": {"sessionId": "s1"}}));
        assert_eq!(s.methods().last().unwrap(), "session/prompt");
    }
}

#[test]
fn a_loaded_session_gets_them_too_and_no_prompt_goes_out_before_the_answer() {
    let (mut e, s, _dir) = agent();
    e.sid = Some("old".into());
    say(&mut e);
    e.ingest(
        json!({"jsonrpc": "2.0", "id": 1, "result": {"protocolVersion": 1,
        "agentCapabilities": {"loadSession": true}}}),
    );
    say(&mut e);
    assert_eq!(s.methods(), ["initialize"]);
    e.answer('y');
    assert_eq!(s.methods(), ["initialize", "session/load"]);
    assert_eq!(names(&s.sent()[1]), ["a", "p"]);
}

#[test]
fn stopping_at_the_question_leaves_it_unanswered() {
    let (mut e, s, _dir) = agent();
    say(&mut e);
    initialized(&mut e, true);
    assert!(e.stop());
    assert!(!e.servers.holding() && e.out.is_none());
    assert!(e.answer('y').is_empty());
    assert_eq!(e.servers.hub.unasked(), ["p"]);
    assert_eq!(s.methods(), ["initialize"]);
}

#[test]
fn the_panel_says_what_is_passed_on_and_asks_and_switches() {
    let (mut e, s, _dir) = agent();
    assert!(e.lists_mcp());
    e.out = None;
    let states = |out: Vec<Ev>| -> Vec<String> {
        let rows = out.into_iter().rev().find_map(|x| match x {
            Ev::Mcp(Ok(rows)) => Some(rows),
            _ => None,
        });
        rows.unwrap().into_iter().map(|r| r.state).collect()
    };
    assert_eq!(e.mcp(None), None);
    assert_eq!(
        states(e.poll()),
        [
            "passed on",
            "passed on if the agent takes http",
            "not allowed yet"
        ]
    );
    assert_eq!(e.mcp(Some(("p", false))), None);
    let out = e.poll();
    assert_eq!(asked(&out).len(), 1);
    assert!(e.answer('y').is_empty());
    assert_eq!(
        e.mcp(Some(("p", false))).unwrap(),
        "p connects when the agent opens a session"
    );
    assert_eq!(
        e.mcp(Some(("a", true))).unwrap(),
        "disabled  a  ·  from the next session"
    );
    assert_eq!(
        states(e.poll()),
        ["disabled", "passed on if the agent takes http", "passed on"]
    );
    assert_eq!(s.methods(), ["initialize"]);
}

#[test]
fn a_question_of_the_panel_is_taken_back_by_the_next_message() {
    let (mut e, s, _dir) = agent();
    e.out = None;
    e.mcp(None);
    e.mcp(Some(("p", false)));
    assert_eq!(asked(&e.poll()).len(), 1);
    e.out = Some(Box::new(s.clone()));
    say(&mut e);
    assert!(e.poll().iter().any(|x| matches!(x, Ev::Withdraw)));
    assert!(e.answer('y').is_empty());
    assert_eq!(e.servers.hub.unasked(), ["p"]);
    assert_eq!(s.methods(), ["initialize"]);
}

#[test]
fn a_branch_keeps_the_servers_and_a_side_question_gets_none() {
    let (mut e, s, _dir) = agent();
    say(&mut e);
    e.ingest(
        json!({"jsonrpc": "2.0", "id": 1, "result": {"protocolVersion": 1,
        "agentCapabilities": {"mcpCapabilities": {"http": true},
            "sessionCapabilities": {"fork": {}}}}}),
    );
    e.answer('n');
    e.ingest(
        json!({"jsonrpc": "2.0", "id": 2, "result": {"sessionId": "s1",
        "modes": {"availableModes": [{"id": "plan"}]}}}),
    );
    e.branch("").expect("the session can be copied");
    e.btw("why", "").expect("asked");
    let forks: Vec<Value> = s
        .sent()
        .into_iter()
        .filter(|v| v["method"] == "session/fork")
        .collect();
    assert_eq!(forks.len(), 2);
    assert_eq!(names(&forks[0]), ["a", "h"]);
    assert!(names(&forks[1]).is_empty());
    let rows = e.mcp_servers().expect("acp lists them");
    assert!(rows().is_ok());
}

#[test]
fn servers_are_kept_from_an_agent_that_would_not_ask_before_their_tools() {
    let (mut e, s, _dir) = agent();
    e.withhold_mcp(Some("it has no way to".into()));
    say(&mut e);
    let out = initialized(&mut e, true);
    assert_eq!(asked(&out).len(), 0);
    assert_eq!(s.methods(), ["initialize", "session/new"]);
    assert!(names(&s.sent()[1]).is_empty());
    assert!(e.servers.names().is_empty());
    let line = "your MCP servers are not passed to opencode, which would not ask before their tools: it has no way to";
    let said = |out: &[Ev]| {
        let is = |ev: &&Ev| matches!(ev, Ev::Sys(t) if t == line);
        out.iter().filter(is).count()
    };
    let mut all = out;
    all.extend(e.notes());
    assert_eq!(said(&all), 1);
    e.reset();
    assert!(e.ask_servers().is_none());
    assert_eq!(said(&e.notes()), 0);

    assert_eq!(e.mcp_panel(None), None);
    let rows = e.notes().into_iter().find_map(|ev| match ev {
        Ev::Mcp(Ok(rows)) => Some(rows),
        _ => None,
    });
    let states: Vec<String> = rows.unwrap().into_iter().map(|r| r.state).collect();
    assert!(
        !states.iter().any(|s| s.starts_with("passed on")),
        "{states:?}"
    );

    let row = |state: &str| Row {
        name: "a".into(),
        state: state.into(),
        log: vec![],
    };
    let kept = shown(vec![row("passed on"), row("disabled")], true);
    let states: Vec<&str> = kept.iter().map(|r| &*r.state).collect();
    assert_eq!(states, ["not passed on  ·  it would not ask", "disabled"]);

    e.withhold_mcp(None);
    assert!(!e.servers.names().is_empty());
}
