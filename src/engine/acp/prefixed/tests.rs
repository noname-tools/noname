use std::io::Write;
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};

use super::*;
use crate::engine::{Engine, Ev};
use crate::scratch::Scratch;

const AUTO: usize = 3;
const DEFAULT: usize = 0;
const EDITS: usize = 1;
const PLAN: usize = 2;
const BYPASS: usize = 4;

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

/// What noname did about a permission request: the answer it gave at once, else its question and
/// the rules "always in this project" would write.
#[derive(Debug, PartialEq)]
enum Did {
    Answered(String),
    Asked(String, Vec<String>),
}

impl Did {
    fn asked(&self) -> bool {
        matches!(self, Did::Asked(..))
    }
}

fn ran() -> Did {
    Did::Answered("allow_once".into())
}

fn refused() -> Did {
    Did::Answered("reject_once".into())
}

/// An agent in permission mode `mode` with the rules `rules`, whose own MCP servers are `own`.
fn ask(mode: usize, rules: Value, own: Option<&[&str]>, call: Value) -> Did {
    let d = Scratch::new("acp-prefixed");
    let text = json!({ "permissions": rules }).to_string();
    std::fs::write(d.join("permissions.json"), text).expect("written");
    let s = Sink::default();
    let mut e = Acp::new("opencode", vec![]);
    e.out = Some(Box::new(s.clone()));
    e.cfg = d.path().to_path_buf();
    e.prompt = Some(1);
    e.set_mode(mode);
    e.names_mcp_by_server(own.map(|o| o.iter().map(|s| s.to_string()).collect()));
    let options = ["allow_once", "allow_always", "reject_once"]
        .map(|k| json!({"optionId": k, "name": k, "kind": k}));
    let events = e.ingest(
        json!({"jsonrpc": "2.0", "id": 7, "method": "session/request_permission", "params": {
            "sessionId": "s1", "toolCall": call, "options": options,
        }}),
    );
    let question = events.into_iter().find_map(|ev| match ev {
        Ev::Ask(t) => Some(Did::Asked(t, vec![])),
        Ev::AskRule(t, save) => Some(Did::Asked(t, save)),
        _ => None,
    });
    question.unwrap_or_else(|| {
        let sent = String::from_utf8_lossy(&s.0.lock().expect("sink lock")).to_string();
        let answer: Value = serde_json::from_str(sent.trim()).expect("one answer");
        Did::Answered(sv(&answer["result"]["outcome"], "optionId"))
    })
}

/// A tool call as opencode 2 asks about it.
fn call(name: &str) -> Value {
    json!({"toolCallId": "c", "name": name, "title": name, "kind": "other", "rawInput": {"x": 1}})
}

const FAKE: Option<&[&str]> = Some(&["fake"]);

#[test]
fn a_tool_of_a_known_server_has_its_noname_name_and_follows_the_modes() {
    let asked = Did::Asked(
        "mcp__fake__secret_word  {\"x\":1}".into(),
        vec!["mcp__fake__secret_word".into()],
    );
    for mode in [DEFAULT, EDITS] {
        assert_eq!(ask(mode, json!({}), FAKE, call("fake_secret_word")), asked);
    }
    assert!(ask(PLAN, json!({}), FAKE, call("fake_secret_word")).asked());
    for mode in [AUTO, BYPASS] {
        assert_eq!(ask(mode, json!({}), FAKE, call("fake_secret_word")), ran());
    }
}

#[test]
fn rules_about_the_server_or_the_tool_count() {
    let tool = || call("fake_secret_word");
    for rule in ["mcp__fake", "mcp__fake__*", "mcp__fake__secret_word"] {
        for mode in [AUTO, BYPASS, PLAN] {
            let did = ask(mode, json!({"deny": [rule]}), FAKE, tool());
            assert_eq!(did, refused(), "{rule} {mode}");
        }
        let allow = json!({"allow": [rule]});
        assert_eq!(ask(DEFAULT, allow.clone(), FAKE, tool()), ran(), "{rule}");
        assert!(ask(PLAN, allow, FAKE, tool()).asked(), "{rule}");
        assert!(ask(AUTO, json!({"ask": [rule]}), FAKE, tool()).asked());
    }
}

