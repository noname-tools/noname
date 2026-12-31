//! Fake MCP servers for tests. The stdio one is this test binary started again, so it runs on
//! every system; the HTTP one listens on this machine.

use std::io::{BufRead, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::{Hub, Paths};

/// What a config entry says to run the fake stdio server of the kind `kind`.
pub(crate) fn entry(kind: &str) -> Value {
    let exe = std::env::current_exe().expect("this test binary");
    json!({
        "command": exe.to_string_lossy(),
        "args": ["--exact", "mcp::fake::fake_mcp_server", "--nocapture", "--quiet"],
        "env": {"NONAME_FAKE_MCP": kind, "FAKE_SECRET": "sk-fake-secret-value"},
    })
}

/// A hub whose own config file in `dir` holds `servers`, and whose project is `dir` too.
pub(crate) fn hub(dir: &Path, servers: Value) -> Hub {
    std::fs::write(
        dir.join("mcp.json"),
        json!({"mcpServers": servers}).to_string(),
    )
    .expect("the config");
    Hub::with_env(paths(dir), |_| None)
}

/// Where a hub of [`hub`] has its files.
pub(crate) fn paths(dir: &Path) -> Paths {
    Paths {
        project: dir.to_path_buf(),
        user: dir.join("mcp.json"),
        state: dir.join("state").join("mcp-state.json"),
    }
}

/// Waits until `done` says so.
pub(crate) fn until(what: &str, mut done: impl FnMut() -> bool) {
    let t0 = Instant::now();
    while !done() {
        assert!(t0.elapsed() < Duration::from_secs(60), "{what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[derive(Default)]
struct State {
    initialized: bool,
    changed: bool,
    /// The call that waits for noname's answers to the server's own requests.
    asking: Option<(Value, Vec<Value>)>,
}

fn text(t: impl Into<String>) -> Value {
    json!({"content": [{"type": "text", "text": t.into()}]})
}

fn tool(name: &str) -> Value {
    json!({"name": name, "description": format!("the {name} tool"),
        "inputSchema": {"type": "object", "properties": {"text": {"type": "string"}}},
        "annotations": {"readOnlyHint": true}})
}

const TOOLS: [&str; 10] = [
    "echo", "image", "big", "escape", "fail", "env", "wait", "crash", "ask", "change",
];

/// Whether the tool list has tools with `x-mcp-header` annotations.
#[derive(Clone, Copy, PartialEq)]
enum Annotated {
    Yes,
    No,
}

fn page(cursor: &Value, changed: bool, annotated: Annotated) -> Value {
    if cursor == "2" {
        let mut tools: Vec<Value> = TOOLS[4..].iter().map(|n| tool(n)).collect();
        if changed {
            tools.push(tool("added"));
        }
        if annotated == Annotated::Yes {
            tools.push(
                json!({"name": "region", "inputSchema": {"type": "object", "properties": {
                "where": {"type": "string", "x-mcp-header": "Region"}}}}),
            );
            tools.push(
                json!({"name": "badheader", "inputSchema": {"type": "object", "properties": {
                "n": {"type": "number", "x-mcp-header": "N"}}}}),
            );
        }
        return json!({"tools": tools});
    }
    let tools: Vec<Value> = TOOLS[..4].iter().map(|n| tool(n)).collect();
    json!({"tools": tools, "nextCursor": "2"})
}

fn called(name: &str, args: &Value) -> Value {
    match name {
        "image" => json!({"content": [
            {"type": "text", "text": "a picture"},
            {"type": "image", "mimeType": "image/png", "data": "aGk="},
        ]}),
        "big" => text("line of a long answer\n".repeat(20_000)),
        "escape" => text("\u{1b}[31mred\u{1b}[0m \u{1b}]0;title\u{7}done"),
        "fail" => json!({"isError": true, "content": [{"type": "text", "text": "no such thing"}]}),
        "env" => text(std::env::var("FAKE_SECRET").unwrap_or_default()),
        _ => text(format!("{name}: {args}")),
    }
}

fn ok(id: &Value, result: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "result": result})
}

fn error(id: &Value, code: i64, message: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}

/// The messages the server of the kind `kind` sends for the message `v`.
fn answer(kind: &str, v: &Value, st: &mut State) -> Vec<Value> {
    let id = &v["id"];
    let modern = matches!(kind, "modern" | "notools");
    let Some(method) = v["method"].as_str() else {
        let Some((call, mut got)) = st.asking.take() else {
            return vec![];
        };
        got.push(v.clone());
        if got.len() < 2 {
            st.asking = Some((call, got));
            return vec![];
        }
        got.sort_by_key(|a| a["id"].to_string());
        let said = format!(
            "ping {}  sampling {}",
            got[0]["result"], got[1]["error"]["code"]
        );
        return vec![ok(&call, text(said))];
    };
    if method.starts_with("notifications/") {
        if method == "notifications/initialized" {
            st.initialized = true;
        }
        if method == "notifications/cancelled" {
            eprintln!("cancelled {}", v["params"]["requestId"]);
        }
        return vec![];
    }
    if modern
        && method != "subscriptions/listen"
        && v["params"]["_meta"]["io.modelcontextprotocol/protocolVersion"] != "2026-07-28"
    {
        return vec![error(id, -32602, "the _meta is missing")];
    }
    if !modern && !st.initialized && method.starts_with("tools/") {
        return vec![error(id, -32002, "not initialized")];
    }
    let tools = json!({"tools": {"listChanged": true}});
    match method {
        "server/discover" => match kind {
            "modern" => vec![ok(
                id,
                json!({"supportedVersions": ["2026-07-28"], "capabilities": tools}),
            )],
            "notools" => vec![ok(
                id,
                json!({"supportedVersions": ["2026-07-28"], "capabilities": {}}),
            )],
            "future" => vec![ok(
                id,
                json!({"supportedVersions": ["2031-01-01"], "capabilities": {}}),
            )],
            "quiet" => vec![],
            _ => vec![error(id, -32601, "Method not found")],
        },
        "initialize" => {
            let version = if kind == "ancient" {
                "1999-01-01"
            } else {
                "2025-11-25"
            };
            vec![ok(
                id,
                json!({"protocolVersion": version, "capabilities": tools}),
            )]
        }
        "tools/list" => vec![ok(
            id,
            page(&v["params"]["cursor"], st.changed, Annotated::No),
        )],
        "tools/call" => {
            let name = v["params"]["name"].as_str().unwrap_or("");
            let args = &v["params"]["arguments"];
            match name {
                "wait" => vec![],
                "ask" => {
                    st.asking = Some((id.clone(), vec![]));
                    vec![
                        json!({"jsonrpc": "2.0", "id": "a-ping", "method": "ping"}),
                        json!({"jsonrpc": "2.0", "id": "b-sample", "method": "sampling/createMessage", "params": {}}),
                    ]
                }
                "change" => {
                    st.changed = true;
                    vec![
                        json!({"jsonrpc": "2.0", "method": "notifications/tools/list_changed"}),
                        json!({"jsonrpc": "2.0", "method": "notifications/progress", "params": {}}),
                        ok(&json!(987_654), json!({})),
                        ok(id, text("changed")),
                    ]
                }
                _ => vec![ok(id, called(name, args))],
            }
        }
        _ => vec![error(id, -32601, "Method not found")],
    }
}

/// Not a test: the server [`entry`] starts this binary as.
#[test]
fn fake_mcp_server() {
    let Ok(kind) = std::env::var("NONAME_FAKE_MCP") else {
        return;
    };
    if kind == "crash" {
        eprintln!("boom: no config file");
        std::process::exit(3);
    }
    eprintln!(
        "started with {}",
        std::env::var("FAKE_SECRET").unwrap_or_default()
    );
    let out = std::io::stdout();
    let mut out = out.lock();
    let mut send = |line: &str| {
        writeln!(out, "{line}")
            .and_then(|()| out.flush())
            .expect("stdout");
    };
    let ends_the_line_the_test_harness_left_open = "{}";
    send(ends_the_line_the_test_harness_left_open);
    let mut st = State::default();
    for line in std::io::stdin().lock().lines() {
        let v: Value = serde_json::from_str(&line.expect("stdin")).expect("JSON");
        if kind == "silent" {
            continue;
        }
        if kind == "strict" && v["method"] == "server/discover" {
            std::process::exit(1);
        }
        if v["params"]["name"] == "crash" {
            eprintln!("boom: crashed");
            std::process::exit(1);
        }
        if v["method"] == "tools/call" {
            send("this line is no message");
        }
        for a in answer(&kind, &v, &mut st) {
            send(&a.to_string());
        }
    }
}

/// A fake HTTP server.
pub(crate) struct Web {
    pub(crate) url: String,
    /// The head and the body of every request.
    pub(crate) seen: Arc<Mutex<Vec<(String, String)>>>,
}

impl Web {
    /// The bodies that arrived, of requests that had one.
    pub(crate) fn bodies(&self) -> Vec<Value> {
        self.seen
            .lock()
            .expect("seen")
            .iter()
            .filter_map(|(_, b)| serde_json::from_str(b).ok())
            .collect()
    }
}

fn respond(s: &mut TcpStream, status: &str, head: &str, body: &str) {
    let all = format!(
        "HTTP/1.1 {status}\r\n{head}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    if let Err(e) = s
        .write_all(all.as_bytes())
        .and_then(|()| close_after_the_client(s))
    {
        eprintln!("not all sent: {e}");
    }
}

fn close_after_the_client(s: &mut TcpStream) -> std::io::Result<()> {
    s.shutdown(std::net::Shutdown::Write)?;
    s.set_read_timeout(Some(std::time::Duration::from_secs(10)))?;
    std::io::copy(s, &mut std::io::sink()).map(drop)
}

/// What happens to an event stream after its events.
#[derive(Clone, Copy, PartialEq)]
enum Then {
    /// Held open until noname hangs up.
    Hold,
    Close,
}

/// An event stream with `messages`.
fn stream(s: &mut TcpStream, messages: &[Value], then: Then) {
    let mut all = String::from(
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n: hello\n\n",
    );
    for m in messages {
        all += &format!("event: message\ndata: {m}\n\n");
    }
    if let Err(e) = s.write_all(all.as_bytes()).and_then(|()| s.flush()) {
        eprintln!("not all sent: {e}");
    }
    if then == Then::Hold
        && let Err(e) = s.read(&mut [0])
    {
        eprintln!("noname hung up: {e}");
    }
}

fn serve(
    kind: &str,
    mut s: TcpStream,
    state: &Mutex<(State, u32)>,
    seen: &Mutex<Vec<(String, String)>>,
) {
    let mut r = std::io::BufReader::new(s.try_clone().expect("the socket"));
    let (mut head, mut len) = (String::new(), 0);
    loop {
        let mut line = String::new();
        if r.read_line(&mut line).expect("a header line") == 0 {
            return;
        }
        if line == "\r\n" {
            break;
        }
        if let Some(n) = line.to_lowercase().strip_prefix("content-length:") {
            len = n.trim().parse().expect("a length");
        }
        head += &line;
    }
    let mut body = vec![0; len];
    r.read_exact(&mut body).expect("the body");
    let body = String::from_utf8(body).expect("UTF-8");
    seen.lock()
        .expect("seen")
        .push((head.clone(), body.clone()));
    let get = head.starts_with("GET");
    let v: Value = if body.is_empty() {
        Value::Null
    } else {
        serde_json::from_str(&body).expect("noname posts JSON")
    };
    let method = v["method"].as_str().unwrap_or("");
    let json_type = "Content-Type: application/json\r\n";
    match kind {
        "401" => return respond(&mut s, "401 Unauthorized", "", "who are you"),
        "garbage" => return respond(&mut s, "200 OK", "", "<html>a login page</html>"),
        "old-sse" if get => {
            let endpoint = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\nevent: endpoint\ndata: /messages\n\n";
            if let Err(e) = s.write_all(endpoint.as_bytes()) {
                eprintln!("not all sent: {e}");
            }
            return;
        }
        "old-sse" => return respond(&mut s, "405 Method Not Allowed", "", ""),
        _ => {}
    }
    let legacy = kind.starts_with("web-legacy");
    if get {
        return respond(&mut s, "405 Method Not Allowed", "", "");
    }
    let mut st = state.lock().expect("state");
    let mut extra = String::new();
    if legacy {
        if method == "server/discover" {
            return respond(&mut s, "400 Bad Request", "", "no session");
        }
        if method == "initialize" {
            st.1 += 1;
            extra = format!("Mcp-Session-Id: s{}\r\n", st.1);
        } else if !head
            .to_lowercase()
            .contains(&format!("mcp-session-id: s{}", st.1))
        {
            return respond(&mut s, "400 Bad Request", "", "no session");
        }
        if kind == "web-legacy-forgets" && method == "tools/call" && st.1 == 1 {
            return respond(&mut s, "404 Not Found", "", "session gone");
        }
    }
    let kind_of_answer = if legacy { "legacy" } else { "modern" };
    if method == "subscriptions/listen" {
        drop(st);
        let changed = json!({"jsonrpc": "2.0", "method": "notifications/message",
            "params": {"data": "listening"}});
        return stream(&mut s, &[changed], Then::Hold);
    }
    if method == "tools/call" && v["params"]["name"] == "wait" {
        drop(st);
        return stream(&mut s, &[], Then::Hold);
    }
    if method == "tools/list" && !legacy {
        let r = page(&v["params"]["cursor"], st.0.changed, Annotated::Yes);
        drop(st);
        return respond(&mut s, "200 OK", json_type, &ok(&v["id"], r).to_string());
    }
    if kind == "web-huge" && method == "tools/call" {
        drop(st);
        let big = ok(&v["id"], text("x".repeat(9 << 20)));
        return respond(&mut s, "200 OK", json_type, &big.to_string());
    }
    let all = answer(kind_of_answer, &v, &mut st.0);
    drop(st);
    match all.as_slice() {
        [] => respond(&mut s, "202 Accepted", "", ""),
        _ if method == "tools/call" => stream(&mut s, &all, Then::Close),
        [one] => respond(
            &mut s,
            "200 OK",
            &format!("{extra}{json_type}"),
            &one.to_string(),
        ),
        many => stream(&mut s, many, Then::Close),
    }
}

/// An HTTP server of the kind `kind` that runs as long as the tests do.
pub(crate) fn web(kind: &'static str) -> Web {
    let l = TcpListener::bind("127.0.0.1:0").expect("a free port");
    let url = format!(
        "http://127.0.0.1:{}/mcp",
        l.local_addr().expect("the port").port()
    );
    let seen = Arc::new(Mutex::new(vec![]));
    let kept = seen.clone();
    std::thread::spawn(move || {
        let initialized = State {
            initialized: true,
            ..State::default()
        };
        let state = Arc::new(Mutex::new((initialized, 0)));
        for s in l.incoming().flatten() {
            let (state, seen) = (state.clone(), kept.clone());
            std::thread::spawn(move || serve(kind, s, &state, &seen));
        }
    });
    Web { url, seen }
}
