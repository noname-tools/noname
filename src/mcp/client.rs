//! The protocol, for tools only. noname speaks revision 2026-07-28, which has no handshake, and
//! falls back to the `initialize` handshake of the revisions before it, as that revision's page on
//! versioning describes it: <https://modelcontextprotocol.io/specification/2026-07-28>.

use std::collections::{HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::config::Transport;
use super::http::{Era, Http};
use super::stdio::Stdio;

const MODERN: &str = "2026-07-28";
const LEGACY: [&str; 4] = ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];
const UNSUPPORTED_VERSION: i64 = -32022;
const MODERN_ERRORS: [i64; 3] = [-32020, -32021, UNSUPPORTED_VERSION];
/// How long a stdio server may stay silent on `server/discover` before `initialize` is sent too.
const PROBE: Duration = Duration::from_secs(2);
/// The most pages of `tools/list` that are read.
const PAGES: usize = 50;
/// The most tools of one server that are kept.
const TOOLS: usize = 1000;
/// The lines of a server's stderr and log messages that are kept for the panel.
const LOG: usize = 30;

/// Why a request did not get a result.
#[derive(Debug, PartialEq)]
pub(super) enum Fail {
    /// The user stopped it, or the server is no longer wanted.
    Stopped,
    TimedOut,
    /// The process ended or the connection failed.
    Gone(String),
    /// An HTTP error status without a JSON-RPC error in it.
    Http(u16),
    /// The server answered with a JSON-RPC error.
    Rpc {
        code: i64,
        message: String,
        data: Value,
        status: u16,
    },
    /// The server sent something noname cannot use.
    Bad(String),
}

impl Fail {
    /// The reason in words.
    pub(super) fn why(&self) -> String {
        match self {
            Fail::Stopped => "stopped".into(),
            Fail::TimedOut => "it did not answer in time".into(),
            Fail::Gone(w) | Fail::Bad(w) => w.clone(),
            Fail::Http(s @ (401 | 403)) => format!(
                "it refused the request (HTTP {s}) and noname has no OAuth sign-in  ·  set a token in its headers"
            ),
            Fail::Http(s) => format!("it answered HTTP {s}"),
            Fail::Rpc { message, code, .. } if message.is_empty() => format!("error {code}"),
            Fail::Rpc { message, .. } => message.clone(),
        }
    }

    /// The failure a JSON-RPC response `v` that came with HTTP status `status` stands for.
    fn of_error(v: &Value, status: u16) -> Fail {
        let e = &v["error"];
        Fail::Rpc {
            code: e["code"].as_i64().unwrap_or(0),
            message: clean(e["message"].as_str().unwrap_or("")),
            data: e["data"].clone(),
            status,
        }
    }
}

/// How long a wait may go on: up to `deadline`, or until `stop` is set.
#[derive(Clone, Copy)]
pub(super) struct Until<'a> {
    pub(super) deadline: Instant,
    pub(super) stop: &'a AtomicBool,
}

impl<'a> Until<'a> {
    pub(super) fn after(d: Duration, stop: &'a AtomicBool) -> Until<'a> {
        Until {
            deadline: Instant::now() + d,
            stop,
        }
    }

    /// The next slice to wait for, or why the wait is over.
    pub(super) fn slice(&self) -> Result<Duration, Fail> {
        if self.stop.load(Ordering::Relaxed) {
            return Err(Fail::Stopped);
        }
        let left = self.deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(Fail::TimedOut);
        }
        Ok(left.min(Duration::from_millis(20)))
    }
}

/// Text of a server as noname shows it or hands it on: without terminal escapes and controls.
pub(crate) fn clean(s: &str) -> String {
    crate::text::strip(s)
        .chars()
        .filter(|c| !c.is_control() || matches!(c, '\n' | '\t'))
        .collect()
}

/// What a connection hears from its server besides the answers: log lines and list changes.
pub(super) struct Inbox {
    /// Set when the server said that its tools changed.
    pub(super) changed: AtomicBool,
    log: Mutex<VecDeque<String>>,
    last_error: Mutex<Option<String>>,
    secrets: Vec<String>,
}

impl Inbox {
    pub(super) fn new(secrets: Vec<String>) -> Arc<Inbox> {
        Arc::new(Inbox {
            changed: AtomicBool::new(false),
            log: Mutex::new(VecDeque::new()),
            last_error: Mutex::new(None),
            secrets,
        })
    }

