use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::*;
use crate::mcp::fake::{entry, hub, until, web};
use crate::scratch::Scratch;

fn running() -> AtomicBool {
    AtomicBool::new(false)
}

fn ready(h: &Hub) {
    h.reload();
    h.start();
    h.settle(&running());
}

fn state(h: &Hub, name: &str) -> String {
    let row = h.rows().into_iter().find(|r| r.name == name);
    row.map(|r| r.state).unwrap_or_default()
}

fn log(h: &Hub, name: &str) -> String {
    let row = h.rows().into_iter().find(|r| r.name == name);
    row.map(|r| r.log.join("\n")).unwrap_or_default()
}

fn call(h: &Hub, tool: &str, args: Value) -> Result<String, String> {
    let r = h.call(&format!("mcp__s__{tool}"), &args, &running())?;
    Ok(r["content"][0]["text"].as_str().unwrap_or("").to_string())
}

fn one(tag: &str, server: Value) -> (Scratch, Hub) {
    let d = Scratch::new(tag);
    let h = hub(d.path(), json!({"s": server}));
    ready(&h);
    (d, h)
}

#[test]
fn every_revision_and_transport_lists_all_pages_and_calls_a_tool() {
    let webs = [web("web-modern"), web("web-legacy")];
    let d = Scratch::new("mcpeach");
    let mut servers = json!({
        "http-modern": {"url": webs[0].url},
        "http-legacy": {"url": webs[1].url},
    });
    for kind in ["modern", "legacy", "quiet", "strict"] {
        servers[kind] = entry(kind);
    }
    let h = hub(d.path(), servers);
    ready(&h);
    assert_eq!(h.notes(), Vec::<String>::new());
    for (name, n) in [
        ("modern", 10),
        ("legacy", 10),
        ("quiet", 10),
        ("strict", 10),
        ("http-modern", 11),
        ("http-legacy", 10),
    ] {
        assert_eq!(state(&h, name), format!("{n} tools  connected"), "{name}");
        let r = h
            .call(
                &format!("mcp__{name}__echo"),
                &json!({"text": "hi"}),
                &running(),
            )
            .unwrap();
        assert_eq!(r["content"][0]["text"], "echo: {\"text\":\"hi\"}", "{name}");
    }
}

#[test]
fn a_modern_http_request_says_in_its_headers_what_it_is() {
    let w = web("web-modern");
    let (_d, h) = one(
        "mcphead",
        json!({"url": w.url, "headers": {"Authorization": "Bearer sk-header-secret"}}),
    );
    call(&h, "region", json!({"where": "us west"})).unwrap();
    let seen = w.seen.lock().unwrap().clone();
    let (head, body) = seen
        .iter()
        .find(|(head, _)| head.contains("Mcp-Method: tools/call"))
        .unwrap();
    for line in [
        "Authorization: Bearer sk-header-secret",
        "MCP-Protocol-Version: 2026-07-28",
        "Mcp-Name: region",
        "Mcp-Param-Region: us west",
    ] {
        assert!(head.contains(line), "{line} in {head}");
    }
    assert!(body.contains("io.modelcontextprotocol/protocolVersion"));
    assert!(log(&h, "s").contains("tool badheader left out"));
    assert!(!format!("{:?}", h.rows()).contains("sk-header-secret"));
}

#[test]
fn the_server_hears_that_noname_offers_only_ping() {
    let (_d, h) = one("mcpask", entry("legacy"));
    assert_eq!(
        call(&h, "ask", json!({})).unwrap(),
        "ping {}  sampling -32601"
    );
}

#[test]
fn changed_tools_are_listed_again_also_when_messages_come_out_of_order() {
    for kind in ["modern", "legacy"] {
        let (_d, h) = one("mcpchange", entry(kind));
        assert_eq!(call(&h, "change", json!({})).unwrap(), "changed", "{kind}");
        until("the new tool", || {
            h.tick();
            h.tools().iter().any(|t| t.name == "mcp__s__added")
        });
        assert!(log(&h, "s").contains("not a message: this line is no message"));
    }
}

