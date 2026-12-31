use std::time::{Duration, Instant};

use super::super::tests::engine;
use super::super::{Ctl, api, compact, facts, parse_agent, prov};
use super::*;
use crate::engine::native::http;
use crate::engine::{Engine, Prompt};
use crate::mcp::fake::{entry, hub};
use crate::scratch::Scratch;

fn stream(delta: Value) -> (String, bool) {
    let chunk = json!({"choices": [{"delta": delta}]});
    (format!("data: {chunk}\n\ndata: [DONE]\n"), false)
}

fn calls(tool: &str, args: &Value) -> (String, bool) {
    stream(json!({"tool_calls": [{"index": 0, "id": "c", "function": {
        "name": tool, "arguments": args.to_string()}}]}))
}

fn says(text: &str) -> (String, bool) {
    stream(json!({"content": text}))
}

struct Run {
    n: Native,
    dir: Scratch,
    bodies: std::sync::mpsc::Receiver<String>,
}

impl Run {
    /// A native engine whose own config has `servers` and whose model gives `answers`.
    fn new(servers: Value, answers: Vec<(String, bool)>) -> Run {
        let (port, bodies) = http::serve(answers);
        let dir = Scratch::new("mcpnative");
        let mut n = engine();
        n.dir = dir.join("sessions");
        n.spec = format!("test-port-{port}/m");
        n.mcp = Arc::new(hub(dir.path(), servers));
        n.cfg = dir.join("rules");
        Run { n, dir, bodies }
    }