    /// `s` with every env and header value blanked out.
    pub(super) fn redact(&self, s: &str) -> String {
        let mut s = s.to_string();
        for x in &self.secrets {
            s = s.replace(x, "***");
        }
        s
    }

    pub(super) fn note(&self, line: &str) {
        let line = self.shown(line);
        if let Some(line) = line
            && let Ok(mut l) = self.log.lock()
        {
            if l.len() == LOG {
                l.pop_front();
            }
            l.push_back(line);
        }
    }

    /// Notes a line of the server's stderr.
    pub(super) fn complaint(&self, line: &str) {
        self.note(line);
        if let Some(line) = self.shown(line)
            && let Ok(mut last) = self.last_error.lock()
        {
            *last = Some(line);
        }
    }

    fn shown(&self, line: &str) -> Option<String> {
        let line = self.redact(&clean(line));
        (!line.trim().is_empty()).then(|| line.chars().take(200).collect())
    }

    /// What best says why a server quit: its last line on stderr, else the last line at all.
    pub(super) fn last_words(&self) -> Option<String> {
        let said = self.last_error.lock().ok().and_then(|l| l.clone());
        said.or_else(|| self.lines().pop())
    }

    pub(super) fn lines(&self) -> Vec<String> {
        self.log
            .lock()
            .map(|l| l.iter().cloned().collect())
            .unwrap_or_default()
    }

    /// Takes a message of the server that answers nothing: a notification, or a request, for
    /// which the answer to send back is returned.
    pub(super) fn take(&self, v: &Value) -> Option<Value> {
        let method = v["method"].as_str()?;
        match v.get("id") {
            Some(id) if method == "ping" => Some(json!({"jsonrpc": "2.0", "id": id, "result": {}})),
            Some(id) => Some(json!({"jsonrpc": "2.0", "id": id, "error": {
                "code": -32601,
                "message": format!("noname does not offer {method}"),
            }})),
            None => {
                match method {
                    "notifications/tools/list_changed" => {
                        self.changed.store(true, Ordering::Relaxed);
                    }
                    "notifications/message" => {
                        let d = &v["params"]["data"];
                        self.note(&d.as_str().map_or_else(|| d.to_string(), String::from));
                    }
                    _ => {}
                }
                None
            }
        }
    }
}

enum Link {
    Stdio(Stdio),
    Http(Http),
}

/// A tool as the server describes it.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Offer {
    pub(super) name: String,
    pub(super) description: String,
    pub(super) schema: Value,
    /// Arguments an HTTP call also carries as headers: the path to the value and the header.
    pub(super) headers: Vec<(Vec<String>, String)>,
}

/// A connection to one server.
pub(super) struct Client {
    link: Link,
    inbox: Arc<Inbox>,
    ids: AtomicU64,
    modern: bool,
    /// The capabilities the server declared.
    caps: Value,
}

fn request(id: u64, method: &str, params: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params})
}

fn client_info() -> Value {
    json!({"name": "noname", "version": env!("CARGO_PKG_VERSION")})
}

fn meta() -> Value {
    json!({
        "io.modelcontextprotocol/protocolVersion": MODERN,
        "io.modelcontextprotocol/clientInfo": client_info(),
        "io.modelcontextprotocol/clientCapabilities": {},
    })
}

fn initialize() -> Value {
    json!({"protocolVersion": LEGACY[0], "capabilities": {}, "clientInfo": client_info()})
}

/// The result of the response `v`.
fn result(v: Value) -> Result<Value, Fail> {
    if v.get("error").is_some() {
        return Err(Fail::of_error(&v, 200));
    }
    let Some(r) = v.get("result").filter(|r| r.is_object()) else {
        return Err(Fail::Bad("it sent an answer without a result".into()));
    };
    match r["resultType"].as_str() {
        None | Some("complete") => Ok(r.clone()),
        Some("input_required") => Err(Fail::Bad(
            "it asked for input, which noname cannot give".into(),
        )),
        Some(t) => Err(Fail::Bad(format!(
            "it sent a result of the unknown type {}",
            clean(t)
        ))),
    }
}

/// Whether `f` is the answer of a server that knows the modern revisions.
fn modern_error(f: &Fail) -> bool {
    matches!(f, Fail::Rpc { code, .. } if MODERN_ERRORS.contains(code))
}