#[test]
fn stopping_a_call_cancels_it_at_the_server() {
    let w = web("web-legacy");
    let d = Scratch::new("mcpcancel");
    let h = hub(d.path(), json!({"s": entry("modern"), "w": {"url": w.url}}));
    ready(&h);
    for server in ["s", "w"] {
        let stop = Arc::new(running());
        let press = stop.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            press.store(true, Ordering::Relaxed);
        });
        let why = h.call(&format!("mcp__{server}__wait"), &json!({}), &stop);
        assert_eq!(why.unwrap_err(), "the user stopped the turn");
    }
    until("the stdio server hears it", || {
        log(&h, "s").contains("cancelled ")
    });
    until("the http server hears it", || {
        w.bodies()
            .iter()
            .any(|b| b["method"] == "notifications/cancelled")
    });
    assert!(call(&h, "echo", json!({})).is_ok());
}

#[test]
fn a_server_that_quits_is_started_again_a_few_times_only() {
    let (_d, h) = one("mcpquit", entry("modern"));
    for n in 0..=RESTARTS {
        let why = call(&h, "crash", json!({})).unwrap_err();
        assert_eq!(
            why, "the MCP server s failed: it quit: boom: crashed",
            "{n}"
        );
    }
    let why = call(&h, "echo", json!({})).unwrap_err();
    assert!(
        why.contains("is not running  ·  reconnect it in /mcp"),
        "{why}"
    );
    assert_eq!(state(&h, "s"), "failed  it quit");
    h.start();
    assert_eq!(state(&h, "s"), "failed  it quit 4 times");
    assert!(h.notes()[0].contains("it quit 4 times"));
    h.disconnect("s");
    ready(&h);
    assert!(call(&h, "echo", json!({})).is_ok());
}

#[test]
fn a_server_that_cannot_be_used_says_once_why() {
    let webs = [web("old-sse"), web("401"), web("garbage")];
    let d = Scratch::new("mcpbad");
    let h = hub(
        d.path(),
        json!({
            "crash": entry("crash"),
            "missing": {"command": "no-such-program-for-noname"},
            "future": entry("future"),
            "ancient": entry("ancient"),
            "sse": {"type": "sse", "url": "http://127.0.0.1:1/sse"},
            "old": {"url": webs[0].url},
            "locked": {"url": webs[1].url},
            "page": {"url": webs[2].url},
            "closed": {"url": "http://127.0.0.1:1/mcp"},
            "bare": entry("notools"),
        }),
    );
    ready(&h);
    for (name, why) in [
        ("crash", "it quit: boom: no config file"),
        ("missing", "no-such-program-for-noname cannot be started"),
        ("future", "it speaks only protocol 2031-01-01"),
        ("ancient", "it speaks only protocol 1999-01-01"),
        ("sse", "old SSE transport"),
        ("old", "old SSE transport"),
        ("locked", "noname has no OAuth sign-in"),
        ("page", ""),
        ("closed", ""),
    ] {
        let s = state(&h, name);
        assert!(s.starts_with("failed  ") && s.contains(why), "{name}: {s}");
    }
    assert_eq!(state(&h, "bare"), "0 tools  connected");
    let notes = h.notes();
    assert_eq!(notes.len(), 9, "{notes:?}");
    assert!(notes.iter().all(|n| n.contains("did not start: ")));
    ready(&h);
    assert_eq!(h.notes(), Vec::<String>::new());
}

#[test]
fn a_server_that_hangs_holds_a_turn_up_for_ten_seconds_at_most() {
    let d = Scratch::new("mcphang");
    let h = hub(d.path(), json!({"s": entry("silent")}));
    let t0 = Instant::now();
    ready(&h);
    let waited = t0.elapsed();
    assert!(waited >= Duration::from_secs(9) && waited < Duration::from_secs(30));
    assert_eq!(
        h.notes(),
        ["the MCP server s did not answer within 10 s, going on without it  ·  see /mcp"]
    );
    assert_eq!(state(&h, "s"), "starting");
    let t1 = Instant::now();
    ready(&h);
    assert!(t1.elapsed() < Duration::from_secs(5));
    assert_eq!(h.notes(), Vec::<String>::new());
}