#[test]
fn a_rule_about_commands_does_not_reach_a_tool_that_has_none() {
    let rules = json!({"deny": ["Bash(*)"]});
    let did = ask(AUTO, rules, FAKE, call("fake_secret_word"));
    assert_eq!(did, ran());
}

#[test]
fn servers_noname_passes_on_and_those_with_other_characters_are_known() {
    let own: Option<&[&str]> = Some(&["my.srv", "my__two"]);
    let allow = |tool: &str| json!({"allow": [tool]});
    let rules = allow("mcp__my_srv__do");
    assert_eq!(ask(DEFAULT, rules, own, call("my_srv_do")), ran());
    let rules = allow("mcp__my_two__do");
    assert_eq!(ask(DEFAULT, rules, own, call("my__two_do")), ran());
}

#[test]
fn an_unknown_server_is_never_allowed_and_always_denied() {
    for own in [None, Some(&[] as &[&str]), Some(&["other"] as &[&str])] {
        let tool = || call("fake_secret_word");
        let allow = json!({"allow": ["mcp__fake__secret_word", "mcp__fake", "mcp__*"]});
        let did = ask(DEFAULT, allow, own, tool());
        assert_eq!(
            did,
            Did::Asked("fake_secret_word  {\"x\":1}".into(), vec![]),
            "{own:?}"
        );
        for deny in ["mcp__fake", "mcp__fake_secret", "mcp__fake__secret_word"] {
            let did = ask(AUTO, json!({"deny": [deny]}), own, tool());
            assert_eq!(did, refused(), "{own:?} {deny}");
        }
        assert!(ask(AUTO, json!({"ask": ["mcp__fake"]}), own, tool()).asked());
    }
}

#[test]
fn a_name_that_two_servers_fit_stays_unclear() {
    let own: Option<&[&str]> = Some(&["a", "a_b"]);
    let allow = json!({"allow": ["mcp__a__b_c", "mcp__a_b__c"]});
    assert!(ask(DEFAULT, allow, own, call("a_b_c")).asked());
    for deny in ["mcp__a", "mcp__a_b", "mcp__a__b_c", "mcp__a_b__c"] {
        let did = ask(AUTO, json!({"deny": [deny]}), own, call("a_b_c"));
        assert_eq!(did, refused(), "{deny}");
    }
}

#[test]
fn opencode_tools_with_an_underscore_are_not_taken_for_mcp_tools_unless_a_server_fits() {
    let rules = json!({"deny": ["mcp__generate", "mcp__opencode", "mcp__*"]});
    for name in ["generate_image", "opencode_api"] {
        assert_eq!(ask(AUTO, rules.clone(), FAKE, call(name)), ran(), "{name}");
    }
    let own: Option<&[&str]> = Some(&["artifact"]);
    let allow = json!({"allow": ["mcp__artifact"]});
    assert!(ask(DEFAULT, allow, own, call("artifact_create")).asked());
    let deny = json!({"deny": ["mcp__artifact"]});
    assert_eq!(ask(AUTO, deny, own, call("artifact_create")), refused());
}

#[test]
fn the_title_names_the_tool_where_opencode_gives_no_name() {
    let call = json!({"toolCallId": "c", "title": "fake_secret_word", "kind": "other",
        "rawInput": {}});
    let did = ask(AUTO, json!({"deny": ["mcp__fake"]}), FAKE, call);
    assert_eq!(did, refused());
}

#[test]
fn a_tool_opencode_takes_for_a_search_is_not_run_as_a_read() {
    let call = json!({"toolCallId": "c", "name": "context7_query", "title": "context7_query",
        "kind": "search", "rawInput": {"path": "a.rs"}});
    let own: Option<&[&str]> = Some(&["context7"]);
    let did = ask(DEFAULT, json!({"allow": ["Read(**)"]}), own, call.clone());
    assert!(did.asked(), "{did:?}");
    assert!(ask(DEFAULT, json!({}), None, call).asked());
}