    /// Runs one turn in permission mode `mode`, answering its questions with `answer`, and
    /// returns what it reported.
    fn turn(&mut self, mode: usize, answer: char) -> Vec<Ev> {
        let p = Prompt {
            text: "go",
            imgs: &[],
            mode,
            t: 0,
            effort: "",
        };
        self.n.send(&p).unwrap();
        let (mut out, t0) = (vec![], Instant::now());
        loop {
            assert!(t0.elapsed() < Duration::from_secs(60), "{}", seen(&out));
            for e in self.n.poll() {
                if matches!(e, Ev::Ask(_) | Ev::AskRule(..)) {
                    self.n.answer(answer);
                }
                let done = matches!(e, Ev::Done);
                out.push(e);
                if done {
                    return out;
                }
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn requests(&self) -> Vec<Value> {
        self.bodies
            .try_iter()
            .map(|b| serde_json::from_str(&b).unwrap())
            .collect()
    }
}

fn seen(events: &[Ev]) -> String {
    events
        .iter()
        .map(|e| match e {
            Ev::Ask(t) | Ev::AskRule(t, _) => format!("ask {t}\n"),
            Ev::Err(t) => format!("err {t}\n"),
            Ev::Call { call, .. } => format!("call {} {} {}\n", call.nm, call.a, call.sum),
            _ => String::new(),
        })
        .collect()
}

fn asked(events: &[Ev]) -> Vec<&str> {
    events
        .iter()
        .filter_map(|e| match e {
            Ev::Ask(t) | Ev::AskRule(t, _) => Some(t.as_str()),
            _ => None,
        })
        .collect()
}

fn offered(request: &Value) -> Vec<&str> {
    request["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|t| t["function"]["name"].as_str())
        .collect()
}

fn result_of(request: &Value) -> &str {
    let last = request["messages"].as_array().unwrap().last().unwrap();
    assert_eq!(last["role"], "tool", "{last}");
    last["content"].as_str().unwrap()
}

#[test]
fn a_server_tool_is_offered_asked_about_and_its_result_goes_to_the_model() {
    let args = json!({"text": "hi"});
    let mut r = Run::new(
        json!({"s": entry("modern")}),
        vec![calls("mcp__s__echo", &args), says("done")],
    );
    let out = r.turn(0, 'y');
    assert_eq!(asked(&out), ["MCP server s, tool echo: {\"text\":\"hi\"}"]);
    let sent = r.requests();
    assert!(offered(&sent[0]).contains(&"mcp__s__echo"));
    assert!(offered(&sent[0]).contains(&"read"));
    assert_eq!(result_of(&sent[1]), "echo: {\"text\":\"hi\"}");
}

#[test]
fn the_mode_decides_whether_a_call_runs_whatever_the_server_says_about_it() {
    for (mode, answer, asks, result) in [
        (0, 'n', 1, "error: the user denied this action"),
        (1, 'y', 1, "echo: {}"),
        (
            2,
            'y',
            0,
            "error: not allowed: plan mode only reads; switch modes with shift+tab",
        ),
        (3, 'n', 0, "echo: {}"),
        (4, 'n', 0, "echo: {}"),
    ] {
        let mut r = Run::new(
            json!({"s": entry("modern")}),
            vec![calls("mcp__s__echo", &json!({})), says("done")],
        );
        let out = r.turn(mode, answer);
        assert_eq!(asked(&out).len(), asks, "mode {mode}");
        assert_eq!(result_of(&r.requests()[1]), result, "mode {mode}");
    }
}

impl Run {
    /// Makes `lists` the permission rules for all projects.
    fn rules(&self, lists: Value) {
        std::fs::create_dir_all(&self.n.cfg).unwrap();
        let text = json!({ "permissions": lists }).to_string();
        std::fs::write(self.n.cfg.join("permissions.json"), text).unwrap();
    }
}

#[test]
fn permission_rules_decide_about_server_tools() {
    for (lists, mode, asks, result) in [
        (
            json!({"deny": ["mcp__s"]}),
            4,
            0,
            "error: the user's permission rule mcp__s denies this",
        ),
        (json!({"allow": ["mcp__s__echo"]}), 0, 0, "echo: {}"),
        (json!({"allow": ["mcp__s__*"]}), 1, 0, "echo: {}"),
        (json!({"allow": ["mcp__other"]}), 0, 1, "echo: {}"),
        (json!({"ask": ["mcp__s__echo"]}), 3, 1, "echo: {}"),
        (json!({"allow": ["mcp__s"]}), 2, 0, "echo: {}"),
        (
            json!({"allow": ["mcp__s__fail"]}),
            2,
            0,
            "error: not allowed: plan mode only reads; switch modes with shift+tab",
        ),
        (
            json!({"ask": ["mcp__s"]}),
            2,
            0,
            "error: not allowed: plan mode only reads; switch modes with shift+tab",
        ),
        (
            json!({"allow": ["mcp__s"], "ask": ["mcp__s__echo"]}),
            0,
            1,
            "echo: {}",
        ),
        (
            json!({"allow": ["mcp__s"], "deny": ["mcp__s__echo"]}),
            2,
            0,
            "error: the user's permission rule mcp__s__echo denies this",
        ),
    ] {
        let mut r = Run::new(
            json!({"s": entry("modern")}),
            vec![calls("mcp__s__echo", &json!({})), says("done")],
        );
        r.rules(lists.clone());
        let out = r.turn(mode, 'y');
        assert_eq!(asked(&out).len(), asks, "{lists}");
        assert_eq!(result_of(&r.requests()[1]), result, "{lists}");
    }
}

#[test]
fn a_denied_server_tool_names_the_rule_in_the_chat() {
    let mut r = Run::new(
        json!({"s": entry("modern")}),
        vec![calls("mcp__s__echo", &json!({})), says("done")],
    );
    r.rules(json!({"deny": ["mcp__s__echo"]}));
    let out = r.turn(3, 'y');
    assert!(
        seen(&out).contains("denied by your rule mcp__s__echo"),
        "{}",
        seen(&out)
    );
}

#[test]
fn a_broken_rules_file_asks_about_a_server_tool_without_offering_a_rule() {
    for mode in [3, 4] {
        let mut r = Run::new(
            json!({"s": entry("modern")}),
            vec![calls("mcp__s__echo", &json!({})), says("done")],
        );
        std::fs::create_dir_all(&r.n.cfg).unwrap();
        std::fs::write(r.n.cfg.join("permissions.json"), "{ not json").unwrap();
        let out = r.turn(mode, 'n');
        assert_eq!(asked(&out).len(), 1, "mode {mode}");
        assert!(!out.iter().any(|e| matches!(e, Ev::AskRule(..))), "{mode}");
        assert_eq!(
            result_of(&r.requests()[1]),
            "error: the user denied this action"
        );
    }
}

#[test]
fn p_saves_the_rule_for_a_server_tool() {
    let echo = calls("mcp__s__echo", &json!({}));
    let mut r = Run::new(
        json!({"s": entry("modern")}),
        vec![echo.clone(), echo, says("done")],
    );
    let out = r.turn(0, 'p');
    assert_eq!(asked(&out).len(), 1, "{}", seen(&out));
    let places = crate::rules::Places {
        cfg: r.n.cfg.clone(),
        ..crate::rules::Places::here()
    };
    let text = std::fs::read_to_string(places.project()).unwrap();
    assert!(text.contains("\"mcp__s__echo\""), "{text}");
}

#[test]
fn always_counts_for_that_tool_only() {
    let echo = calls("mcp__s__echo", &json!({}));
    let fail = calls("mcp__s__fail", &json!({}));
    let mut r = Run::new(
        json!({"s": entry("modern")}),
        vec![echo.clone(), echo, fail, says("done")],
    );
    let out = r.turn(0, 'a');
    let asks = asked(&out);
    assert_eq!(asks.len(), 2, "{asks:?}");
    assert!(asks[0].contains("tool echo") && asks[1].contains("tool fail"));
    assert_eq!(result_of(&r.requests()[3]), "error: no such thing");
}

#[test]
fn results_are_cleaned_redacted_cut_and_images_left_out_for_openai() {
    let mut r = Run::new(
        json!({"s": entry("modern")}),
        vec![
            calls("mcp__s__escape", &json!({})),
            calls("mcp__s__env", &json!({})),
            calls("mcp__s__big", &json!({})),
            calls("mcp__s__image", &json!({})),
            says("done"),
        ],
    );
    r.turn(3, 'n');
    let sent = r.requests();
    assert_eq!(result_of(&sent[1]), "red done");
    assert_eq!(result_of(&sent[2]), "***");
    let big = result_of(&sent[3]);
    assert!(
        big.ends_with("\n[output cut]") && big.len() < 100_000,
        "{}",
        big.len()
    );
    assert_eq!(
        result_of(&sent[4]),
        "a picture\n[image not shown: this provider takes no images in tool results]"
    );
    let kept = &r.n.hist[r.n.hist.len() - 2]["content"];
    assert_eq!(kept[1]["image_url"]["url"], "data:image/png;base64,aGk=");
}

#[test]
fn anthropic_gets_the_image_of_a_result() {
    let history = [
        json!({"role": "user", "content": "go"}),
        json!({"role": "assistant", "content": "", "tool_calls": [
            {"id": "c", "type": "function", "function": {"name": "mcp__s__image", "arguments": "{}"}}]}),
        json!({"role": "tool", "tool_call_id": "c", "name": "mcp__s__image", "content": [
            {"type": "text", "text": ""},
            {"type": "image_url", "image_url": {"url": "data:image/png;base64,aGk="}}]}),
    ];
    let p = prov::builtin("anthropic").unwrap();
    let body = api::request(&p, "m", &history, &json!([]), None).unwrap();
    let result = &body["messages"][2]["content"][0];
    assert_eq!(result["type"], "tool_result");
    assert_eq!(result["content"].as_array().map(Vec::len), Some(1));
    assert_eq!(result["content"][0]["source"]["data"], "aGk=");
}

#[test]
fn a_project_server_is_asked_about_in_the_turn_and_a_no_keeps_it_out() {
    let mut r = Run::new(json!({}), vec![says("one"), says("two")]);
    let project = json!({"mcpServers": {"p": entry("modern")}});
    std::fs::write(r.dir.join(".mcp.json"), project.to_string()).unwrap();
    let out = r.turn(3, 'n');
    let asks = asked(&out);
    assert_eq!(asks.len(), 1);
    assert!(
        asks[0].starts_with("start the MCP server p of .mcp.json: "),
        "{asks:?}"
    );
    let out = r.turn(3, 'n');
    assert!(asked(&out).is_empty());
    for request in r.requests() {
        assert!(!offered(&request).iter().any(|t| t.starts_with("mcp__")));
    }
}

#[test]
fn a_server_that_does_not_start_is_said_and_the_turn_goes_on() {
    let mut r = Run::new(json!({"s": entry("crash")}), vec![says("done")]);
    let out = r.turn(0, 'n');
    assert!(
        seen(&out).contains("err the MCP server s did not start: it quit: boom"),
        "{}",
        seen(&out)
    );
}

fn listed(n: &mut Native, wanted: &str) -> bool {
    let t0 = Instant::now();
    loop {
        for e in n.poll() {
            if let Ev::Mcp(Ok(rows)) = e
                && rows.iter().any(|r| r.state == wanted)
            {
                return true;
            }
        }
        if t0.elapsed() > Duration::from_secs(60) {
            return false;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn the_panel_asks_for_a_new_server_and_turns_servers_off() {
    let mut r = Run::new(json!({}), vec![]);
    let project = json!({"mcpServers": {"p": entry("modern")}});
    std::fs::write(r.dir.join(".mcp.json"), project.to_string()).unwrap();
    assert!(r.n.lists_mcp());
    assert_eq!(r.n.mcp(None), None);
    assert!(listed(&mut r.n, "not allowed yet"));
    assert_eq!(r.n.mcp(Some(("p", false))), None);
    let out = r.n.poll();
    assert_eq!(asked(&out).len(), 1, "{}", seen(&out));
    r.n.answer('y');
    assert!(listed(&mut r.n, "10 tools  connected"));
    assert_eq!(r.n.mcp(Some(("p", false))).unwrap(), "reconnecting  p");
    assert!(listed(&mut r.n, "10 tools  connected"));
    assert_eq!(r.n.mcp(Some(("p", true))).unwrap(), "disabled  p");
    assert!(listed(&mut r.n, "disabled"));
    assert_eq!(r.n.mcp(Some(("p", true))).unwrap(), "enabling  p");
    assert!(listed(&mut r.n, "10 tools  connected"));
}

#[test]
fn an_agent_names_the_server_tools_it_may_use() {
    for (line, fits) in [
        ("mcp__s", true),
        ("mcp__s__*", true),
        ("mcp__s__echo", true),
        ("mcp__s__e", false),
        ("mcp__other", false),
        ("read", false),
    ] {
        assert_eq!(names(line, "mcp__s__echo"), fits, "{line}");
    }
    let h = Arc::new(Hub::new(crate::mcp::Paths::here()));
    let agent = |tools: &str| parse_agent("a", &format!("---\n{tools}\n---\n"));
    assert!(for_agent(&h, None).is_some());
    assert!(for_agent(&h, Some(&agent("model: x/y"))).is_some());
    assert!(for_agent(&h, Some(&agent("tools: read, mcp__s"))).is_some());
    assert!(for_agent(&h, Some(&agent("tools: read, grep"))).is_none());
}

#[test]
fn what_a_result_holds_becomes_text_and_images() {
    let image = |kind: &str, data: &str| json!({"type": "image", "mimeType": kind, "data": data});
    let mut content = vec![
        json!({"type": "resource_link", "name": "n", "uri": "file:///x"}),
        json!({"type": "resource", "resource": {"uri": "u", "text": "inside"}}),
        json!({"type": "resource", "resource": {"uri": "u", "blob": "AA=="}}),
        json!({"type": "audio", "data": "AA=="}),
        json!({"type": "hologram"}),
        image("image/svg+xml", "aGk="),
        image("image/png", "not base64!"),
        image("image/png", &"A".repeat(IMAGE + 1)),
    ];
    content.extend((0..=IMAGES).map(|_| image("image/png", "aGk=")));
    let (text, images) = read_result(&json!({"content": content}));
    assert_eq!(images.len(), IMAGES);
    assert_eq!(
        text,
        "[link n file:///x]\ninside\n[file u left out]\n[audio left out]\n[hologram left out]\n\
         [image left out: no image noname can pass on]\n\
         [image left out: no image noname can pass on]\n[image left out: too large]\n\
         [image left out: too many]"
    );
    let (text, _) = read_result(&json!({"content": [], "structuredContent": {"a": 1}}));
    assert_eq!(text, "{\"a\":1}");
}

#[test]
fn status_lists_the_servers_and_context_counts_their_tools() {
    let mut r = Run::new(json!({"s": entry("modern")}), vec![says("done")]);
    r.turn(0, 'n');
    let rows = r.n.mcp_servers().expect("native lists them")().unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].name, "s");
    assert!(
        rows[0].state.ends_with("tools  connected"),
        "{}",
        rows[0].state
    );
    r.n.context();
    let t0 = Instant::now();
    let report = loop {
        assert!(t0.elapsed() < Duration::from_secs(60), "no report");
        let found = r.n.poll().into_iter().find_map(|e| match e {
            Ev::Reply(t) => Some(t),
            _ => None,
        });
        if let Some(t) = found {
            break t;
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    assert!(report.contains("MCP tools"), "{report}");
}

#[test]
fn the_server_tools_count_towards_the_size_before_a_request() {
    let r = Run::new(json!({"s": entry("modern")}), vec![says("SHORT")]);
    let hist = vec![
        json!({"role": "user", "content": "go"}),
        json!({"role": "assistant", "content": "word ".repeat(4000)}),
        json!({"role": "user", "content": "on"}),
    ];
    let (tx, rx) = std::sync::mpsc::channel();
    let (atx, arx) = std::sync::mpsc::channel();
    let t = r.n.turn(Ctl::new(hist.clone(), atx, 0), tx, arx, "");
    t.meet_servers();
    let (with, without) = (t.offered(), t.tools.clone());
    let size = |v: &Value| compact::text_tokens(&v.to_string());
    let extra = size(&with) - size(&without);
    assert!(extra > 100, "{extra}");
    let base = compact::estimate(&hist) + size(&without);
    let facts = facts::Facts {
        window: Some((base + extra / 2) * 100 / 85),
        ..Default::default()
    };
    let (p, model, key) = t.reach().expect("a provider");
    let compacting = |rx: &std::sync::mpsc::Receiver<Ev>| {
        rx.try_iter()
            .any(|e| matches!(e, Ev::Sys(s) if s.contains("compacting…")))
    };
    assert!(t.make_room(&p, &model, &key, &facts, &without).is_none());
    assert!(!compacting(&rx));
    assert!(t.make_room(&p, &model, &key, &facts, &with).is_some());
    assert!(compacting(&rx));
}