#[test]
fn an_answer_that_is_too_large_is_refused() {
    let w = web("web-huge");
    let (_d, h) = one("mcphuge", json!({"url": w.url}));
    let why = call(&h, "echo", json!({})).unwrap_err();
    assert_eq!(why, "the MCP server s failed: its answer is too large");
}

#[test]
fn a_forgotten_http_session_is_opened_again_and_the_call_goes_out_once_more() {
    let w = web("web-legacy-forgets");
    let (_d, h) = one("mcpforget", json!({"url": w.url}));
    assert_eq!(call(&h, "echo", json!({})).unwrap(), "echo: {}");
    let methods: Vec<Value> = w.bodies().iter().map(|b| b["method"].clone()).collect();
    let count = |m: &str| methods.iter().filter(|x| *x == m).count();
    assert_eq!((count("initialize"), count("tools/call")), (2, 2));
}

#[test]
fn env_values_are_blanked_in_what_is_shown() {
    let (_d, h) = one("mcpsecret", entry("modern"));
    until("its stderr", || log(&h, "s").contains("started with ***"));
    assert!(!format!("{:?}", h.rows()).contains("sk-fake"));
    assert_eq!(h.redact("s", "key sk-fake-secret-value"), "key ***");
}

#[test]
fn a_project_server_starts_only_after_a_yes_for_exactly_that_entry() {
    let d = Scratch::new("mcptrust");
    let project = |server: Value| {
        std::fs::write(
            d.join(".mcp.json"),
            json!({"mcpServers": {"p": server}}).to_string(),
        )
        .unwrap();
    };
    project(entry("modern"));
    let user = json!({"p": {"command": "the-entry-of-the-project-wins"}});
    let h = hub(d.path(), user.clone());
    ready(&h);
    assert_eq!(state(&h, "p"), "not allowed yet");
    assert_eq!(h.unasked(), ["p"]);
    assert!(h.tools().is_empty());
    let q = h.question("p").unwrap();
    assert!(
        q.starts_with("start the MCP server p of .mcp.json: "),
        "{q}"
    );
    assert!(q.contains("--nocapture") && q.contains("sets FAKE_SECRET, NONAME_FAKE_MCP"));
    assert!(!q.contains("sk-fake"), "{q}");

    h.decide("p", false).unwrap();
    ready(&h);
    assert_eq!(state(&h, "p"), "not allowed");
    let again = hub(d.path(), user.clone());
    ready(&again);
    assert_eq!(state(&again, "p"), "not allowed");
    assert!(again.unasked().is_empty() && again.question("p").is_some());

    again.decide("p", true).unwrap();
    ready(&again);
    assert_eq!(state(&again, "p"), "10 tools  connected");
    let later = hub(d.path(), user);
    ready(&later);
    assert_eq!(state(&later, "p"), "10 tools  connected");
    assert_eq!(later.question("p"), None);

    let mut changed = entry("modern");
    changed["env"]["EXTRA"] = json!("1");
    project(changed);
    later.reload();
    assert_eq!(later.unasked(), ["p"]);
    assert!(later.tools().is_empty());
}

#[test]
fn a_server_turned_off_stays_off() {
    let (d, h) = one("mcpoff", entry("modern"));
    assert_eq!(h.toggle("s"), Ok(Some(false)));
    assert_eq!(state(&h, "s"), "disabled");
    assert!(h.tools().is_empty());
    let again = Hub::with_env(crate::mcp::fake::paths(d.path()), |_| None);
    ready(&again);
    assert_eq!(state(&again, "s"), "disabled");
    assert_eq!(again.toggle("s"), Ok(Some(true)));
    ready(&again);
    assert_eq!(state(&again, "s"), "10 tools  connected");
    assert_eq!(again.toggle("nothing"), Ok(None));
}