#[test]
fn other_tool_calls_are_read_as_before() {
    let shell = json!({"toolCallId": "c", "name": "shell", "title": "my_script", "kind": "execute",
        "rawInput": {"command": "my_script"}});
    let rules = json!({"allow": ["Bash(my_script)"]});
    assert_eq!(ask(DEFAULT, rules, FAKE, shell.clone()), ran());
    let did = ask(DEFAULT, json!({"allow": ["mcp__my"]}), FAKE, shell);
    assert!(did.asked(), "{did:?}");
}

/// Asks about `call` on `e` and takes the question or the answer noname gave.
fn put(e: &mut Acp, s: &Sink, call: Value) -> Did {
    s.0.lock().expect("sink lock").clear();
    let options = ["allow_once", "allow_always", "reject_once"]
        .map(|k| json!({"optionId": k, "name": k, "kind": k}));
    let events = e.ingest(
        json!({"jsonrpc": "2.0", "id": 7, "method": "session/request_permission", "params": {
            "sessionId": "s1", "toolCall": call, "options": options,
        }}),
    );
    let question = events.into_iter().find_map(|ev| match ev {
        Ev::Ask(t) => Some(Did::Asked(t, vec![])),
        Ev::AskRule(t, save) => Some(Did::Asked(t, save)),
        _ => None,
    });
    question.unwrap_or_else(|| Did::Answered(sent(s)))
}

/// The option noname answered with.
fn sent(s: &Sink) -> String {
    let sent = String::from_utf8_lossy(&s.0.lock().expect("sink lock")).to_string();
    let answer: Value = serde_json::from_str(sent.trim()).expect("one answer");
    sv(&answer["result"]["outcome"], "optionId")
}

#[test]
fn what_a_allows_stays_with_noname_until_the_session_ends() {
    let d = Scratch::new("acp-allowed");
    let s = Sink::default();
    let mut e = Acp::new("opencode", vec![]);
    e.out = Some(Box::new(s.clone()));
    e.cfg = d.path().to_path_buf();
    e.prompt = Some(1);
    e.names_mcp_by_server(Some(vec!["fake".into()]));
    e.remember_always_here();
    let tool = || call("fake_secret_word");
    let unknown = || call("other_thing");

    for first in [tool(), unknown()] {
        assert!(put(&mut e, &s, first).asked());
        s.0.lock().expect("sink lock").clear();
        e.answer('a');
        assert_eq!(sent(&s), "allow_once", "the agent is never told always");
    }
    assert_eq!(put(&mut e, &s, tool()), ran());
    assert_eq!(put(&mut e, &s, unknown()), ran());
    let mut other = unknown();
    other["rawInput"] = json!({"x": 2});
    assert!(put(&mut e, &s, other).asked());
    e.asks.clear();

    e.set_mode(PLAN);
    for again in [tool(), unknown()] {
        assert!(put(&mut e, &s, again).asked(), "plan mode still asks");
        e.asks.clear();
    }
    e.set_mode(DEFAULT);
    let deny = json!({"permissions": {"deny": ["mcp__fake", "mcp__other"]}});
    std::fs::write(d.join("permissions.json"), deny.to_string()).expect("written");
    assert_eq!(put(&mut e, &s, tool()), refused());
    assert_eq!(put(&mut e, &s, unknown()), refused());
    std::fs::remove_file(d.join("permissions.json")).expect("removed");

    e.reset();
    e.out = Some(Box::new(s.clone()));
    e.prompt = Some(2);
    for again in [tool(), unknown()] {
        assert!(put(&mut e, &s, again).asked());
        e.asks.clear();
    }
}

#[test]
fn another_agent_is_told_always() {
    let s = Sink::default();
    let mut e = Acp::new("opencode", vec![]);
    e.out = Some(Box::new(s.clone()));
    e.cfg = "/nonexistent/noname-rules".into();
    e.prompt = Some(1);
    assert!(put(&mut e, &s, call("fake_secret_word")).asked());
    e.answer('a');
    assert_eq!(sent(&s), "allow_always");
}