/// What a server that speaks only other modern revisions is told.
fn other_versions(f: &Fail) -> Fail {
    let Fail::Rpc { data, .. } = f else {
        return Fail::Bad(f.why());
    };
    let theirs: Vec<&str> = data["supported"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    if theirs.is_empty() {
        return Fail::Bad(f.why());
    }
    Fail::Bad(format!(
        "it speaks only protocol {}, noname speaks {MODERN}",
        clean(&theirs.join(", "))
    ))
}

impl Client {
    /// Starts or reaches the server and settles which revision it speaks.
    pub(super) fn connect(t: &Transport, inbox: Arc<Inbox>, until: Until) -> Result<Client, Fail> {
        match t {
            Transport::Stdio { command, args, env } => {
                let start = || Stdio::start(command, args, env, inbox.clone());
                let mut c = Client::over(Link::Stdio(start()?), inbox.clone());
                match c.probe(until) {
                    Err(Fail::Gone(_)) => {
                        let mut c = Client::over(Link::Stdio(start()?), inbox.clone());
                        c.handshake(until)?;
                        Ok(c)
                    }
                    r => r.map(|()| c),
                }
            }
            Transport::Http { url, headers } => {
                let link = Http::new(url, headers, inbox.clone());
                let mut c = Client::over(Link::Http(link), inbox);
                c.probe(until)?;
                Ok(c)
            }
        }
    }

    fn over(link: Link, inbox: Arc<Inbox>) -> Client {
        Client {
            link,
            inbox,
            ids: AtomicU64::new(1),
            modern: false,
            caps: Value::Null,
        }
    }

    fn id(&self) -> u64 {
        self.ids.fetch_add(1, Ordering::Relaxed)
    }

    fn discovered(&mut self, r: &Value) -> Result<(), Fail> {
        let theirs = r["supportedVersions"].as_array();
        if theirs.is_some_and(|v| !v.iter().any(|x| x == MODERN)) {
            return Err(other_versions(&Fail::Rpc {
                code: UNSUPPORTED_VERSION,
                message: String::new(),
                data: json!({"supported": r["supportedVersions"]}),
                status: 200,
            }));
        }
        self.modern = true;
        self.caps = r["capabilities"].clone();
        Ok(())
    }

    /// Asks with `server/discover` and takes the handshake when the server does not know it.
    fn probe(&mut self, until: Until) -> Result<(), Fail> {
        let discover = request(self.id(), "server/discover", json!({"_meta": meta()}));
        match &self.link {
            Link::Stdio(s) => {
                let (tx, rx) = std::sync::mpsc::channel();
                let asked = s.start_request(&discover, &tx)?;
                let soon = Until {
                    deadline: until.deadline.min(Instant::now() + PROBE),
                    stop: until.stop,
                };
                match s.wait(&rx, soon) {
                    Ok(v) => match result(v) {
                        Ok(r) if r["supportedVersions"].is_array() => self.discovered(&r),
                        Err(f) if modern_error(&f) => Err(other_versions(&f)),
                        Err(f @ Fail::Bad(_)) => Err(f),
                        Ok(_) | Err(_) => self.handshake(until),
                    },
                    Err(Fail::TimedOut) => {
                        let second = request(self.id(), "initialize", initialize());
                        s.start_request(&second, &tx)?;
                        self.first_answer(&rx, asked, until)
                    }
                    Err(f) => Err(f),
                }
            }
            Link::Http(h) => {
                h.speaks(Some(MODERN), Era::Modern);
                match h.send(&discover, &[], until).and_then(result) {
                    Ok(r) if r["supportedVersions"].is_array() => self.discovered(&r),
                    Err(f) if modern_error(&f) => Err(other_versions(&f)),
                    Err(f @ (Fail::Stopped | Fail::TimedOut | Fail::Gone(_) | Fail::Bad(_))) => {
                        Err(f)
                    }
                    Err(f @ Fail::Http(401 | 403)) => Err(f),
                    Err(Fail::Http(s)) if s >= 500 => Err(Fail::Http(s)),
                    Ok(_) | Err(_) => {
                        let Err(f) = self.handshake(until) else {
                            return Ok(());
                        };
                        let old = matches!(f, Fail::Http(400 | 404 | 405))
                            && matches!(&self.link, Link::Http(h) if h.is_old_sse(until));
                        Err(match old {
                            true => Fail::Bad(super::config::NO_SSE.into()),
                            false => f,
                        })
                    }
                }
            }
        }
    }

    /// For a server that was slow to start: `server/discover`, sent as `asked`, and `initialize`
    /// both wait, and the first that succeeds counts.
    fn first_answer(&mut self, rx: &Receiver<Value>, asked: u64, until: Until) -> Result<(), Fail> {
        let mut refused = None;
        let mut unknown = false;
        loop {
            let v = match &self.link {
                Link::Stdio(s) => s.wait(rx, until)?,
                Link::Http(_) => return Err(Fail::Bad("no answer".into())),
            };
            let first = v["id"] == asked;
            match result(v) {
                Ok(r) if first => return self.discovered(&r),
                Ok(r) => return self.initialized(&r, until),
                Err(f) if first && modern_error(&f) => return Err(other_versions(&f)),
                Err(_) if first => match refused.take() {
                    Some(f) => return Err(f),
                    None => unknown = true,
                },
                Err(f) if unknown => return Err(f),
                Err(f) => refused = Some(f),
            }
        }
    }

    /// The `initialize` handshake of the revisions before 2026-07-28.
    fn handshake(&mut self, until: Until) -> Result<(), Fail> {
        if let Link::Http(h) = &self.link {
            h.speaks(None, Era::Handshake);
        }
        let msg = request(self.id(), "initialize", initialize());
        let v = match &self.link {
            Link::Stdio(s) => s.send(&msg, until),
            Link::Http(h) => h.send(&msg, &[], until),
        };
        self.initialized(&v.and_then(result)?, until)
    }

    fn initialized(&mut self, r: &Value, until: Until) -> Result<(), Fail> {
        let version = r["protocolVersion"].as_str().unwrap_or("");
        if !LEGACY.contains(&version) {
            return Err(Fail::Bad(format!(
                "it speaks only protocol {}, which noname does not know",
                clean(version)
            )));
        }
        self.modern = false;
        self.caps = r["capabilities"].clone();
        let done = json!({"jsonrpc": "2.0", "method": "notifications/initialized"});
        match &self.link {
            Link::Stdio(s) => s.notify(&done),
            Link::Http(h) => {
                h.speaks(Some(version), Era::Handshake);
                h.notify(&done, until)?;
            }
        }
        Ok(())
    }

    /// Sends a request and waits for its result, cancelling it when the wait ends first.
    fn ask(
        &self,
        method: &str,
        mut params: Value,
        headers: &[(String, String)],
        until: Until,
    ) -> Result<Value, Fail> {
        if self.modern {
            params["_meta"] = meta();
        }
        let id = self.id();
        let msg = request(id, method, params);
        let r = match &self.link {
            Link::Stdio(s) => s.send(&msg, until),
            Link::Http(h) => h.send(&msg, headers, until),
        };
        if matches!(r, Err(Fail::Stopped | Fail::TimedOut)) {
            self.cancel(id);
        }
        r.and_then(result)
    }

    fn cancel(&self, id: u64) {
        let msg = json!({"jsonrpc": "2.0", "method": "notifications/cancelled",
            "params": {"requestId": id, "reason": "noname stopped waiting"}});
        match &self.link {
            Link::Stdio(s) => s.notify(&msg),
            Link::Http(_) if self.modern => {}
            Link::Http(h) => h.post_aside(msg),
        }
    }

    /// Whether `f` says that an HTTP server forgot the session, so a new connection is due.
    pub(super) fn lost_session(&self, f: &Fail) -> bool {
        let gone = matches!(f, Fail::Http(404) | Fail::Rpc { status: 404, .. });
        gone && matches!(&self.link, Link::Http(h) if !self.modern && h.has_session())
    }

    /// Every tool of the server, all pages of them.
    pub(super) fn tools(&self, until: Until) -> Result<Vec<Offer>, Fail> {
        if self.caps.get("tools").is_none() {
            return Ok(vec![]);
        }
        let mirrored = self.modern && matches!(self.link, Link::Http(_));
        let mut out: Vec<Offer> = vec![];
        let mut seen = HashSet::new();
        let mut params = json!({});
        for _ in 0..PAGES {
            let r = self.ask("tools/list", params, &[], until)?;
            let Some(list) = r["tools"].as_array() else {
                return Err(Fail::Bad("its tool list is not a list".into()));
            };
            for t in list {
                let Some(name) = t["name"].as_str().filter(|n| !n.is_empty()) else {
                    continue;
                };
                let headers = match mirrored {
                    true => match mirrors(&t["inputSchema"]) {
                        Ok(h) => h,
                        Err(why) => {
                            self.inbox.note(&format!("tool {name} left out: {why}"));
                            continue;
                        }
                    },
                    false => vec![],
                };
                out.push(Offer {
                    name: name.to_string(),
                    description: clean(t["description"].as_str().unwrap_or("")),
                    schema: t["inputSchema"].clone(),
                    headers,
                });
            }
            match r["nextCursor"].as_str() {
                Some(c) if out.len() < TOOLS && seen.insert(c.to_string()) => {
                    params = json!({"cursor": c});
                }
                _ => break,
            }
        }
        out.truncate(TOOLS);
        Ok(out)
    }

    /// Asks to be told when the tools change, where the server can do that.
    pub(super) fn listen(&self) {
        if self.caps["tools"]["listChanged"] != true {
            return;
        }
        let msg = request(
            self.id(),
            "subscriptions/listen",
            json!({"_meta": meta(), "notifications": {"toolsListChanged": true}}),
        );
        match &self.link {
            Link::Stdio(s) if self.modern => s.notify(&msg),
            Link::Stdio(_) => {}
            Link::Http(h) => h.listen(self.modern.then_some(msg)),
        }
    }

    /// Runs `tool` with `args` and returns the result of `tools/call`.
    pub(super) fn call(&self, tool: &Offer, args: &Value, until: Until) -> Result<Value, Fail> {
        let headers: Vec<(String, String)> = tool
            .headers
            .iter()
            .filter_map(|(path, header)| {
                let v = path.iter().fold(args, |v, k| &v[k]);
                let text = match v {
                    Value::String(s) => s.clone(),
                    Value::Number(n) => n.to_string(),
                    Value::Bool(b) => b.to_string(),
                    _ => return None,
                };
                Some((header.clone(), super::http::header_value(&text)))
            })
            .collect();
        self.ask(
            "tools/call",
            json!({"name": tool.name, "arguments": args}),
            &headers,
            until,
        )
    }

    /// Whether the connection can still be used.
    pub(super) fn alive(&self) -> bool {
        match &self.link {
            Link::Stdio(s) => s.alive(),
            Link::Http(_) => true,
        }
    }
}

/// The `x-mcp-header` annotations of the input schema `s`.
///
/// # Errors
///
/// Returns why the tool must be left out.
fn mirrors(s: &Value) -> Result<Vec<(Vec<String>, String)>, String> {
    /// `path` leads through `properties` only, and is `None` elsewhere.
    fn walk(
        v: &Value,
        path: Option<&[String]>,
        out: &mut Vec<(Vec<String>, String)>,
        depth: usize,
    ) -> Result<(), String> {
        if depth > 32 {
            return Err("its input schema is nested too deeply".into());
        }
        let Some(m) = v.as_object() else {
            for x in v.as_array().into_iter().flatten() {
                walk(x, None, out, depth + 1)?;
            }
            return Ok(());
        };
        if let Some(h) = m.get("x-mcp-header") {
            let token = |c: char| c.is_ascii_alphanumeric() || "!#$%&'*+-.^_`|~".contains(c);
            let name = h
                .as_str()
                .filter(|h| !h.is_empty() && h.chars().all(token))
                .ok_or("an x-mcp-header is no header name")?;
            let kind = m.get("type").and_then(Value::as_str);
            if !matches!(kind, Some("string" | "integer" | "boolean")) {
                return Err("an x-mcp-header is not on a string, integer or boolean".into());
            }
            let Some(path) = path.filter(|p| !p.is_empty()) else {
                return Err("an x-mcp-header is not on a plain property".into());
            };
            let header = format!("Mcp-Param-{name}");
            if out.iter().any(|(_, x)| x.eq_ignore_ascii_case(&header)) {
                return Err("two arguments have the same x-mcp-header".into());
            }
            out.push((path.to_vec(), header));
        }
        for (k, x) in m {
            if k == "properties" {
                for (name, p) in x.as_object().into_iter().flatten() {
                    let deeper = path.map(|at| [at, std::slice::from_ref(name)].concat());
                    walk(p, deeper.as_deref(), out, depth + 1)?;
                }
            } else {
                walk(x, None, out, depth + 1)?;
            }
        }
        Ok(())
    }
    let mut out = vec![];
    walk(s, Some(&[]), &mut out, 0)?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_server_gets_an_error_for_what_noname_does_not_offer() {
        let i = Inbox::new(vec![]);
        let a = i.take(&json!({"id": 7, "method": "sampling/createMessage"}));
        assert_eq!(
            a.as_ref().map(|a| &a["error"]["code"]),
            Some(&json!(-32601))
        );
        assert_eq!(a.map(|a| a["id"].clone()), Some(json!(7)));
        for m in [
            "elicitation/create",
            "roots/list",
            "resources/list",
            "prompts/get",
        ] {
            let a = i.take(&json!({"id": "x", "method": m})).unwrap();
            assert_eq!(a["error"]["code"], -32601, "{m}");
        }
        let p = i.take(&json!({"id": 1, "method": "ping"})).unwrap();
        assert_eq!(p["result"], json!({}));
        assert_eq!(i.take(&json!({"method": "notifications/progress"})), None);
        assert!(!i.changed.load(Ordering::Relaxed));
        assert_eq!(
            i.take(&json!({"method": "notifications/tools/list_changed"})),
            None
        );
        assert!(i.changed.load(Ordering::Relaxed));
    }

    #[test]
    fn log_lines_lose_escapes_and_secrets_and_only_the_last_are_kept() {
        let i = Inbox::new(vec!["sk-very-secret".into()]);
        i.note("\u{1b}[31mkey sk-very-secret\u{7}\u{1b}[0m");
        assert_eq!(i.lines(), ["key ***"]);
        i.take(&json!({"method": "notifications/message", "params": {"data": {"a": 1}}}));
        assert_eq!(i.lines()[1], "{\"a\":1}");
        for n in 0..100 {
            i.note(&format!("line {n}"));
        }
        assert_eq!(i.lines().len(), LOG);
        assert_eq!(i.lines().last().map(String::as_str), Some("line 99"));
    }

    #[test]
    fn a_result_type_noname_cannot_use_is_an_error() {
        let ok = |t: Value| result(json!({"result": t}));
        assert!(ok(json!({})).is_ok());
        assert!(ok(json!({"resultType": "complete"})).is_ok());
        let input = ok(json!({"resultType": "input_required"})).unwrap_err();
        assert!(input.why().contains("asked for input"));
        assert!(ok(json!({"resultType": "task"})).is_err());
        assert!(result(json!({})).is_err());
        let e = result(json!({"error": {"code": -1, "message": "\u{1b}]0;x\u{7}no"}}));
        assert_eq!(e.unwrap_err().why(), "no");
    }

    #[test]
    fn mirrored_arguments_are_read_and_bad_annotations_drop_the_tool() {
        let s = json!({"type": "object", "properties": {
            "region": {"type": "string", "x-mcp-header": "Region"},
            "deep": {"type": "object", "properties": {"n": {"type": "integer", "x-mcp-header": "N"}}},
        }});
        let m = mirrors(&s).unwrap();
        assert_eq!(m.len(), 2);
        assert!(m.contains(&(vec!["region".into()], "Mcp-Param-Region".into())));
        assert!(m.contains(&(vec!["deep".into(), "n".into()], "Mcp-Param-N".into())));
        for bad in [
            json!({"properties": {"a": {"type": "number", "x-mcp-header": "A"}}}),
            json!({"properties": {"a": {"type": "string", "x-mcp-header": ""}}}),
            json!({"properties": {"a": {"type": "string", "x-mcp-header": "A B"}}}),
            json!({"properties": {"a": {"type": "array", "items": {"type": "string", "x-mcp-header": "A"}}}}),
            json!({"properties": {"a": {"anyOf": [{"type": "string", "x-mcp-header": "A"}]}}}),
            json!({"properties": {
                "a": {"type": "string", "x-mcp-header": "A"},
                "b": {"type": "string", "x-mcp-header": "a"},
            }}),
        ] {
            assert!(mirrors(&bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_wait_ends_on_stop_or_on_time() {
        let stop = AtomicBool::new(false);
        assert!(Until::after(Duration::from_secs(9), &stop).slice().is_ok());
        assert_eq!(
            Until::after(Duration::ZERO, &stop).slice(),
            Err(Fail::TimedOut)
        );
        stop.store(true, Ordering::Relaxed);
        assert_eq!(
            Until::after(Duration::from_secs(9), &stop).slice(),
            Err(Fail::Stopped)
        );
    }
}