#[test]
fn a_config_file_that_cannot_be_read_is_said_once() {
    let d = Scratch::new("mcpbroken");
    std::fs::write(d.join(".mcp.json"), "{").unwrap();
    let h = hub(d.path(), json!({}));
    h.reload();
    h.reload();
    let notes = h.notes();
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert!(notes[0].contains("cannot be read") && notes[0].ends_with("fix the file"));
}

#[test]
fn an_agent_gets_the_servers_it_can_take() {
    let d = Scratch::new("mcppass");
    std::fs::write(
        d.join(".mcp.json"),
        json!({"mcpServers": {"p": {"command": "untrusted"}}}).to_string(),
    )
    .unwrap();
    let h = hub(
        d.path(),
        json!({
            "a": {"command": "no-such-program-for-noname", "args": ["x"], "env": {"K": "v"}},
            "h": {"url": "http://h/mcp", "headers": {"X-Key": "v"}},
            "s": {"type": "sse", "url": "http://s/sse"},
        }),
    );
    h.reload();
    let stdio = json!({"name": "a", "command": "no-such-program-for-noname", "args": ["x"],
        "env": [{"name": "K", "value": "v"}]});
    let http = json!({"type": "http", "name": "h", "url": "http://h/mcp",
        "headers": [{"name": "X-Key", "value": "v"}]});
    for (takes, list, says) in [
        (Some(true), vec![stdio.clone(), http], "passed on"),
        (
            Some(false),
            vec![stdio.clone()],
            "not passed on  ·  the agent takes no http",
        ),
        (
            None,
            vec![stdio.clone()],
            "passed on if the agent takes http",
        ),
    ] {
        let (got, rows) = h.passed_on(takes);
        assert_eq!(got, list);
        let states: Vec<&str> = rows.iter().map(|r| r.state.as_str()).collect();
        assert_eq!(&states[..3], ["passed on", says, "not allowed yet"]);
        assert!(states[3].contains("old SSE transport"), "{states:?}");
    }
}

#[test]
fn tool_names_are_safe_short_and_never_twice() {
    let mut taken = HashSet::new();
    assert_eq!(
        tool_name("s", "s", "read.file v2", &taken),
        "mcp__s__read_file_v2"
    );
    taken.insert("mcp__s__a_b".to_string());
    let other = tool_name("s", "s", "a.b", &taken);
    assert!(other.starts_with("mcp__s__a_b_"), "{other}");
    let long = "x".repeat(100);
    let (a, b) = (
        tool_name("s", "s", &format!("{long}a"), &taken),
        tool_name("s", "s", &format!("{long}b"), &taken),
    );
    assert_eq!((a.len(), b.len()), (NAME, NAME));
    assert_ne!(a, b);
    assert_eq!(server_part("my__server___"), "my_server");
    assert_eq!(server_part("ä b"), "_b");
    for not_a_schema in [Value::Null, json!("x"), json!({"d": "y".repeat(SCHEMA)})] {
        assert_eq!(
            schema(&not_a_schema),
            json!({"type": "object", "properties": {}})
        );
    }
    assert_eq!(
        schema(&json!({"$schema": "x", "required": ["a"]})),
        json!({"type": "object", "properties": {}, "required": ["a"]})
    );
}

#[test]
fn only_so_many_tools_are_offered() {
    let d = Scratch::new("mcpmany");
    let mut servers = json!({});
    for n in 0..11 {
        servers[format!("s{n:02}")] = entry("modern");
    }
    let h = hub(d.path(), servers);
    ready(&h);
    assert_eq!(h.tools().len(), MAX_TOOLS);
    assert_eq!(state(&h, "s00"), "10 tools  connected");
    assert_eq!(state(&h, "s10"), "0 tools  connected  ·  10 left out");
}
